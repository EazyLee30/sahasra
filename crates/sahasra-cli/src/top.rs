//! Ratatui + Crossterm real-time terminal dashboard (`sahasra top`, `docs/05` §6.2).

use std::io::{self, Stdout};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Gauge, Paragraph, Row, Table, TableState};
use ratatui::{Frame, Terminal};
use sahasra_core::{HandState, HandSummary, HealthResponse, InteractionMode, TakeoverRequest};
use serde::{Deserialize, Serialize};

use crate::cli::TopArgs;
use crate::client::{DaemonClient, ResumeRequest};
use crate::error::CliError;
use crate::output::format_uptime;

/// Single-shot JSON snapshot DTO emitted by `sahasra top --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopSnapshot {
    pub health: HealthResponse,
    pub hands: Vec<HandSummary>,
}

/// Pure renderable state for [`render_frame`], decoupled from terminal I/O for `TestBackend` tests.
#[derive(Debug, Clone)]
pub struct TopState {
    pub health: HealthResponse,
    pub hands: Vec<HandSummary>,
    pub selected: usize,
    pub filter: Option<String>,
    pub status_message: Option<String>,
}

impl TopState {
    /// Creates a new [`TopState`] with initial daemon health, hands list, and optional filter.
    pub fn new(health: HealthResponse, hands: Vec<HandSummary>, filter: Option<String>) -> Self {
        Self {
            health,
            hands,
            selected: 0,
            filter,
            status_message: None,
        }
    }

    /// Returns references to Hands matching the active substring filter (if any).
    pub fn filtered_hands(&self) -> Vec<&HandSummary> {
        let Some(expr) = self
            .filter
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return self.hands.iter().collect();
        };
        let needle = expr.to_ascii_lowercase();
        self.hands
            .iter()
            .filter(|hand| hand_matches_filter(hand, &needle))
            .collect()
    }

    /// Returns the currently selected Hand summary, if the filtered list is non-empty.
    pub fn selected_hand(&self) -> Option<&HandSummary> {
        let visible = self.filtered_hands();
        if visible.is_empty() {
            return None;
        }
        let idx = self.selected.min(visible.len() - 1);
        visible.get(idx).copied()
    }

    /// Clamps selection index after data refreshes or filter updates.
    pub fn clamp_selection(&mut self) {
        let len = self.filtered_hands().len();
        if len == 0 {
            self.selected = 0;
        } else if self.selected >= len {
            self.selected = len - 1;
        }
    }

    /// Moves selection down by one row (wrapping around).
    pub fn select_next(&mut self) {
        let len = self.filtered_hands().len();
        if len > 0 {
            self.selected = (self.selected + 1) % len;
        }
    }

    /// Moves selection up by one row (wrapping around).
    pub fn select_prev(&mut self) {
        let len = self.filtered_hands().len();
        if len > 0 {
            self.selected = if self.selected == 0 {
                len - 1
            } else {
                self.selected - 1
            };
        }
    }
}

/// Fetches a single-shot [`TopSnapshot`] (for `sahasra top --json` or initial dashboard load).
pub async fn fetch_snapshot(
    client: &DaemonClient,
    filter: Option<&str>,
) -> Result<TopSnapshot, CliError> {
    let health = client.health().await?;
    let mut hands = client.list_hands(None, None).await?;
    if let Some(expr) = filter.map(str::trim).filter(|s| !s.is_empty()) {
        let needle = expr.to_ascii_lowercase();
        hands.retain(|hand| hand_matches_filter(hand, &needle));
    }
    Ok(TopSnapshot { health, hands })
}

