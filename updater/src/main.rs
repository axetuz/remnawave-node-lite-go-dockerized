mod builder;
mod config;
mod control;
mod git;
mod release;
mod state;
mod tui;

use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

use builder::short;
use config::{Config, Source};
use git::Remote;
use state::{BuildInfo, Phase, State, now_local};

#[derive(Debug, Clone, Copy)]
pub enum Cmd {
    Check,
    Update,
}

const HELP: &str = "\
remnago-updater — проверяет обновления remnanode-lite и собирает сжатый бинарь для ноды

Использование:
  remnago-updater            демон: проверка по расписанию (CHECK_INTERVAL)
  remnago-updater --GUI      интерфейс в терминале (работает по SSH):
                               docker compose exec remnago-updater remnago-updater --GUI
  remnago-updater --update   принудительно установить последнюю версию и выйти
                             (вместе с --GUI — открыть интерфейс и сразу начать сборку)
  remnago-updater --check    только проверить наличие обновления (код 10 — есть обновление)
  remnago-updater --health   код 0, если готовый бинарь есть (для healthcheck)

Откуда берётся новая версия (BUILD_SOURCE):
  auto      готовая сборка из GitHub Releases (RELEASES_URL), иначе локальная сборка
  download  только готовая сборка
  build     только локальная сборка (нужен образ UPDATER_TARGET=full)

Поведение при найденном обновлении:
  AUTO_UPDATE=true   собрать и опубликовать автоматически (нода перезапустится сама)
  AUTO_UPDATE=false  только уведомление в логах и в GUI

Настройки читаются из окружения и .env (ключи без учёта регистра).
";

#[derive(Default)]
struct Args {
    gui: bool,
    update: bool,
    check: bool,
    health: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args::default();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--GUI" | "--gui" => a.gui = true,
            "--update" | "--UPDATE" => a.update = true,
            "--check" => a.check = true,
            "--health" => a.health = true,
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("remnago-updater {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            other => return Err(format!("неизвестный аргумент {other:?}\n\n{HELP}")),
        }
    }
    Ok(a)
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ошибка конфигурации: {e}");
            return ExitCode::from(2);
        }
    };

    if args.health {
        let ok = BuildInfo::read(&cfg.build_info_path()).is_some() && cfg.out_dir.join("remnanode-lite").is_file();
        return if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }

    if args.gui {
        return match tui::run(cfg, args.update) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }

    let st = State::new(true);

    if args.check {
        return match check(&cfg, &st) {
            Some((Status::UpdateAvailable, ..)) => ExitCode::from(10),
            Some(_) => ExitCode::SUCCESS,
            None => ExitCode::FAILURE,
        };
    }

    if args.update {
        st.log("принудительное обновление (--update)");
        return if cycle(&cfg, &st, true, false) { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }

    daemon(cfg, st)
}

fn daemon(cfg: Config, st: State) -> ExitCode {
    st.log(format!(
        "remnago-updater {} | source={} releases={} | repo={} channel={} auto_update={} interval={}s compress={} out={}",
        env!("CARGO_PKG_VERSION"),
        cfg.source,
        cfg.releases_url,
        cfg.repo,
        cfg.channel,
        cfg.auto_update,
        cfg.check_interval.as_secs(),
        cfg.compress,
        cfg.out_dir.display()
    ));
    let (tx, rx) = mpsc::channel::<Cmd>();
    match control::serve(cfg.clone(), st.clone(), tx) {
        Ok(()) => st.log(format!(
            "интерфейс: docker compose exec remnago-updater remnago-updater --GUI (сокет {})",
            cfg.control_socket.display()
        )),
        Err(e) => st.log(format!("⚠ управляющий сокет недоступен, --GUI будет работать автономно: {e}")),
    }
    worker(&cfg, &st, &rx, false);
    ExitCode::SUCCESS
}

