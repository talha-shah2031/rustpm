use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Sparkline, Wrap};
use ratatui::Frame;
use regex::Regex;
use std::time::{Duration, Instant};

use crate::analysis::Finding;
use crate::config::ServiceConfig;
use crate::health::HealthResult;
use crate::logs::{format_timestamp_us, LogEntry, LogLevel};
use crate::metrics::cgroup::CgroupSample;
use crate::metrics::store::HealthSample;
use crate::metrics::{format_bytes, format_uptime, now_ms, MetricStore, RingBuffer, Sample};
use crate::systemd::{ServiceState, UnitStatus};

pub struct ServiceUi {
    pub config: ServiceConfig,
    pub status: UnitStatus,
    pub restarts: u64,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: u64,
    pub cpu_history: RingBuffer<u64>,
    pub mem_history: RingBuffer<u64>,
    pub logs: Vec<LogEntry>,
    pub health: Option<HealthResult>,
    pub findings: Vec<Finding>,
    pub samples: RingBuffer<Sample>,
    pub health_samples: RingBuffer<HealthSample>,
    pub cgroup: Option<CgroupSample>,
}

impl ServiceUi {
    fn new(config: ServiceConfig) -> Self {
        let status = UnitStatus {
            name: config.name.clone(),
            unit: crate::systemd::unit_name(&config.name),
            load_state: "unknown".to_string(),
            active_state: "unknown".to_string(),
            sub_state: "unknown".to_string(),
            ..UnitStatus::default()
        };
        Self {
            config,
            status,
            restarts: 0,
            cpu_percent: None,
            memory_bytes: 0,
            cpu_history: RingBuffer::new(300),
            mem_history: RingBuffer::new(300),
            logs: Vec::new(),
            health: None,
            findings: Vec::new(),
            samples: RingBuffer::new(300),
            health_samples: RingBuffer::new(300),
            cgroup: None,
        }
    }

    fn state(&self) -> ServiceState {
        self.status.state()
    }