/// Runs the interactive Ratatui terminal control deck (`sahasra top`).
pub async fn run_interactive(client: &DaemonClient, args: &TopArgs) -> Result<(), CliError> {
    let initial_health = client.health().await?;
    let initial_hands = client.list_hands(None, None).await?;
    let mut state = TopState::new(initial_health, initial_hands, args.filter.clone());

    let mut guard = TerminalGuard::enter(!args.no_alt_screen)?;
    let refresh_interval = Duration::from_millis(args.refresh_ms.max(100));
    let mut last_refresh = Instant::now();

    loop {
        guard
            .terminal
            .draw(|frame| render_frame(frame, &state))
            .map_err(|err| CliError::Runtime(format!("failed rendering TUI frame: {err}")))?;

        if last_refresh.elapsed() >= refresh_interval {
            refresh_state(client, &mut state).await;
            last_refresh = Instant::now();
        }

        let poll_wait = Duration::from_millis(50);
        let has_event = event::poll(poll_wait)
            .map_err(|err| CliError::Runtime(format!("terminal event poll failed: {err}")))?;
        if !has_event {
            continue;
        }

        if let Event::Key(key) = event::read()
            .map_err(|err| CliError::Runtime(format!("terminal event read failed: {err}")))?
        {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                return Err(CliError::Interrupted);
            }

            match key.code {
                KeyCode::Char('q') => return Ok(()),
                KeyCode::Down | KeyCode::Char('j') => state.select_next(),
                KeyCode::Up | KeyCode::Char('k') => state.select_prev(),
                KeyCode::Char('r') => {
                    refresh_state(client, &mut state).await;
                    state.status_message = Some("Refreshed state from sahasrad.".to_owned());
                    last_refresh = Instant::now();
                }
                KeyCode::Char('t' | 'g') => {
                    handle_takeover_action(client, &mut state).await;
                    last_refresh = Instant::now();
                }
                KeyCode::Char('p') => {
                    handle_resume_action(client, &mut state).await;
                    last_refresh = Instant::now();
                }
                KeyCode::Char('h') => {
                    handle_hibernate_action(client, &mut state).await;
                    last_refresh = Instant::now();
                }
                KeyCode::Char('x') => {
                    handle_close_action(client, &mut state).await;
                    last_refresh = Instant::now();
                }
                _ => {}
            }
        }
    }
}

/// Renders one complete `sahasra top` frame into `frame` (testable with `TestBackend`).
pub fn render_frame(frame: &mut Frame<'_>, state: &TopState) {
    let area = frame.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(5),
            Constraint::Min(6),
            Constraint::Length(3),
        ])
        .split(area);

    render_header(frame, chunks[0], state);
    render_hands_table(frame, chunks[1], state);
    render_footer(frame, chunks[2], state);
}

