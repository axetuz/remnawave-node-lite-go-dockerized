use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::git::Remote;

const LOG_CAPACITY: usize = 600;

/// Written next to the binary (`build.json`). The node entrypoint watches this
/// file and restarts remnanode-lite when it changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildInfo {
    pub repo: String,
    pub reference: String,
    pub commit: String,
    pub version: String,
    pub contract_version: Option<String>,
    pub go_version: String,
    pub built_at: String,
    /// When it was put into the volume (differs from built_at for downloads).
    #[serde(default)]
    pub installed_at: String,
    /// "build" (compiled here) or "download" (ready CI build).
    #[serde(default)]
    pub source: String,
    pub duration_secs: u64,
    pub size_raw: u64,
    pub size_final: u64,
    pub compressed: bool,
    pub asn_db: bool,
    pub version_output: String,
}

impl BuildInfo {
    pub fn read(path: &Path) -> Option<Self> {
        let data = std::fs::read(path).ok()?;
        serde_json::from_slice(&data).ok()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Idle,
    Checking,
    Building,
}

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub struct Snapshot {
    pub phase: Option<Phase>,
    pub remote: Option<Remote>,
    pub last_check: Option<String>,
    pub last_error: Option<String>,
    pub last_build_result: Option<String>,
    /// "download" or "build" — how the next update will be obtained.
    pub plan: Option<String>,
}

struct Inner {
    snap: Snapshot,
    logs: VecDeque<String>,
    echo: bool,
}

/// Shared between the worker loop, the control socket and the TUI. In daemon
/// mode every log line also goes to stdout (`docker compose logs`); the
/// in-process TUI turns that off so it doesn't scribble over the screen.
#[derive(Clone)]
pub struct State(Arc<Mutex<Inner>>);

impl State {
    pub fn new(echo: bool) -> Self {
        State(Arc::new(Mutex::new(Inner {
            snap: Snapshot { phase: Some(Phase::Idle), ..Default::default() },
            logs: VecDeque::with_capacity(LOG_CAPACITY),
            echo,
        })))
    }

    pub fn log(&self, msg: impl AsRef<str>) {
        let line = format!("{} {}", now_local(), msg.as_ref());
        let mut g = self.0.lock().unwrap();
        if g.echo {
            println!("{line}");
        }
        if g.logs.len() == LOG_CAPACITY {
            g.logs.pop_front();
        }
        g.logs.push_back(line);
    }

    pub fn update(&self, f: impl FnOnce(&mut Snapshot)) {
        f(&mut self.0.lock().unwrap().snap);
    }

    pub fn snapshot(&self) -> (Snapshot, Vec<String>) {
        let g = self.0.lock().unwrap();
        (g.snap.clone(), g.logs.iter().cloned().collect())
    }
}

pub fn now_local() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

pub fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[i]) }
}