    fn apply(
        &mut self,
        status: UnitStatus,
        restarts: u64,
        sample: Option<&CgroupSample>,
        cpu_percent: Option<f64>,
    ) {
        self.status = status;
        self.restarts = restarts;
        self.cgroup = sample.cloned();
        self.memory_bytes = sample.map_or(0, |sample| sample.memory_bytes);
        self.cpu_percent = cpu_percent;
        if sample.is_some() {
            self.samples.push(Sample {
                ts_ms: now_ms(),
                cpu_percent: cpu_percent.unwrap_or_default(),
                memory_bytes: self.memory_bytes,
            });
        }
        self.cpu_history
            .push(cpu_percent.unwrap_or(0.0).min(200.0).mul_add(10.0, 0.0) as u64);
        self.mem_history.push(self.memory_bytes);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UiAction {
    None,
    Quit,
    Restart(usize),
    Toggle(usize),
}

pub struct App {
    pub services: Vec<ServiceUi>,
    pub selected: usize,
    pub fullscreen_logs: bool,
    pub show_help: bool,
    pub filter_mode: bool,
    pub filter_input: String,
    pub log_filter: Option<Regex>,
    pub status_message: Option<(String, Instant)>,
    pub tick: u64,
    pub store: MetricStore,
}

impl App {
    pub fn new(configs: Vec<ServiceConfig>, store: MetricStore) -> Self {
        Self {
            services: configs
                .into_iter()
                .map(|config| {
                    let mut service = ServiceUi::new(config);
                    for sample in store.load_samples(&service.config.name, Duration::from_secs(300))
                    {
                        service.cpu_history.push((sample.cpu_percent * 10.0) as u64);
                        service.mem_history.push(sample.memory_bytes);
                    }
                    service
                })
                .collect(),
            selected: 0,
            fullscreen_logs: false,
            show_help: false,
            filter_mode: false,
            filter_input: String::new(),
            log_filter: None,
            status_message: None,
            tick: 0,
            store,
        }
    }

    pub fn selected_service(&self) -> Option<&ServiceUi> {
        self.services.get(self.selected)
    }

    pub fn selected_name(&self) -> Option<&str> {
        self.selected_service()
            .map(|service| service.config.name.as_str())
    }

    pub fn message(&mut self, message: impl Into<String>) {
        self.status_message = Some((message.into(), Instant::now()));
    }

    pub fn apply_status(
        &mut self,
        index: usize,
        status: UnitStatus,
        restarts: u64,
        sample: Option<&CgroupSample>,
        cpu_percent: Option<f64>,
    ) {
        if let Some(service) = self.services.get_mut(index) {
            service.apply(status, restarts, sample, cpu_percent);
        }
    }

    pub fn set_logs(&mut self, index: usize, logs: Vec<LogEntry>) {
        if let Some(service) = self.services.get_mut(index) {
            service.logs = logs;
        }
    }

    pub fn set_health(&mut self, index: usize, health: HealthResult) {
        if let Some(service) = self.services.get_mut(index) {
            service.health_samples.push(HealthSample {
                ts_ms: now_ms(),
                latency_ms: health.latency_ms,
                ok: health.ok,
                status: health.status,
            });
            service.health = Some(health);
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> UiAction {
        if key.kind != KeyEventKind::Press {
            return UiAction::None;
        }

        if self.filter_mode {
            match key.code {
                KeyCode::Esc => {
                    self.filter_mode = false;
                }
                KeyCode::Enter => {
                    self.commit_filter();
                }
                KeyCode::Backspace => {
                    self.filter_input.pop();
                }
                KeyCode::Char(ch) => {
                    self.filter_input.push(ch);
                }
                _ => {}
            }
            return UiAction::None;
        }

        if self.show_help {
            match key.code {
                KeyCode::Char('q') => return UiAction::Quit,
                KeyCode::Esc | KeyCode::Char('?') => self.show_help = false,
                _ => {}
            }
            return UiAction::None;
        }

        match key.code {
            KeyCode::Char('q') => return UiAction::Quit,
            KeyCode::Up | KeyCode::Char('k') => self.select_previous(),
            KeyCode::Down | KeyCode::Char('j') => self.select_next(),
            KeyCode::Char('r') => {
                if let Some(name) = self.selected_name().map(str::to_string) {
                    self.message(format!("restarting {name}…"));
                    return UiAction::Restart(self.selected);
                }
            }
            KeyCode::Char('s') => {
                if let Some(name) = self.selected_name().map(str::to_string) {
                    self.message(format!("toggling {name}…"));
                    return UiAction::Toggle(self.selected);
                }
            }
            KeyCode::Char('l') => self.fullscreen_logs = !self.fullscreen_logs,
            KeyCode::Char('/') => {
                self.filter_mode = true;
                self.filter_input = self
                    .log_filter
                    .as_ref()
                    .map(|regex| regex.as_str().to_string())
                    .unwrap_or_default();
            }
            KeyCode::Esc => {
                self.log_filter = None;
                self.filter_input.clear();
                self.message("log filter cleared");
            }
            KeyCode::Char('?') => self.show_help = true,
            _ => {}
        }
        UiAction::None
    }

    fn commit_filter(&mut self) {
        self.filter_mode = false;
        let pattern = self.filter_input.trim();
        if pattern.is_empty() {
            self.log_filter = None;
            self.message("log filter cleared");
            return;
        }
        match Regex::new(pattern) {
            Ok(regex) => {
                self.log_filter = Some(regex);
                self.message(format!("log filter: {pattern}"));
            }
            Err(err) => {
                self.message(format!("invalid regex: {err}"));
            }
        }
    }

    pub fn select_previous(&mut self) {
        if self.services.is_empty() {
            return;
        }
        self.selected = if self.selected == 0 {
            self.services.len() - 1
        } else {
            self.selected - 1
        };
    }

    pub fn select_next(&mut self) {
        if self.services.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.services.len();
    }

    pub fn filtered_logs(&self) -> Vec<&LogEntry> {
        let Some(service) = self.selected_service() else {
            return Vec::new();
        };
        service
            .logs
            .iter()
            .filter(|entry| {
                self.log_filter
                    .as_ref()
                    .map(|regex| regex.is_match(&entry.message))
                    .unwrap_or(true)
            })
            .collect()
    }

    pub fn draw(&self, frame: &mut Frame<'_>) {
        let area = frame.area();
        if area.height < 20 || area.width < 60 {
            let paragraph = Paragraph::new("Terminal too small. Resize to at least 60x20.");
            frame.render_widget(paragraph, area);
            return;
        }

        if self.fullscreen_logs {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(1)])
                .split(area);
            self.draw_logs(frame, layout[0], true);
            self.draw_status_bar(frame, layout[1]);
            if self.show_help {
                self.draw_help(frame);
            }
            return;
        }

        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(10),
                Constraint::Length(8),
                Constraint::Length(1),
            ])
            .split(area);

        let main = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(34), Constraint::Percentage(66)])
            .split(layout[0]);

        self.draw_services(frame, main[0]);

        let right = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(34), Constraint::Min(9)])
            .split(main[1]);
        self.draw_charts(frame, right[0]);
        self.draw_details(frame, right[1]);
        self.draw_logs(frame, layout[1], false);
        self.draw_status_bar(frame, layout[2]);
        if self.show_help {
            self.draw_help(frame);
        }
    }

    fn draw_services(&self, frame: &mut Frame<'_>, area: Rect) {
        if self.services.is_empty() {
            let paragraph = Paragraph::new(
                "No managed services.\n\nRun `sudo rustpm init --name myapp --bin /opt/myapp/myapp`.",
            )
            .block(Block::default().title(" Services ").borders(Borders::ALL));
            frame.render_widget(paragraph, area);
            return;
        }

        let items: Vec<ListItem<'_>> = self
            .services
            .iter()
            .enumerate()
            .skip(
                self.selected
                    .saturating_add(1)
                    .saturating_sub(area.height.saturating_sub(2) as usize),
            )
            .map(|(index, service)| {
                let state = service.state();
                let dot = Span::styled("● ", Style::default().fg(state_color(state)));
                let name_style = if index == self.selected {
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                let cpu = service
                    .cpu_percent
                    .map(|cpu| format!("{cpu:>5.1}%"))
                    .unwrap_or_else(|| "    -".to_string());
                let line = Line::from(vec![
                    dot,
                    Span::styled(
                        format!("{:<14}", truncate(&service.config.name, 14)),
                        name_style,
                    ),
                    Span::styled(cpu, Style::default().fg(Color::Cyan)),
                    Span::styled(
                        format!(" {:>7}", format_bytes(service.memory_bytes)),
                        Style::default().fg(Color::Blue),
                    ),
                ]);
                if index == self.selected {
                    ListItem::new(line).style(Style::default().bg(Color::DarkGray))
                } else {
                    ListItem::new(line)
                }
            })
            .collect();

        let list = List::new(items).block(
            Block::default()
                .title(format!(" Services ({}) ", self.services.len()))
                .borders(Borders::ALL),
        );
        frame.render_widget(list, area);
    }

    fn draw_charts(&self, frame: &mut Frame<'_>, area: Rect) {
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(area);

        let (cpu_data, mem_data) = if let Some(service) = self.selected_service() {
            (
                chart_data(&service.cpu_history, columns[0].width.saturating_sub(2)),
                chart_data(&service.mem_history, columns[1].width.saturating_sub(2)),
            )
        } else {
            (Vec::new(), Vec::new())
        };

        let cpu = Sparkline::default()
            .block(Block::default().title(" CPU % (5m) ").borders(Borders::ALL))
            .data(&cpu_data)
            .max(cpu_data.iter().copied().max().unwrap_or_default().max(1000))
            .style(Style::default().fg(Color::Green));
        frame.render_widget(cpu, columns[0]);

        let mem_max = mem_data.iter().copied().max().unwrap_or(1).max(1);
        let mem = Sparkline::default()
            .block(
                Block::default()
                    .title(format!(" Memory (5m) max {} ", format_bytes(mem_max)))
                    .borders(Borders::ALL),
            )
            .data(&mem_data)
            .max(mem_max)
            .style(Style::default().fg(Color::Blue));
        frame.render_widget(mem, columns[1]);
    }

    fn draw_details(&self, frame: &mut Frame<'_>, area: Rect) {
        let Some(service) = self.selected_service() else {
            frame.render_widget(
                Paragraph::new("Select a service to see details.")
                    .block(Block::default().title(" Details ").borders(Borders::ALL)),
                area,
            );
            return;
        };
        let status = &service.status;
        let exit = status
            .exec_main_status
            .filter(|_| status.state() != ServiceState::Online)
            .map(|code| {
                let kind = if matches!(status.exec_main_code, Some(2 | 3)) {
                    "signal"
                } else {
                    "exit"
                };
                format!(
                    "{kind} {code}{}",
                    status
                        .result
                        .as_ref()
                        .map(|r| format!(" ({r})"))
                        .unwrap_or_default()
                )
            })
            .unwrap_or_else(|| "-".to_string());
        let health = service
            .health
            .as_ref()
            .map(|health| {
                if health.ok {
                    format!("ok, {} ms", health.latency_ms)
                } else {
                    health.describe()
                }
            })
            .unwrap_or_else(|| "not sampled".to_string());

        let severity = service
            .findings
            .iter()
            .max_by_key(|finding| finding.severity);
        let lines = vec![
            detail_line(
                "pid",
                format!(
                    "{} · {} · {} uptime",
                    status
                        .main_pid
                        .map(|pid| pid.to_string())
                        .unwrap_or_else(|| "-".into()),
                    status.state().label(),
                    format_uptime(status.uptime_secs())
                ),
            ),
            detail_line(
                "restarts",
                format!(
                    "{} · {}",
                    service.restarts,
                    service
                        .config
                        .port
                        .map(|port| format!("port {port}"))
                        .unwrap_or_else(|| "no port".to_string())
                ),
            ),
            detail_line("binary", service.config.bin.display().to_string()),
            detail_line("last exit", &exit),
            detail_line("health", &health),
            detail_line(
                "analysis",
                severity
                    .map(|finding| format!("{}: {}", finding.severity.label(), finding.message))
                    .unwrap_or_else(|| "no findings".into()),
            ),
        ];
        let paragraph = Paragraph::new(lines)
            .block(Block::default().title(" Details ").borders(Borders::ALL))
            .wrap(Wrap { trim: true });
        frame.render_widget(paragraph, area);
    }

    fn draw_logs(&self, frame: &mut Frame<'_>, area: Rect, fullscreen: bool) {
        let Some(service) = self.selected_service() else {
            frame.render_widget(
                Paragraph::new("No service selected.")
                    .block(Block::default().title(" Logs ").borders(Borders::ALL)),
                area,
            );
            return;
        };
        let filtered = self.filtered_logs();
        let available = area.height.saturating_sub(2) as usize;
        let start = filtered.len().saturating_sub(available);
        let lines: Vec<Line<'_>> = filtered[start..]
            .iter()
            .map(|entry| {
                let timestamp = format_timestamp_us(entry.timestamp_us);
                let shown_time = if fullscreen {
                    timestamp
                } else {
                    timestamp
                        .split_once(' ')
                        .map(|(_, time)| time.to_string())
                        .unwrap_or(timestamp)
                };
                Line::from(vec![
                    Span::styled(
                        format!("{shown_time} "),
                        Style::default().fg(Color::DarkGray),
                    ),
                    Span::styled(
                        format!("{:<5} ", entry.level.label()),
                        Style::default()
                            .fg(level_color(entry.level))
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(truncate_owned(
                        &crate::logs::parse::strip_ansi(&entry.message),
                        area.width.saturating_sub(25) as usize,
                    )),
                ])
            })
            .collect();

        let filter = self
            .log_filter
            .as_ref()
            .map(|regex| format!(" [filter: {}]", regex.as_str()))
            .unwrap_or_default();
        let title = format!(
            " Logs: {}{} ({} lines) ",
            service.config.name,
            filter,
            filtered.len()
        );
        let paragraph = Paragraph::new(if lines.is_empty() {
            vec![Line::from(Span::styled(
                "waiting for journal entries…",
                Style::default().fg(Color::DarkGray),
            ))]
        } else {
            lines
        })
        .block(Block::default().title(title).borders(Borders::ALL))
        .wrap(Wrap { trim: false });
        frame.render_widget(paragraph, area);
    }

    fn draw_status_bar(&self, frame: &mut Frame<'_>, area: Rect) {
        let message = self
            .status_message
            .as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(6))
            .map(|(message, _)| message.as_str());
        let (text, style) = if self.filter_mode {
            (
                format!(
                    "filter logs: {} (Enter apply, Esc cancel)",
                    self.filter_input
                ),
                Style::default().fg(Color::Yellow),
            )
        } else if let Some(message) = message {
            (message.to_string(), Style::default().fg(Color::Yellow))
        } else {
            (
                "↑/↓ select  r restart  s start/stop  l logs  / filter  ? help  q quit".to_string(),
                Style::default().fg(Color::DarkGray),
            )
        };
        frame.render_widget(Paragraph::new(text).style(style), area);
    }

    fn draw_help(&self, frame: &mut Frame<'_>) {
        let area = centered_rect(62, 70, frame.area());
        frame.render_widget(Clear, area);
        let lines = vec![
            Line::from(Span::styled(
                "rustpm monit",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from("↑ / k       select previous service"),
            Line::from("↓ / j       select next service"),
            Line::from("r           restart selected service"),
            Line::from("s           start/stop selected service"),
            Line::from("l           toggle fullscreen logs"),
            Line::from("/           filter logs with a regex"),
            Line::from("Esc         clear log filter"),
            Line::from("?           toggle this help"),
            Line::from("q           quit"),
            Line::from(""),
            Line::from("The dashboard refreshes every second. CPU/memory history is"),
            Line::from("kept in memory for the last 5 minutes. The agent persists"),
            Line::from("samples to /var/lib/rustpm/metrics for doctor and history."),
        ];
        let paragraph = Paragraph::new(lines)
            .block(Block::default().title(" Help ").borders(Borders::ALL))
            .wrap(Wrap { trim: true });
        frame.render_widget(paragraph, area);
    }
}

fn detail_line(key: &str, value: impl std::fmt::Display) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{key:>10}: "), Style::default().fg(Color::DarkGray)),
        Span::raw(value.to_string()),
    ])
}

