//! Terminal UI (`--GUI`), works over plain SSH:
//!   docker compose exec remnago-updater remnago-updater --GUI
//! Talks to the running daemon through its control socket. If no daemon is
//! running it works standalone (checks itself, builds only on request).

use std::cell::Cell;
use std::io::IsTerminal;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};

use crate::builder::short;
use crate::config::Config;
use crate::control::{self, Client, Status};
use crate::state::{Phase, State, human_size};
use crate::{Cmd, worker};

const POLL_EVERY: Duration = Duration::from_millis(1000);
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[allow(clippy::large_enum_variant)] // single instance
enum Backend {
    Daemon(Client),
    Local { cfg: Config, st: State, tx: Sender<Cmd> },
}

impl Backend {
    fn status(&self) -> Result<Status, String> {
        match self {
            Backend::Daemon(c) => c.status(),
            Backend::Local { cfg, st, .. } => Ok(control::collect(cfg, st)),
        }
    }

    fn send(&self, cmd: Cmd) -> Result<(), String> {
        match self {
            Backend::Daemon(c) => c.send(cmd),
            Backend::Local { st, tx, .. } => control::dispatch(st, tx, cmd),
        }
    }

    fn is_daemon(&self) -> bool {
        matches!(self, Backend::Daemon(_))
    }
}

struct App {
    backend: Backend,
    status: Option<Status>,
    conn_error: Option<String>,
    flash: Option<(String, Instant)>,
    confirm: bool,
    /// Log lines scrolled up from the bottom (0 = follow).
    scroll: usize,
    max_scroll: Cell<usize>,
    started: Instant,
}

pub fn run(cfg: Config, update_now: bool) -> Result<(), String> {
    if !std::io::stdout().is_terminal() {
        return Err("--GUI нужен интерактивный терминал: docker compose exec -it remnago-updater remnago-updater --GUI".into());
    }

    let backend = match Client::connect(&cfg.control_socket) {
        Some(c) => Backend::Daemon(c),
        None => {
            let st = State::new(false);
            st.log("демон не найден — автономный режим: проверка выполняется здесь, сборка только по [u]");
            let (tx, rx) = mpsc::channel();
            if update_now {
                let _ = tx.send(Cmd::Update);
            }
            let (wcfg, wst) = (cfg.clone(), st.clone());
            std::thread::spawn(move || worker(&wcfg, &wst, &rx, true));
            Backend::Local { cfg, st, tx }
        }
    };

    let mut app = App {
        backend,
        status: None,
        conn_error: None,
        flash: None,
        confirm: false,
        scroll: 0,
        max_scroll: Cell::new(0),
        started: Instant::now(),
    };
    if update_now && app.backend.is_daemon() {
        app.act(Cmd::Update);
    }

    let mut terminal = ratatui::init();
    let res = app.run(&mut terminal);
    ratatui::restore();
    res.map_err(|e| format!("терминал: {e}"))
}