fn render_header(frame: &mut Frame<'_>, area: Rect, state: &TopState) {
    let header_block = Block::default()
        .borders(Borders::ALL)
        .title(" SAHASRA TOP ");
    let inner = header_block.inner(area);
    frame.render_widget(header_block, area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(inner);

    let running = state
        .hands
        .iter()
        .filter(|h| h.state == HandState::Running)
        .count();
    let paused = state
        .hands
        .iter()
        .filter(|h| h.state == HandState::Paused)
        .count();
    let hibernated = state
        .hands
        .iter()
        .filter(|h| h.state == HandState::Hibernated)
        .count();

    let summary_line = Line::from(vec![
        Span::styled(
            format!("sahasrad v{}", state.health.version),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "  |  Edition: {}  |  PID: {}  |  Up: {}",
            state.health.edition,
            state.health.pid,
            format_uptime(state.health.uptime_secs)
        )),
    ]);
    frame.render_widget(Paragraph::new(summary_line), rows[0]);

    let mut counts_spans = vec![
        Span::raw(format!("Active Hands: {}  (", state.health.active_hands)),
        Span::styled(format!("{running} Run"), Style::default().fg(Color::Green)),
        Span::raw(" · "),
        Span::styled(
            format!("{paused} Paused/Takeover"),
            Style::default().fg(Color::Yellow),
        ),
        Span::raw(" · "),
        Span::styled(
            format!("{hibernated} Hib"),
            Style::default().fg(Color::DarkGray),
        ),
        Span::raw(")"),
    ];
    if let Some(filter) = state.filter.as_deref().filter(|f| !f.trim().is_empty()) {
        counts_spans.push(Span::styled(
            format!("  |  Filter: {filter}"),
            Style::default().fg(Color::Magenta),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(counts_spans)), rows[1]);

    let ratio = ram_ratio(state.health.total_rss_mb, state.health.max_ram_mb);
    let pct = ram_percent(state.health.total_rss_mb, state.health.max_ram_mb);
    let gauge_color = if pct >= 85 {
        Color::Red
    } else if pct >= 70 {
        Color::Yellow
    } else {
        Color::Green
    };
    let label = format!(
        "RAM Budget: {} / {} MiB ({pct}%)",
        state.health.total_rss_mb, state.health.max_ram_mb
    );
    let gauge = Gauge::default()
        .gauge_style(Style::default().fg(gauge_color).bg(Color::DarkGray))
        .ratio(ratio)
        .label(label);
    frame.render_widget(gauge, rows[2]);
}

fn render_hands_table(frame: &mut Frame<'_>, area: Rect, state: &TopState) {
    let visible = state.filtered_hands();
    let header = Row::new([
        Cell::from("ID"),
        Cell::from("Name"),
        Cell::from("Enclave"),
        Cell::from("Engine/Mode"),
        Cell::from("State"),
        Cell::from("RSS MiB"),
        Cell::from("URL"),
    ])
    .style(
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    );

    let rows: Vec<Row<'_>> = visible
        .iter()
        .map(|hand| {
            let state_label = if hand.state == HandState::Paused
                && hand.interaction_mode == InteractionMode::Takeover
            {
                "TAKEOVER".to_owned()
            } else {
                hand.state.to_string()
            };
            let state_style = match hand.state {
                HandState::Running => Style::default().fg(Color::Green),
                HandState::Paused => Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
                HandState::Failed => Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                HandState::Hibernated | HandState::Closed => Style::default().fg(Color::DarkGray),
                HandState::Created | HandState::Starting => Style::default().fg(Color::Blue),
            };
            Row::new([
                Cell::from(hand.hand_id.as_str().to_owned()),
                Cell::from(hand.name.clone()),
                Cell::from(hand.enclave.clone()),
                Cell::from(format!("{}/{}", hand.engine_mode, hand.interaction_mode)),
                Cell::from(state_label).style(state_style),
                Cell::from(format!("{} MiB", hand.rss_mb)),
                Cell::from(hand.url.as_deref().unwrap_or("about:blank").to_owned()),
            ])
        })
        .collect();

    let widths = [
        Constraint::Length(8),
        Constraint::Length(16),
        Constraint::Length(12),
        Constraint::Length(14),
        Constraint::Length(12),
        Constraint::Length(10),
        Constraint::Min(18),
    ];

    let title = format!(" Hands ({}) ", visible.len());
    let table = Table::new(rows, widths)
        .header(header)
        .block(Block::default().borders(Borders::ALL).title(title))
        .row_highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");

    let mut table_state = TableState::default();
    if !visible.is_empty() {
        table_state.select(Some(state.selected.min(visible.len() - 1)));
    }
    frame.render_stateful_widget(table, area, &mut table_state);
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, state: &TopState) {
    let footer_block = Block::default().borders(Borders::ALL);
    let inner = footer_block.inner(area);
    frame.render_widget(footer_block, area);

    let keys_line = if let Some(msg) = &state.status_message {
        Line::from(vec![
            Span::styled(
                "[q] quit  [r] refresh  [t] takeover  [h] hibernate  [x] close",
                Style::default().fg(Color::Gray),
            ),
            Span::raw("  |  "),
            Span::styled(msg.as_str(), Style::default().fg(Color::Yellow)),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                "[q]",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" quit  "),
            Span::styled(
                "[r]",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" refresh  "),
            Span::styled(
                "[t]",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" takeover  "),
            Span::styled(
                "[h]",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" hibernate  "),
            Span::styled(
                "[x]",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" close  "),
            Span::styled(
                "[p]",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" resume  "),
            Span::styled(
                "[↑/↓]",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" select"),
        ])
    };
    frame.render_widget(Paragraph::new(keys_line), inner);
}

async fn refresh_state(client: &DaemonClient, state: &mut TopState) {
    match client.health().await {
        Ok(health) => state.health = health,
        Err(err) => {
            state.status_message = Some(format!("health refresh failed: {err}"));
            return;
        }
    }
    match client.list_hands(None, None).await {
        Ok(hands) => {
            state.hands = hands;
            state.clamp_selection();
        }
        Err(err) => {
            state.status_message = Some(format!("hands refresh failed: {err}"));
        }
    }
}

async fn handle_takeover_action(client: &DaemonClient, state: &mut TopState) {
    let Some(hand_id) = state.selected_hand().map(|h| h.hand_id.as_str().to_owned()) else {
        state.status_message = Some("No Hand selected for takeover.".to_owned());
        return;
    };
    let req = TakeoverRequest {
        reason: Some("sahasra top interactive takeover".to_owned()),
    };
    match client.takeover_hand(&hand_id, &req).await {
        Ok(updated) => {
            state.status_message = Some(format!(
                "Takeover active on {} (state: {}).",
                updated.hand_id, updated.state
            ));
            refresh_state(client, state).await;
        }
        Err(err) => {
            state.status_message = Some(format!("takeover `{hand_id}` failed: {err}"));
        }
    }
}

