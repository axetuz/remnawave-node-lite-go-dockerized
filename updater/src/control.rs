//! Local control channel between the daemon and `--GUI` sessions started with
//! `docker compose exec`. One request per connection over a unix socket:
//! the client writes `status`, `check` or `update` + `\n` and reads one JSON line.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::Cmd;
use crate::config::Config;
use crate::state::{BuildInfo, Phase, Snapshot, State};

/// Everything the TUI shows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub repo: String,
    pub source: String,
    pub releases_url: String,
    pub channel: String,
    pub auto_update: bool,
    pub check_interval_secs: u64,
    pub compress: bool,
    pub current: Option<BuildInfo>,
    pub state: Snapshot,
    pub update_available: bool,
    pub logs: Vec<String>,
}

pub fn collect(cfg: &Config, st: &State) -> Status {
    let (snap, logs) = st.snapshot();
    let current = BuildInfo::read(&cfg.build_info_path());
    let update_available = match (&snap.remote, &current) {
        (Some(r), Some(c)) => r.commit != c.commit || c.repo != cfg.repo,
        (Some(_), None) => true,
        _ => false,
    };
    Status {
        repo: cfg.repo.clone(),
        source: cfg.source.to_string(),
        releases_url: cfg.releases_url.clone(),
        channel: cfg.channel.to_string(),
        auto_update: cfg.auto_update,
        check_interval_secs: cfg.check_interval.as_secs(),
        compress: cfg.compress,
        current,
        state: snap,
        update_available,
        logs,
    }
}

/// Queues a command for the worker unless it is already busy.
pub fn dispatch(st: &State, tx: &Sender<Cmd>, cmd: Cmd) -> Result<(), String> {
    let (snap, _) = st.snapshot();
    if snap.phase != Some(Phase::Idle) {
        return Err("уже выполняется проверка или сборка".into());
    }
    st.log(match cmd {
        Cmd::Update => "GUI: запрошено обновление",
        Cmd::Check => "GUI: запрошена проверка",
    });
    // Mark busy right away so a second key press can't queue a duplicate.
    st.update(|s| s.phase = Some(if matches!(cmd, Cmd::Update) { Phase::Building } else { Phase::Checking }));
    tx.send(cmd).map_err(|_| "рабочий поток остановлен".to_string())
}

pub fn serve(cfg: Config, st: State, tx: Sender<Cmd>) -> Result<(), String> {
    let path = cfg.control_socket.clone();
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            return Err(format!("{} уже занят другим запущенным демоном", path.display()));
        }
        let _ = std::fs::remove_file(&path); // stale socket from a previous run
    }
    let listener = UnixListener::bind(&path).map_err(|e| format!("сокет {}: {e}", path.display()))?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let _ = handle(&cfg, &st, &tx, conn);
        }
    });
    Ok(())
}

fn handle(cfg: &Config, st: &State, tx: &Sender<Cmd>, mut conn: UnixStream) -> std::io::Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut line = String::new();
    BufReader::new(&conn).read_line(&mut line)?;
    let reply = match line.trim() {
        "status" => serde_json::to_string(&collect(cfg, st)).unwrap_or_default(),
        c @ ("check" | "update") => {
            let cmd = if c == "update" { Cmd::Update } else { Cmd::Check };
            match dispatch(st, tx, cmd) {
                Ok(()) => r#"{"ok":true}"#.to_string(),
                Err(e) => serde_json::json!({ "ok": false, "error": e }).to_string(),
            }
        }
        other => serde_json::json!({ "ok": false, "error": format!("неизвестная команда {other:?}") }).to_string(),
    };
    conn.write_all(reply.as_bytes())?;
    conn.write_all(b"\n")
}

pub struct Client(PathBuf);

impl Client {
    /// Returns a client only if a daemon actually answers on the socket.
    pub fn connect(path: &Path) -> Option<Self> {
        let c = Client(path.to_path_buf());
        c.status().ok().map(|_| c)
    }

    fn request(&self, cmd: &str) -> Result<String, String> {
        let mut s = UnixStream::connect(&self.0).map_err(|e| format!("демон недоступен: {e}"))?;
        s.set_read_timeout(Some(Duration::from_secs(5))).ok();
        s.write_all(format!("{cmd}\n").as_bytes()).map_err(|e| e.to_string())?;
        let mut line = String::new();
        BufReader::new(&s).read_line(&mut line).map_err(|e| e.to_string())?;
        Ok(line)
    }

    pub fn status(&self) -> Result<Status, String> {
        serde_json::from_str(&self.request("status")?).map_err(|e| format!("ответ демона: {e}"))
    }

    pub fn send(&self, cmd: Cmd) -> Result<(), String> {
        let reply: serde_json::Value = serde_json::from_str(&self.request(match cmd {
            Cmd::Check => "check",
            Cmd::Update => "update",
        })?)
        .map_err(|e| e.to_string())?;
        if reply["ok"].as_bool() == Some(true) {
            Ok(())
        } else {
            Err(reply["error"].as_str().unwrap_or("ошибка").to_string())
        }
    }
}