impl App {
    fn run(&mut self, terminal: &mut DefaultTerminal) -> std::io::Result<()> {
        let mut last_poll: Option<Instant> = None;
        loop {
            if last_poll.is_none_or(|t| t.elapsed() >= POLL_EVERY) {
                self.refresh();
                last_poll = Some(Instant::now());
            }
            terminal.draw(|f| self.draw(f))?;

            if !event::poll(Duration::from_millis(120))? {
                continue;
            }
            let Event::Key(k) = event::read()? else { continue };
            if k.kind != KeyEventKind::Press {
                continue;
            }
            if k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c' | 'с')) {
                return Ok(());
            }
            if self.confirm {
                self.confirm = false;
                if matches!(k.code, KeyCode::Char('y' | 'Y' | 'н' | 'Н') | KeyCode::Enter) {
                    self.act(Cmd::Update);
                    last_poll = None;
                }
                continue;
            }
            // Second set of letters = same keys on the Russian layout.
            match k.code {
                KeyCode::Char('q' | 'й') | KeyCode::Esc => return Ok(()),
                KeyCode::Char('c' | 'с') => {
                    self.act(Cmd::Check);
                    last_poll = None;
                }
                KeyCode::Char('u' | 'г') => self.confirm = true,
                KeyCode::Char('r' | 'к') => last_poll = None,
                KeyCode::Up | KeyCode::Char('k' | 'л') => self.scroll_by(1),
                KeyCode::Down | KeyCode::Char('j' | 'о') => self.scroll_by(-1),
                KeyCode::PageUp => self.scroll_by(10),
                KeyCode::PageDown => self.scroll_by(-10),
                KeyCode::Home => self.scroll = self.max_scroll.get(),
                KeyCode::End => self.scroll = 0,
                _ => {}
            }
        }
    }

    fn refresh(&mut self) {
        match self.backend.status() {
            Ok(s) => {
                self.status = Some(s);
                self.conn_error = None;
            }
            Err(e) => self.conn_error = Some(e),
        }
    }

    fn act(&mut self, cmd: Cmd) {
        let msg = match self.backend.send(cmd) {
            Ok(()) => match cmd {
                Cmd::Check => "проверка запущена".to_string(),
                Cmd::Update => "обновление запущено".to_string(),
            },
            Err(e) => e,
        };
        self.flash = Some((msg, Instant::now()));
    }

    fn scroll_by(&mut self, delta: isize) {
        self.scroll = self.scroll.saturating_add_signed(delta).min(self.max_scroll.get());
    }

    fn phase(&self) -> Phase {
        self.status.as_ref().and_then(|s| s.state.phase).unwrap_or(Phase::Idle)
    }

    // ---------------------------------------------------------------- drawing

    fn draw(&self, f: &mut Frame) {
        let area = f.area();
        let banner = self.banner_lines();
        let banner_h = banner_height(&banner, area.width);
        let wide = area.width >= 100;
        let info_h = if wide { 9 } else { 17 };

        let [header, banner_area, info, log, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(banner_h),
            Constraint::Length(info_h),
            Constraint::Min(4),
            Constraint::Length(1),
        ])
        .areas(area);

        self.draw_header(f, header);
        f.render_widget(Paragraph::new(banner).wrap(Wrap { trim: false }), banner_area);

        let [left, right] = if wide {
            Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(info)
        } else {
            Layout::vertical([Constraint::Length(9), Constraint::Length(8)]).areas(info)
        };
        self.draw_installed(f, left);
        self.draw_remote(f, right);
        self.draw_log(f, log);
        self.draw_footer(f, footer);

        if self.confirm {
            draw_confirm(f, area);
        }
    }

    fn draw_header(&self, f: &mut Frame, area: Rect) {
        let (label, color) = match self.phase() {
            Phase::Idle => ("ожидание".to_string(), Color::Gray),
            Phase::Checking => (format!("{} проверка", self.spinner()), Color::Cyan),
            Phase::Building => (format!("{} обновление", self.spinner()), Color::Cyan),
        };
        let auto = self.status.as_ref().map(|s| s.auto_update);
        let mut spans = vec![
            " remnago updater ".bold().reversed(),
            Span::raw("  "),
            Span::styled(label, Style::new().fg(color).add_modifier(Modifier::BOLD)),
            Span::raw("   auto_update: "),
            match auto {
                Some(true) => "вкл".green().bold(),
                Some(false) => "выкл".yellow().bold(),
                None => "—".into(),
            },
            Span::raw("   режим: "),
            if self.backend.is_daemon() { "демон".into() } else { "автономный".yellow() },
        ];
        if let Some(s) = &self.status {
            spans.push(Span::raw(format!("   канал: {}", s.channel)).dark_gray());
        }
        f.render_widget(Line::from(spans), area);
    }

    fn banner_lines(&self) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        if let Some(e) = &self.conn_error {
            out.push(Line::from(format!(" ✖ нет связи с демоном: {e}")).red().bold());
        }
        let Some(s) = &self.status else { return out };
        match (&s.current, &s.state.remote) {
            (None, _) if s.state.phase == Some(Phase::Building) => {
                out.push(Line::from(" ● идёт первая установка — нода запустится, как только бинарь будет готов").cyan().bold())
            }
            (None, _) => out.push(Line::from(" ● бинаря ещё нет — нажмите [u], чтобы установить").yellow().bold()),
            (Some(c), Some(r)) if s.update_available => {
                let tail = if s.auto_update {
                    "будет установлено автоматически"
                } else {
                    "AUTO_UPDATE выключен — нажмите [u], чтобы обновить"
                };
                out.push(
                    Line::from(format!(
                        " 🔔 Доступно обновление: {} ({}) → {} ({}). {tail}",
                        c.version,
                        short(&c.commit),
                        r.reference,
                        short(&r.commit)
                    ))
                    .yellow()
                    .bold(),
                );
            }
            _ => {}
        }
        if let Some(e) = &s.state.last_error {
            out.push(Line::from(format!(" ✖ {e}")).red());
        }
        out
    }

    fn draw_installed(&self, f: &mut Frame, area: Rect) {
        let rows = match self.status.as_ref().and_then(|s| s.current.as_ref()) {
            Some(c) => vec![
                kv("Версия", c.version.clone().bold()),
                kv("Ref", format!("{} @ {}", c.reference, short(&c.commit)).into()),
                kv("Контракт", c.contract_version.clone().unwrap_or("—".into()).into()),
                kv(
                    "Размер",
                    if c.compressed {
                        Span::raw(format!("{}  UPX, было {}", human_size(c.size_final), human_size(c.size_raw)))
                    } else {
                        Span::raw(human_size(c.size_final))
                    },
                ),
                kv("ASN-база", if c.asn_db { "есть".green() } else { "нет".yellow() }),
                kv(
                    "Источник",
                    format!(
                        "{}, {}",
                        if c.source == "download" { "готовая сборка CI" } else { "собрано локально" },
                        c.go_version
                    )
                    .into(),
                ),
                kv("Собрано", local_time(&c.built_at).into()),
            ],
            None => vec![kv("Статус", "ещё не установлен".yellow())],
        };
        f.render_widget(Paragraph::new(rows).block(panel(" Установлено ")), area);
    }

    fn draw_remote(&self, f: &mut Frame, area: Rect) {
        let rows = match &self.status {
            Some(s) => vec![
                kv("URL", s.repo.clone().into()),
                kv(
                    "Последняя",
                    s.state
                        .remote
                        .as_ref()
                        .map(|r| format!("{} @ {}", r.reference, short(&r.commit)))
                        .unwrap_or("—".into())
                        .into(),
                ),
                kv("Проверено", s.state.last_check.clone().unwrap_or("—".into()).into()),
                kv("Интервал", human_interval(s.check_interval_secs).into()),
                kv(
                    "Источник",
                    match (s.source.as_str(), s.state.plan.as_deref()) {
                        ("build", _) => "локальная сборка".into(),
                        ("download", _) => "готовые сборки CI".into(),
                        (_, Some("build")) => "auto → локальная сборка".yellow(),
                        _ => "auto → готовые сборки CI".into(),
                    },
                ),
                kv("Итог", s.state.last_build_result.clone().unwrap_or("—".into()).into()),
            ],
            None => vec![kv("Статус", "загрузка…".into())],
        };
        f.render_widget(Paragraph::new(rows).block(panel(" Репозиторий ")), area);
    }

    fn draw_log(&self, f: &mut Frame, area: Rect) {
        let title = if self.scroll > 0 {
            format!(" Лог  ↑{}  (End — к последним) ", self.scroll)
        } else {
            " Лог ".to_string()
        };
        let block = panel(&title);
        let inner = block.inner(area);
        f.render_widget(block, area);

        let width = inner.width.max(1) as usize;
        let height = inner.height as usize;
        let logs = self.status.as_ref().map(|s| s.logs.as_slice()).unwrap_or(&[]);
        let rows: Vec<Line> = logs
            .iter()
            .flat_map(|l| {
                let style = log_style(l);
                wrap(l, width).into_iter().map(move |chunk| Line::styled(chunk, style))
            })
            .collect();

        let max_scroll = rows.len().saturating_sub(height);
        self.max_scroll.set(max_scroll);
        let end = rows.len() - self.scroll.min(max_scroll);
        let start = end.saturating_sub(height);
        f.render_widget(Paragraph::new(rows[start..end].to_vec()), inner);
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        let busy = self.phase() != Phase::Idle;
        let key = |k: &'static str, label: &'static str, enabled: bool| {
            let style = if enabled { Style::new() } else { Style::new().dark_gray() };
            [Span::styled(format!(" {k} "), style.reversed()), Span::styled(format!(" {label}  "), style)]
        };
        let mut spans: Vec<Span> = [
            key("c", "проверить", !busy),
            key("u", "обновить", !busy),
            key("↑↓ PgUp PgDn", "лог", true),
            key("q", "выход", true),
        ]
        .into_iter()
        .flatten()
        .collect();
        if let Some((msg, at)) = &self.flash
            && at.elapsed() < Duration::from_secs(4)
        {
            spans.push(Span::raw(format!("  {msg}")).cyan());
        }
        f.render_widget(Line::from(spans), area);
    }

    fn spinner(&self) -> &'static str {
        SPINNER[(self.started.elapsed().as_millis() / 100) as usize % SPINNER.len()]
    }
}

