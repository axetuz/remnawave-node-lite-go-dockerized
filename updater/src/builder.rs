//! Clones the node sources, builds a stripped static `remnanode-lite`,
//! optionally packs it with UPX, verifies it still runs, and atomically
//! publishes it (plus the ASN database) into the shared output directory.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::config::Config;
use crate::git::Remote;
use crate::state::{BuildInfo, State, human_size, now_rfc3339};

pub const BIN_NAME: &str = "remnanode-lite";
pub const ASN_NAME: &str = "asn-prefixes.bin";

type Res<T> = Result<T, String>;

/// Holds an exclusive lock on `<out_dir>/.build.lock` so a `--update` run via
/// `docker compose exec` never races with the daemon.
pub struct BuildLock(#[allow(dead_code)] File);

impl BuildLock {
    pub fn acquire(out_dir: &Path) -> Res<Self> {
        fs::create_dir_all(out_dir).map_err(|e| format!("создание {}: {e}", out_dir.display()))?;
        let f = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(out_dir.join(".build.lock"))
            .map_err(|e| format!("lock-файл: {e}"))?;
        match f.try_lock() {
            Ok(()) => Ok(BuildLock(f)),
            Err(_) => Err("другая сборка уже выполняется".into()),
        }
    }
}

/// Removes the temporary build tree on every exit path.
pub struct TempDir(PathBuf);
impl TempDir {
    pub fn new(path: PathBuf) -> Res<Self> {
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).map_err(|e| format!("создание {}: {e}", path.display()))?;
        Ok(TempDir(path))
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn build(cfg: &Config, remote: &Remote, st: &State) -> Res<BuildInfo> {
    let _lock = BuildLock::acquire(&cfg.out_dir)?;
    let started = Instant::now();
    st.log(format!("▶ сборка {} @ {} ({})", cfg.repo, remote.reference, short(&remote.commit)));

    fs::create_dir_all(&cfg.work_dir).map_err(|e| format!("создание {}: {e}", cfg.work_dir.display()))?;
    let work = TempDir::new(cfg.work_dir.join(format!("build-{}", std::process::id())))?;
    let src = work.0.join("src");
    let out = work.0.join("out");
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;

    // 1. Sources: shallow clone of exactly the tracked ref.
    run(
        st,
        Command::new("git")
            .args(["-c", "advice.detachedHead=false", "clone", "--depth", "1", "--single-branch", "--branch"])
            .arg(&remote.reference)
            .arg("--")
            .arg(&cfg.repo)
            .arg(&src)
            .env("GIT_TERMINAL_PROMPT", "0"),
    )?;
    let commit = capture(Command::new("git").arg("-C").arg(&src).args(["rev-parse", "HEAD"]))?;
    if commit != remote.commit {
        st.log(format!("ℹ ref сдвинулся во время проверки: {} → {}", short(&remote.commit), short(&commit)));
    }

    // 2. Version metadata, same ldflags as the upstream release workflow.
    let module = read_module(&src)?;
    let contract = fs::read_to_string(src.join("internal/version/contract.version"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let version = match &remote.version {
        Some(v) => v.clone(),
        None => {
            let base = read_source_version(&src).unwrap_or_else(|| "0.0.0".into());
            format!("{base}+g{}", short(&commit))
        }
    };
    let mut ldflags = format!("-s -w -buildid= -X {module}/internal/version.Version={version}");
    if let Some(c) = &contract {
        ldflags.push_str(&format!(" -X {module}/internal/version.ContractVersion={c}"));
    }

    let (gocache, gomodcache) = if cfg.keep_go_cache {
        (cfg.work_dir.join("cache/go-build"), cfg.work_dir.join("cache/go-mod"))
    } else {
        (work.0.join("gocache"), work.0.join("gomod"))
    };
    let go = |args: &[&str]| {
        let mut c = Command::new("go");
        c.args(args)
            .current_dir(&src)
            .env("CGO_ENABLED", "0")
            .env("GOOS", "linux")
            .env("GOCACHE", &gocache)
            .env("GOMODCACHE", &gomodcache)
            .env("GOFLAGS", "-modcacherw");
        c
    };
    let go_version = capture(&mut go(&["env", "GOVERSION"])).unwrap_or_else(|_| "unknown".into());

    // 3. Node binary.
    st.log(format!("⚙ go build ({go_version}) version={version}"));
    let bin = out.join(BIN_NAME);
    run(st, go(&["build", "-trimpath", "-ldflags", &ldflags, "-o"]).arg(&bin).arg("./cmd/remnanode-lite"))?;
    let size_raw = file_size(&bin);
    let version_output = verify(&bin)?;
    st.log(format!("✓ бинарь собран: {} — {version_output}", human_size(size_raw)));

    // 4. UPX: smaller image/volume; fall back to the plain binary if the
    //    packed one fails to start for any reason.
    let mut compressed = false;
    if cfg.compress {
        compressed = compress(cfg, st, &bin);
    }

    // 5. ASN database (plugin asList), from the official remnawave/asn-index.
    let asn = out.join(ASN_NAME);
    let asn_db = cfg.build_asn && {
        match build_asn(st, &cfg.asn_url, &work.0, &asn, go(&["build", "-trimpath", "-ldflags", "-s -w", "-o"])) {
            Ok(()) => true,
            Err(e) => {
                st.log(format!("⚠ ASN-база не обновлена ({e}); остаётся предыдущая"));
                false
            }
        }
    };

    // 6. Publish atomically: files first, build.json last (it is the restart trigger).
    publish(&bin, &cfg.out_dir.join(BIN_NAME), 0o755)?;
    if asn_db {
        publish(&asn, &cfg.out_dir.join(ASN_NAME), 0o644)?;
    }
    let info = BuildInfo {
        repo: cfg.repo.clone(),
        reference: remote.reference.clone(),
        commit,
        version,
        contract_version: contract,
        go_version,
        built_at: now_rfc3339(),
        installed_at: now_rfc3339(),
        source: "build".into(),
        duration_secs: started.elapsed().as_secs(),
        size_raw,
        size_final: file_size(&cfg.out_dir.join(BIN_NAME)),
        compressed,
        asn_db: asn_db || cfg.out_dir.join(ASN_NAME).exists(),
        version_output,
    };
    write_build_info(cfg, &info)?;

    st.log(format!(
        "✅ готово за {}с: {} {} → {}{}",
        info.duration_secs,
        BIN_NAME,
        human_size(info.size_raw),
        human_size(info.size_final),
        if compressed { " (UPX)" } else { "" }
    ));
    Ok(info)
}

/// Atomically replaces build.json — the node entrypoint's restart trigger.
pub fn write_build_info(cfg: &Config, info: &BuildInfo) -> Res<()> {
    let json = serde_json::to_vec_pretty(info).map_err(|e| e.to_string())?;
    let tmp = cfg.out_dir.join(".build.json.tmp");
    fs::write(&tmp, json).map_err(|e| format!("запись build.json: {e}"))?;
    fs::rename(&tmp, cfg.build_info_path()).map_err(|e| format!("запись build.json: {e}"))
}

fn compress(cfg: &Config, st: &State, bin: &Path) -> bool {
    let packed = bin.with_extension("upx");
    let result = run(st, Command::new("upx").args(["-q", "--no-progress"]).args(&cfg.upx_args).arg("-o").arg(&packed).arg(bin))
        .and_then(|_| run(st, Command::new("upx").args(["-q", "-t"]).arg(&packed)))
        .and_then(|_| verify(&packed));
    match result {
        Ok(_) => match fs::rename(&packed, bin) {
            Ok(()) => {
                st.log(format!("✓ UPX: {}", human_size(file_size(bin))));
                true
            }
            Err(e) => {
                st.log(format!("⚠ UPX: {e}; используется несжатый бинарь"));
                false
            }
        },
        Err(e) => {
            let _ = fs::remove_file(&packed);
            st.log(format!("⚠ UPX не удался ({e}); используется несжатый бинарь"));
            false
        }
    }
}

fn build_asn(st: &State, url: &str, work: &Path, out: &Path, mut go_build: Command) -> Res<()> {
    let tool = work.join("asn-builder");
    run(st, go_build.arg(&tool).arg("./cmd/asn-builder"))?;
    let json = work.join("asn-prefixes.json");
    st.log(format!("⬇ ASN index: {url}"));
    run(st, Command::new("curl").args(["-fsSL", "--retry", "3", "--proto", "=https", "-o"]).arg(&json).arg(url))?;
    run(st, Command::new(&tool).args(["-format", "json", "-in"]).arg(&json).arg("-out").arg(out))?;
    if file_size(out) == 0 {
        return Err("asn-builder создал пустой файл".into());
    }
    st.log(format!("✓ ASN-база: {}", human_size(file_size(out))));
    Ok(())
}

/// The binary must actually start: `remnanode-lite version` exits 0.
pub fn verify(bin: &Path) -> Res<String> {
    let out = Command::new(bin)
        .arg("version")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("запуск {}: {e}", bin.display()))?;
    if !out.status.success() {
        return Err(format!("{} version завершился с {}", bin.display(), out.status));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Copies into the output dir under a temp name, then renames over the old
/// file. The running node keeps its open inode, so this is safe live.
pub fn publish(src: &Path, dst: &Path, mode: u32) -> Res<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = dst.with_extension("new");
    fs::copy(src, &tmp).map_err(|e| format!("копирование в {}: {e}", tmp.display()))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())?;
    fs::rename(&tmp, dst).map_err(|e| format!("замена {}: {e}", dst.display()))
}

fn read_module(src: &Path) -> Res<String> {
    let gomod = fs::read_to_string(src.join("go.mod")).map_err(|e| format!("go.mod: {e}"))?;
    gomod
        .lines()
        .find_map(|l| l.trim().strip_prefix("module ").map(|m| m.trim().to_string()))
        .ok_or_else(|| "в go.mod нет строки module".into())
}

fn read_source_version(src: &Path) -> Option<String> {
    let text = fs::read_to_string(src.join("internal/version/version.go")).ok()?;
    text.lines().find_map(|l| {
        let rest = l.trim().strip_prefix("var Version")?.split_once('"')?.1;
        Some(rest.split_once('"')?.0.to_string())
    })
}

fn file_size(p: &Path) -> u64 {
    fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

pub fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

fn capture(cmd: &mut Command) -> Res<String> {
    let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{:?}: {}", cmd.get_program(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Runs a command and streams its stdout+stderr into the log.
fn run(st: &State, cmd: &mut Command) -> Res<()> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("не удалось запустить {name}: {e}"))?;

    fn pump(st: State, r: impl Read + Send + 'static, name: String) -> std::thread::JoinHandle<Option<String>> {
        std::thread::spawn(move || {
            let mut last = None;
            for line in BufReader::new(r).lines().map_while(Result::ok) {
                // Module download chatter drowns out the useful lines.
                if !line.trim().is_empty() && !line.starts_with("go: downloading") {
                    st.log(format!("  [{name}] {line}"));
                    last = Some(line);
                }
            }
            last
        })
    }
    let h_out = pump(st.clone(), child.stdout.take().unwrap(), name.clone());
    let h_err = pump(st.clone(), child.stderr.take().unwrap(), name.clone());
    let status = child.wait().map_err(|e| e.to_string())?;
    let _ = h_out.join();
    let last_err = h_err.join().ok().flatten();
    if status.success() {
        Ok(())
    } else {
        Err(format!("{name} завершился с {status}{}", last_err.map(|l| format!(": {l}")).unwrap_or_default()))
    }
}