async fn handle_resume_action(client: &DaemonClient, state: &mut TopState) {
    let Some(hand_id) = state.selected_hand().map(|h| h.hand_id.as_str().to_owned()) else {
        state.status_message = Some("No Hand selected to resume.".to_owned());
        return;
    };
    let req = ResumeRequest {
        note: None,
        snapshot: true,
    };
    match client.resume_hand(&hand_id, &req).await {
        Ok(updated) => {
            state.status_message = Some(format!(
                "Resumed {} (state: {}).",
                updated.hand_id, updated.state
            ));
            refresh_state(client, state).await;
        }
        Err(err) => {
            state.status_message = Some(format!("resume `{hand_id}` failed: {err}"));
        }
    }
}

async fn handle_hibernate_action(client: &DaemonClient, state: &mut TopState) {
    let Some(hand_id) = state.selected_hand().map(|h| h.hand_id.as_str().to_owned()) else {
        state.status_message = Some("No Hand selected to hibernate.".to_owned());
        return;
    };
    match client.hibernate_hand(&hand_id).await {
        Ok(updated) => {
            state.status_message = Some(format!(
                "Hibernated {} (state: {}).",
                updated.hand_id, updated.state
            ));
            refresh_state(client, state).await;
        }
        Err(err) => {
            state.status_message = Some(format!("hibernate `{hand_id}` failed: {err}"));
        }
    }
}

async fn handle_close_action(client: &DaemonClient, state: &mut TopState) {
    let Some(hand_id) = state.selected_hand().map(|h| h.hand_id.as_str().to_owned()) else {
        state.status_message = Some("No Hand selected to close.".to_owned());
        return;
    };
    match client.delete_hand(&hand_id).await {
        Ok(closed) => {
            state.status_message = Some(format!("Closed {}.", closed.hand_id));
            refresh_state(client, state).await;
        }
        Err(err) => {
            state.status_message = Some(format!("close `{hand_id}` failed: {err}"));
        }
    }
}

fn hand_matches_filter(hand: &HandSummary, needle_lower: &str) -> bool {
    hand.hand_id
        .as_str()
        .to_ascii_lowercase()
        .contains(needle_lower)
        || hand.name.to_ascii_lowercase().contains(needle_lower)
        || hand.enclave.to_ascii_lowercase().contains(needle_lower)
        || hand.state.as_str().contains(needle_lower)
        || hand
            .url
            .as_deref()
            .is_some_and(|u| u.to_ascii_lowercase().contains(needle_lower))
}

#[allow(clippy::cast_precision_loss)]
fn ram_ratio(used_mb: u64, max_mb: u64) -> f64 {
    if max_mb == 0 {
        return 0.0;
    }
    ((used_mb as f64) / (max_mb as f64)).clamp(0.0, 1.0)
}

fn ram_percent(used_mb: u64, max_mb: u64) -> u64 {
    if max_mb == 0 {
        return 0;
    }
    used_mb.saturating_mul(100).saturating_div(max_mb).min(100)
}

/// RAII guard restoring raw terminal mode and alternate screen on exit or panic.
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    alt_screen: bool,
}