fn draw_confirm(f: &mut Frame, area: Rect) {
    let w = 58.min(area.width);
    let h = 6.min(area.height);
    let rect = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
    f.render_widget(Clear, rect);
    let text = vec![
        Line::from(""),
        Line::from(" Установить последнюю версию и перезапустить ноду?").bold(),
        Line::from(""),
        Line::from(vec![" y ".reversed(), " да    ".into(), " любая клавиша ".reversed(), " отмена".into()]),
    ];
    let block = Block::bordered().border_type(BorderType::Rounded).title(" Обновление ").yellow();
    f.render_widget(Paragraph::new(text).block(block), rect);
}

fn panel(title: &str) -> Block<'_> {
    Block::bordered().border_type(BorderType::Rounded).title(title.bold()).border_style(Style::new().dark_gray())
}

fn kv(k: &'static str, v: Span<'static>) -> Line<'static> {
    Line::from(vec![Span::raw(format!(" {k:<10}")).dark_gray(), v])
}

fn log_style(line: &str) -> Style {
    let body = line.get(20..).unwrap_or(line); // after the timestamp
    if body.starts_with("  [") {
        Style::new().dark_gray()
    } else if body.contains('❌') || body.contains('✖') {
        Style::new().red()
    } else if body.contains('🔔') || body.contains('⚠') {
        Style::new().yellow()
    } else if body.contains('✅') || body.contains('✓') {
        Style::new().green()
    } else {
        Style::new()
    }
}