fn chart_data(history: &RingBuffer<u64>, width: u16) -> Vec<u64> {
    let samples: Vec<_> = history.iter().copied().collect();
    let width = usize::from(width);
    if samples.len() <= width {
        return samples;
    }
    (0..width)
        .map(|column| {
            let start = column * samples.len() / width;
            let end = (column + 1) * samples.len() / width;
            samples[start..end]
                .iter()
                .copied()
                .max()
                .unwrap_or_default()
        })
        .collect()
}

fn state_color(state: ServiceState) -> Color {
    match state {
        ServiceState::Online => Color::Green,
        ServiceState::Restarting => Color::Yellow,
        ServiceState::Errored => Color::Red,
        ServiceState::Stopped | ServiceState::Stopping => Color::DarkGray,
        ServiceState::Unknown => Color::Magenta,
    }
}

fn level_color(level: LogLevel) -> Color {
    match level {
        LogLevel::Trace => Color::DarkGray,
        LogLevel::Debug => Color::Blue,
        LogLevel::Info => Color::Green,
        LogLevel::Warn => Color::Yellow,
        LogLevel::Error => Color::Red,
    }
}

fn truncate(value: &str, width: usize) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if out.chars().count() >= width {
            break;
        }
        out.push(ch);
    }
    out
}

fn truncate_owned(value: &str, width: usize) -> String {
    if value.chars().count() <= width {
        return value.to_string();
    }
    let mut out: String = value.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}
