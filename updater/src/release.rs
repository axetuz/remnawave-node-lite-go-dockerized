//! Ready builds published by CI (`.github/workflows/build-node.yml`) as
//! rolling GitHub releases `build-<channel>`. Each release carries
//! `manifest.json` describing the binaries per architecture plus the ASN DB.
//! Downloads are verified against the manifest's sha256 and the binary must
//! start (`version`) before it is published to the node.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::builder::{self, BuildLock, TempDir};
use crate::config::{Channel, Config};
use crate::git::Remote;
use crate::state::{BuildInfo, State, human_size, now_rfc3339};

pub const MANIFEST_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub channel: String,
    pub repo: String,
    pub reference: String,
    pub commit: String,
    pub version: String,
    pub contract_version: Option<String>,
    pub go_version: String,
    pub built_at: String,
    pub binaries: BTreeMap<String, Asset>,
    pub asn: Option<Asset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Asset {
    pub file: String,
    pub sha256: String,
    pub size: u64,
    #[serde(default)]
    pub size_raw: u64,
    #[serde(default)]
    pub compressed: bool,
}

impl Manifest {
    pub fn remote(&self) -> Remote {
        Remote {
            reference: self.reference.clone(),
            commit: self.commit.clone(),
            version: Some(self.version.clone()),
        }
    }
}

/// Release tag for a channel: `build-release`, `build-main`, …
pub fn release_tag(channel: &Channel) -> String {
    match channel {
        Channel::Release => "build-release".into(),
        Channel::Branch(b) => format!("build-{}", b.replace('/', "-")),
    }
}

/// GOARCH-style name of the machine we run on.
pub fn host_arch() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Some("amd64"),
        "aarch64" => Some("arm64"),
        _ => None,
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(300)))
        .user_agent(concat!("remnago-updater/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn url(cfg: &Config, file: &str) -> String {
    format!("{}/{}/{}", cfg.releases_url, release_tag(&cfg.channel), file)
}

/// Downloads and validates the manifest for the configured channel.
pub fn fetch_manifest(cfg: &Config) -> Result<Manifest, String> {
    let u = url(cfg, "manifest.json");
    let body = agent()
        .get(&u)
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(404) => format!(
                "релиз {} ещё не опубликован ({u}) — запустите workflow «Build node binary» в GitHub Actions",
                release_tag(&cfg.channel)
            ),
            e => format!("{u}: {e}"),
        })?
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("{u}: {e}"))?;
    let m: Manifest = serde_json::from_str(&body).map_err(|e| format!("manifest.json: {e}"))?;

    if m.schema != MANIFEST_SCHEMA {
        return Err(format!("неподдерживаемая схема manifest.json: {} (обновите апдейтер)", m.schema));
    }
    if norm_repo(&m.repo) != norm_repo(&cfg.repo) {
        return Err(format!("готовые сборки сделаны из {}, а NODE_REPO = {}", m.repo, cfg.repo));
    }
    let arch = host_arch().ok_or_else(|| format!("архитектура {} не поддерживается", std::env::consts::ARCH))?;
    if !m.binaries.contains_key(arch) {
        return Err(format!("в релизе нет бинаря для {arch}"));
    }
    for a in m.binaries.values().chain(m.asn.iter()) {
        if a.file.is_empty() || a.file.contains(['/', '\\']) || a.file.starts_with('.') {
            return Err(format!("подозрительное имя файла в manifest.json: {:?}", a.file));
        }
    }
    Ok(m)
}

fn norm_repo(r: &str) -> String {
    let r = r.trim().trim_end_matches('/').to_ascii_lowercase();
    let r = r.strip_suffix(".git").unwrap_or(&r);
    r.trim_start_matches("https://").trim_start_matches("http://").to_string()
}

