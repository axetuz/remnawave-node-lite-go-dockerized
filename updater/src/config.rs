use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;

/// Which upstream ref is tracked.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "value", rename_all = "lowercase")]
pub enum Channel {
    /// Latest `vX.Y.Z` tag.
    Release,
    /// Head of a branch.
    Branch(String),
}

impl std::fmt::Display for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Channel::Release => f.write_str("release"),
            Channel::Branch(b) => write!(f, "branch:{b}"),
        }
    }
}

/// Where a new binary comes from.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// Ready build from the CI releases (`RELEASES_URL`), local build if that
    /// is unavailable and a Go toolchain is present.
    Auto,
    /// Only the CI releases.
    Download,
    /// Only a local build (needs the `full` updater image).
    Build,
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Source::Auto => "auto",
            Source::Download => "download",
            Source::Build => "build",
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Config {
    pub repo: String,
    pub source: Source,
    /// Base for `<RELEASES_URL>/<tag>/<file>` (GitHub release downloads).
    pub releases_url: String,
    pub channel: Channel,
    pub auto_update: bool,
    #[serde(serialize_with = "ser_secs")]
    pub check_interval: Duration,
    pub out_dir: PathBuf,
    pub work_dir: PathBuf,
    pub compress: bool,
    pub upx_args: Vec<String>,
    pub build_asn: bool,
    pub asn_url: String,
    pub keep_go_cache: bool,
    /// Unix socket the daemon listens on; `--GUI` connects to it.
    pub control_socket: PathBuf,
}

fn ser_secs<S: serde::Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_u64(d.as_secs())
}

impl Config {
    /// Reads configuration from the process environment, after loading an
    /// optional `.env` file (`ENV_FILE`, default `./.env`). Keys are matched
    /// case-insensitively, so both `AUTO_UPDATE=true` and `auto_update = true`
    /// work.
    pub fn load() -> Result<Self, String> {
        let env_file = std::env::var("ENV_FILE").unwrap_or_else(|_| ".env".into());
        let mut vars: HashMap<String, String> = HashMap::new();
        // .env first, real environment overrides it.
        if let Ok(iter) = dotenvy::from_path_iter(&env_file) {
            for item in iter {
                let (k, v) = item.map_err(|e| format!("{env_file}: {e}"))?;
                vars.insert(k.trim().to_ascii_uppercase(), v.trim().to_string());
            }
        }
        for (k, v) in std::env::vars() {
            vars.insert(k.trim().to_ascii_uppercase(), v.trim().to_string());
        }
        let get = |k: &str| vars.get(k).filter(|v| !v.is_empty()).cloned();
        let flag = |k: &str, default: bool| -> Result<bool, String> {
            match get(k) {
                None => Ok(default),
                Some(v) => parse_bool(&v).ok_or_else(|| format!("{k}: ожидается true/false, получено {v:?}")),
            }
        };

        let channel = match get("UPDATE_CHANNEL").as_deref() {
            None | Some("release") | Some("releases") | Some("tag") => Channel::Release,
            Some(branch) => Channel::Branch(branch.trim_start_matches("branch:").to_string()),
        };

        let check_interval = match get("CHECK_INTERVAL") {
            None => Duration::from_secs(3600),
            Some(v) => parse_duration(&v).ok_or_else(|| format!("CHECK_INTERVAL: не понимаю {v:?} (пример: 30m, 6h, 3600)"))?,
        };
        if check_interval < Duration::from_secs(60) {
            return Err("CHECK_INTERVAL должен быть не меньше 60 секунд".into());
        }

        let source = match get("BUILD_SOURCE").map(|v| v.to_ascii_lowercase()).as_deref() {
            None | Some("auto") => Source::Auto,
            Some("download") | Some("release") => Source::Download,
            Some("build") | Some("local") => Source::Build,
            Some(v) => return Err(format!("BUILD_SOURCE: ожидается auto/download/build, получено {v:?}")),
        };

        Ok(Config {
            repo: get("NODE_REPO").unwrap_or_else(|| "https://github.com/ike-sh/remnawave-node-lite-go.git".into()),
            source,
            releases_url: get("RELEASES_URL")
                .unwrap_or_else(|| "https://github.com/axetuz/remnawave-node-lite-go-dockerized/releases/download".into())
                .trim_end_matches('/')
                .to_string(),
            channel,
            auto_update: flag("AUTO_UPDATE", false)?,
            check_interval,
            out_dir: get("OUTPUT_DIR").unwrap_or_else(|| "/opt/remnago".into()).into(),
            work_dir: get("WORK_DIR").unwrap_or_else(|| "/var/tmp/remnago-build".into()).into(),
            compress: flag("COMPRESS_BINARY", true)?,
            upx_args: get("UPX_ARGS")
                .unwrap_or_else(|| "--best --lzma".into())
                .split_whitespace()
                .map(String::from)
                .collect(),
            build_asn: flag("BUILD_ASN_DB", true)?,
            asn_url: get("ASN_INDEX_URL").unwrap_or_else(|| {
                "https://github.com/remnawave/asn-index/releases/latest/download/asn-prefixes.json".into()
            }),
            keep_go_cache: flag("KEEP_GO_CACHE", false)?,
            control_socket: get("CONTROL_SOCKET").unwrap_or_else(|| "/tmp/remnago-updater.sock".into()).into(),
        })
    }

    pub fn build_info_path(&self) -> PathBuf {
        self.out_dir.join("build.json")
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn parse_duration(v: &str) -> Option<Duration> {
    let v = v.trim().to_ascii_lowercase();
    let (num, mult) = match v.chars().last()? {
        's' => (&v[..v.len() - 1], 1),
        'm' => (&v[..v.len() - 1], 60),
        'h' => (&v[..v.len() - 1], 3600),
        'd' => (&v[..v.len() - 1], 86400),
        _ => (v.as_str(), 1),
    };
    num.trim().parse::<u64>().ok().map(|n| Duration::from_secs(n * mult))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("30m"), Some(Duration::from_secs(1800)));
        assert_eq!(parse_duration("6h"), Some(Duration::from_secs(21600)));
        assert_eq!(parse_duration("1d"), Some(Duration::from_secs(86400)));
        assert_eq!(parse_duration("abc"), None);
    }

    #[test]
    fn bools() {
        assert_eq!(parse_bool("TRUE"), Some(true));
        assert_eq!(parse_bool("off"), Some(false));
        assert_eq!(parse_bool("maybe"), None);
    }
}