/// Hard-wraps by terminal columns (emoji/CJK take two) so nothing is clipped
/// and the scrolling math stays exact.
fn wrap(s: &str, width: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;
    let mut rows = vec![String::new()];
    let mut used = 0;
    for ch in s.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > width && used > 0 {
            rows.push(String::new());
            used = 0;
        }
        rows.last_mut().unwrap().push(ch);
        used += w;
    }
    rows
}

fn banner_height(lines: &[Line], width: u16) -> u16 {
    let w = width.max(1) as usize;
    lines.iter().map(|l| l.width().div_ceil(w).max(1) as u16).sum::<u16>().min(4)
}

fn local_time(rfc3339: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(rfc3339)
        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| rfc3339.to_string())
}

fn human_interval(secs: u64) -> String {
    match secs {
        s if s % 86400 == 0 => format!("{} д", s / 86400),
        s if s % 3600 == 0 => format!("{} ч", s / 3600),
        s if s % 60 == 0 => format!("{} мин", s / 60),
        s => format!("{s} с"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_by_columns() {
        assert_eq!(wrap("абвгд", 2), vec!["аб", "вг", "д"]);
        assert_eq!(wrap("", 5), vec![""]);
        assert_eq!(wrap("a🔔bc", 3), vec!["a🔔", "bc"]);
    }

    #[test]
    fn intervals() {
        assert_eq!(human_interval(21600), "6 ч");
        assert_eq!(human_interval(1800), "30 мин");
        assert_eq!(human_interval(90), "90 с");
    }
}