impl TerminalGuard {
    fn enter(alt_screen: bool) -> Result<Self, CliError> {
        enable_raw_mode().map_err(|err| {
            CliError::Runtime(format!("failed enabling raw terminal mode: {err}"))
        })?;
        let mut stdout = io::stdout();
        if alt_screen && let Err(err) = execute!(stdout, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(CliError::Runtime(format!(
                "failed entering alternate screen: {err}"
            )));
        }
        let backend = CrosstermBackend::new(stdout);
        let terminal = match Terminal::new(backend) {
            Ok(term) => term,
            Err(err) => {
                let _ = disable_raw_mode();
                if alt_screen {
                    let _ = execute!(io::stdout(), LeaveAlternateScreen);
                }
                return Err(CliError::Runtime(format!(
                    "failed initializing Ratatui terminal: {err}"
                )));
            }
        };
        Ok(Self {
            terminal,
            alt_screen,
        })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        if self.alt_screen {
            let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        }
        let _ = self.terminal.show_cursor();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::Utc;
    use ratatui::backend::TestBackend;
    use sahasra_core::{BrowserEngine, Edition, EngineMode, HandId, HandKind};

    use super::*;

    fn sample_health(used_mb: u64, max_mb: u64) -> HealthResponse {
        HealthResponse {
            status: "ok".to_owned(),
            version: "0.1.0".to_owned(),
            pid: 48_210,
            uptime_secs: 4_320,
            edition: Edition::Community,
            active_hands: 2,
            total_rss_mb: used_mb,
            max_ram_mb: max_mb,
            socket_path: "/tmp/sahasrad.sock".to_owned(),
        }
    }

    fn sample_hand(
        id: &str,
        name: &str,
        enclave: &str,
        state: HandState,
        interaction_mode: InteractionMode,
        rss_mb: u64,
        url: &str,
    ) -> HandSummary {
        let now = Utc::now();
        HandSummary {
            hand_id: HandId::new(id),
            name: name.to_owned(),
            enclave: enclave.to_owned(),
            kind: HandKind::Browser,
            engine_mode: EngineMode::Full,
            engine: BrowserEngine::Chromium,
            interaction_mode,
            state,
            url: Some(url.to_owned()),
            title: Some("Page".to_owned()),
            rss_mb,
            pid: Some(12_345),
            snapshot_rev: 3,
            created_at: now,
            updated_at: now,
        }
    }

    fn buffer_to_string(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn ratatui_test_backend_renders_header_gauge_table_and_footer() {
        let backend = TestBackend::new(110, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        let hands = vec![
            sample_hand(
                "h1",
                "research",
                "default",
                HandState::Running,
                InteractionMode::Headless,
                158,
                "https://docs.rs",
            ),
            sample_hand(
                "h2",
                "auth-flow",
                "work",
                HandState::Paused,
                InteractionMode::Takeover,
                192,
                "https://app.example.com/2fa",
            ),
            sample_hand(
                "h3",
                "scan-a",
                "research",
                HandState::Hibernated,
                InteractionMode::Headless,
                0,
                "https://vendor.example.com",
            ),
        ];

        let state = TopState::new(sample_health(1536, 2048), hands, None);
        terminal.draw(|frame| render_frame(frame, &state)).unwrap();

        let screen = buffer_to_string(&terminal);
        assert!(screen.contains("SAHASRA TOP"));
        assert!(screen.contains("sahasrad v0.1.0"));
        assert!(screen.contains("Edition: Community"));
        assert!(screen.contains("RAM Budget: 1536 / 2048 MiB (75%)"));
        assert!(screen.contains("research"));
        assert!(screen.contains("auth-flow"));
        assert!(screen.contains("TAKEOVER"));
        assert!(screen.contains("158 MiB"));
        assert!(screen.contains("[q]"));
        assert!(screen.contains("[r]"));
        assert!(screen.contains("[t]"));
        assert!(screen.contains("[h]"));
        assert!(screen.contains("[x]"));
    }

    #[test]
    fn top_state_selection_and_filtering_behave_safely() {
        let hands = vec![
            sample_hand(
                "h1",
                "alpha",
                "default",
                HandState::Running,
                InteractionMode::Headless,
                120,
                "https://a.example.com",
            ),
            sample_hand(
                "h2",
                "beta",
                "staging",
                HandState::Paused,
                InteractionMode::Takeover,
                140,
                "https://b.example.com",
            ),
        ];
        let mut state = TopState::new(sample_health(260, 2048), hands, None);
        assert_eq!(state.selected_hand().unwrap().hand_id.as_str(), "h1");

        state.select_next();
        assert_eq!(state.selected_hand().unwrap().hand_id.as_str(), "h2");
        state.select_next();
        assert_eq!(state.selected_hand().unwrap().hand_id.as_str(), "h1");
        state.select_prev();
        assert_eq!(state.selected_hand().unwrap().hand_id.as_str(), "h2");

        state.filter = Some("staging".to_owned());
        state.clamp_selection();
        assert_eq!(state.filtered_hands().len(), 1);
        assert_eq!(state.selected_hand().unwrap().hand_id.as_str(), "h2");

        state.filter = Some("nonexistent".to_owned());
        state.clamp_selection();
        assert!(state.selected_hand().is_none());

        // Ensure rendering an empty filtered table with hard RAM pressure does not panic
        let backend = TestBackend::new(100, 16);
        let mut terminal = Terminal::new(backend).unwrap();
        state.health = sample_health(1900, 2048);
        state.status_message = Some("No matching hands".to_owned());
        terminal.draw(|frame| render_frame(frame, &state)).unwrap();
        let screen = buffer_to_string(&terminal);
        assert!(screen.contains("Hands (0)"));
        assert!(screen.contains("No matching hands"));
    }
}