/// Check → (maybe) build loop. Wakes up on the interval or on a command.
/// `passive` (in-process TUI without a daemon): only check on its own,
/// build only when the user asks.
pub fn worker(cfg: &Config, st: &State, rx: &Receiver<Cmd>, passive: bool) {
    let mut force = false;
    loop {
        let ok = cycle(cfg, st, force, passive);
        force = false;
        // After a failure retry sooner: within a minute while the node has
        // no binary at all (it is waiting), otherwise within 5 minutes.
        let wait = if ok {
            cfg.check_interval
        } else if BuildInfo::read(&cfg.build_info_path()).is_none() {
            cfg.check_interval.min(Duration::from_secs(60))
        } else {
            cfg.check_interval.min(Duration::from_secs(300))
        };
        if !ok {
            st.log(format!("повтор через {} с", wait.as_secs()));
        }
        match rx.recv_timeout(wait) {
            Ok(Cmd::Update) => force = true,
            Ok(Cmd::Check) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[derive(PartialEq)]
enum Status {
    Missing,
    UpToDate,
    UpdateAvailable,
}

/// How the next update will be obtained.
#[allow(clippy::large_enum_variant)] // one value per check
enum Plan {
    Download(release::Manifest),
    Build,
}

fn go_available() -> bool {
    std::process::Command::new("go")
        .arg("version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Finds the newest version: the CI manifest and/or `git ls-remote`.
fn resolve(cfg: &Config, st: &State) -> Result<(Remote, Plan), String> {
    let local = || git::resolve(&cfg.repo, &cfg.channel).map(|r| (r, Plan::Build));
    match cfg.source {
        Source::Build => local(),
        Source::Download => release::fetch_manifest(cfg).map(|m| (m.remote(), Plan::Download(m))),
        Source::Auto => match release::fetch_manifest(cfg) {
            Ok(m) => Ok((m.remote(), Plan::Download(m))),
            Err(e) if go_available() => {
                st.log(format!("⚠ готовая сборка недоступна ({e}) — будет локальная сборка"));
                local()
            }
            Err(e) => Err(format!("готовая сборка недоступна: {e}. Локальная сборка невозможна — нет Go (UPDATER_TARGET=full)")),
        },
    }
}

/// Resolves the newest version and compares it with the published build.
fn check(cfg: &Config, st: &State) -> Option<(Status, Remote, Plan)> {
    st.update(|s| s.phase = Some(Phase::Checking));
    let result = resolve(cfg, st);
    st.update(|s| {
        s.phase = Some(Phase::Idle);
        s.last_check = Some(now_local());
    });
    let (remote, plan) = match result {
        Ok(r) => r,
        Err(e) => {
            st.log(format!("❌ проверка обновлений: {e}"));
            st.update(|s| s.last_error = Some(e));
            return None;
        }
    };
    st.update(|s| {
        s.remote = Some(remote.clone());
        s.last_error = None;
        s.plan = Some(match plan {
            Plan::Download(_) => "download".into(),
            Plan::Build => "build".into(),
        });
    });

    let status = match BuildInfo::read(&cfg.build_info_path()) {
        None => {
            st.log(format!("ℹ бинаря ещё нет; последняя версия: {} ({})", remote.reference, short(&remote.commit)));
            Status::Missing
        }
        Some(cur) if cur.commit == remote.commit && cur.repo == cfg.repo => {
            st.log(format!("✓ актуально: {} ({})", cur.version, short(&cur.commit)));
            Status::UpToDate
        }
        Some(cur) => {
            let hint = if cfg.auto_update {
                "AUTO_UPDATE=true — обновляю автоматически"
            } else {
                "AUTO_UPDATE=false — обновите вручную: \
                 `docker compose exec remnago-updater remnago-updater --update` или клавишей [u] в --GUI"
            };
            st.log(format!(
                "🔔 ДОСТУПНО ОБНОВЛЕНИЕ remnanode-lite: {} ({}) → {} ({}). {hint}",
                cur.version,
                short(&cur.commit),
                remote.reference,
                short(&remote.commit)
            ));
            Status::UpdateAvailable
        }
    };
    Some((status, remote, plan))
}

/// One check (+ install if needed). Returns false on failure.
fn cycle(cfg: &Config, st: &State, force: bool, passive: bool) -> bool {
    let Some((status, remote, plan)) = check(cfg, st) else { return false };
    let automatic = !passive && (status == Status::Missing || (status == Status::UpdateAvailable && cfg.auto_update));
    if !(force || automatic) {
        return true;
    }

    st.update(|s| s.phase = Some(Phase::Building));
    let res = match plan {
        Plan::Build => builder::build(cfg, &remote, st),
        Plan::Download(m) => match release::install(cfg, &m, st) {
            Err(e) if cfg.source == Source::Auto && go_available() => {
                st.log(format!("⚠ загрузка не удалась ({e}) — собираю локально"));
                git::resolve(&cfg.repo, &cfg.channel).and_then(|r| builder::build(cfg, &r, st))
            }
            other => other,
        },
    };
    st.update(|s| {
        s.phase = Some(Phase::Idle);
        match &res {
            Ok(info) => {
                s.last_error = None;
                s.last_build_result = Some(format!("{} установлен {}", info.version, now_local()));
            }
            Err(e) => {
                s.last_error = Some(e.clone());
                s.last_build_result = Some(format!("ошибка обновления {}", now_local()));
            }
        }
    });
    match res {
        Ok(_) => true,
        Err(e) => {
            st.log(format!("❌ обновление не удалось: {e}. Текущий бинарь не тронут."));
            false
        }
    }
}