/// Installs the ready build described by `m` into the output directory.
pub fn install(cfg: &Config, m: &Manifest, st: &State) -> Result<BuildInfo, String> {
    let _lock = BuildLock::acquire(&cfg.out_dir)?;
    let started = std::time::Instant::now();
    let arch = host_arch().ok_or("архитектура не поддерживается")?;
    let asset = &m.binaries[arch];
    st.log(format!(
        "▶ загрузка готовой сборки {} @ {} ({}) для {arch}",
        m.reference,
        builder::short(&m.commit),
        release_tag(&cfg.channel)
    ));

    fs::create_dir_all(&cfg.work_dir).map_err(|e| format!("создание {}: {e}", cfg.work_dir.display()))?;
    let work = TempDir::new(cfg.work_dir.join(format!("download-{}", std::process::id())))?;

    let bin = work.path().join("remnanode-lite");
    download(st, &url(cfg, &asset.file), &bin, asset)?;
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    let version_output = builder::verify(&bin)?;
    st.log(format!("✓ бинарь запускается: {version_output}"));

    let asn_target = cfg.out_dir.join(builder::ASN_NAME);
    let mut asn_new = None;
    if let Some(a) = &m.asn {
        if file_sha256(&asn_target).as_deref() == Some(a.sha256.as_str()) {
            st.log("✓ ASN-база актуальна");
        } else {
            let p = work.path().join(builder::ASN_NAME);
            match download(st, &url(cfg, &a.file), &p, a) {
                Ok(()) => asn_new = Some(p),
                Err(e) => st.log(format!("⚠ ASN-база не обновлена ({e}); остаётся предыдущая")),
            }
        }
    }

    builder::publish(&bin, &cfg.out_dir.join(builder::BIN_NAME), 0o755)?;
    if let Some(p) = &asn_new {
        builder::publish(p, &asn_target, 0o644)?;
    }
    let info = BuildInfo {
        repo: cfg.repo.clone(),
        reference: m.reference.clone(),
        commit: m.commit.clone(),
        version: m.version.clone(),
        contract_version: m.contract_version.clone(),
        go_version: m.go_version.clone(),
        built_at: m.built_at.clone(),
        installed_at: now_rfc3339(),
        source: "download".into(),
        duration_secs: started.elapsed().as_secs(),
        size_raw: if asset.size_raw > 0 { asset.size_raw } else { asset.size },
        size_final: asset.size,
        compressed: asset.compressed,
        asn_db: asn_target.exists(),
        version_output,
    };
    builder::write_build_info(cfg, &info)?;
    st.log(format!(
        "✅ установлено за {}с: {} {}{}",
        info.duration_secs,
        info.version,
        human_size(info.size_final),
        if info.compressed { " (UPX)" } else { "" }
    ));
    Ok(info)
}

/// Streams `url` into `dest`, checking size and sha256 against the manifest.
fn download(st: &State, url: &str, dest: &Path, expect: &Asset) -> Result<(), String> {
    st.log(format!("⬇ {url}"));
    let mut resp = agent().get(url).call().map_err(|e| format!("{url}: {e}"))?;
    let mut reader = resp.body_mut().as_reader();
    let mut file = File::create(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("{url}: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        total += n as u64;
    }
    file.sync_all().map_err(|e| e.to_string())?;
    let sha = hex(&hasher.finalize());
    if total != expect.size {
        return Err(format!("{}: размер {total} вместо {}", expect.file, expect.size));
    }
    if !sha.eq_ignore_ascii_case(&expect.sha256) {
        return Err(format!("{}: sha256 не совпадает (релиз мог обновляться прямо сейчас — повторите позже)", expect.file));
    }
    st.log(format!("✓ {} {} sha256 OK", expect.file, human_size(total)));
    Ok(())
}

fn file_sha256(p: &Path) -> Option<String> {
    let mut f = File::open(p).ok()?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(hex(&h.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_normalization() {
        assert_eq!(
            norm_repo("https://github.com/ike-sh/remnawave-node-lite-go.git"),
            norm_repo("https://github.com/IKE-SH/remnawave-node-lite-go/")
        );
    }

    #[test]
    fn tags() {
        assert_eq!(release_tag(&Channel::Release), "build-release");
        assert_eq!(release_tag(&Channel::Branch("feat/x".into())), "build-feat-x");
    }

    #[test]
    fn sha_hex() {
        assert_eq!(
            hex(&Sha256::digest(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
