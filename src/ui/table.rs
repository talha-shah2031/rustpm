use comfy_table::{
    modifiers::UTF8_ROUND_CORNERS, presets::UTF8_FULL, Attribute, Cell, CellAlignment, Color,
    ContentArrangement, Table,
};
use owo_colors::OwoColorize;
use serde::Serialize;
use std::io::IsTerminal;
use std::path::PathBuf;

use crate::metrics::{format_bytes, format_uptime};
use crate::systemd::{ServiceState, UnitStatus};

#[derive(Clone, Debug)]
pub struct ServiceRow {
    pub name: String,
    pub status: UnitStatus,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: u64,
    /// Lifetime restart total maintained by rustpm.
    pub restarts: u64,
    pub health: Option<&'static str>,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub bin: PathBuf,
}

impl ServiceRow {
    pub fn uptime_secs(&self) -> u64 {
        self.status.uptime_secs()
    }

    pub fn state(&self) -> ServiceState {
        self.status.state()
    }
}

#[derive(Serialize)]
struct JsonRow<'a> {
    id: usize,
    name: &'a str,
    status: &'a str,
    uptime_secs: u64,
    restarts: u64,
    cpu_percent: Option<f64>,
    memory_bytes: u64,
    pid: Option<u32>,
    port: Option<u16>,
    bin: String,
    health: Option<&'static str>,
    #[serde(flatten)]
    wide: Option<WideJsonRow<'a>>,
}

#[derive(Serialize)]
struct WideJsonRow<'a> {
    boot: Option<&'a str>,
    user: &'a str,
}

/// Width of a line as a terminal would render it, ignoring ANSI escape sequences.
///
/// `comfy-table` only knows how to ignore escapes when its `custom_styling` feature is
/// enabled, so styling has to be applied through [`Cell::fg`] rather than by embedding
/// codes in the cell text. This helper is what lets us verify that assumption.
fn visible_width(line: &str) -> usize {
    let mut width = 0;
    let mut chars = line.chars().peekable();
    while let Some(current) = chars.next() {
        if current != '\u{1b}' {
            width += 1;
            continue;
        }
        match chars.peek() {
            // CSI sequence: ESC [ ... final byte
            Some('[') => {
                chars.next();
                for next in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&next) {
                        break;
                    }
                }
            }
            // OSC sequence: ESC ] ... BEL | ESC \
            Some(']') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '\u{7}' {
                        break;
                    }
                    if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    width
}

/// Width of the terminal when stdout is interactive, if it can be determined.
fn terminal_width() -> Option<u16> {
    if !std::io::stdout().is_terminal() {
        return None;
    }
    crossterm::terminal::size()
        .ok()
        .map(|(width, _)| width)
        .filter(|width| *width > 0)
}

fn header_cell(label: &str, color: bool, alignment: CellAlignment) -> Cell {
    let cell = Cell::new(label).set_alignment(alignment);
    if color {
        cell.fg(Color::Cyan).add_attribute(Attribute::Bold)
    } else {
        cell
    }
}

fn right_cell(value: String, color: bool, foreground: Option<Color>, bold: bool) -> Cell {
    let mut cell = Cell::new(value).set_alignment(CellAlignment::Right);
    if color {
        if let Some(foreground) = foreground {
            cell = cell.fg(foreground);
        }
        if bold {
            cell = cell.add_attribute(Attribute::Bold);
        }
    }
    cell
}

fn status_cell(state: ServiceState, color: bool) -> Cell {
    let cell = Cell::new(state.label());
    if !color {
        return cell;
    }
    match state {
        ServiceState::Online => cell.fg(Color::Green).add_attribute(Attribute::Bold),
        ServiceState::Restarting => cell.fg(Color::Yellow).add_attribute(Attribute::Bold),
        ServiceState::Errored => cell.fg(Color::Red).add_attribute(Attribute::Bold),
        ServiceState::Stopped | ServiceState::Stopping => cell.fg(Color::DarkGrey),
        ServiceState::Unknown => cell.fg(Color::Magenta),
    }
}

fn cpu_cell(cpu_percent: Option<f64>, color: bool) -> Cell {
    let value = cpu_percent
        .map(|cpu| format!("{cpu:.1}%"))
        .unwrap_or_else(|| "-".to_string());
    let mut cell = Cell::new(value).set_alignment(CellAlignment::Right);
    if color {
        cell = match cpu_percent {
            Some(cpu) if cpu >= 80.0 => cell.fg(Color::Red).add_attribute(Attribute::Bold),
            Some(cpu) if cpu >= 50.0 => cell.fg(Color::Yellow),
            Some(_) => cell.fg(Color::Green),
            None => cell.fg(Color::DarkGrey),
        };
    }
    cell
}

fn build_row(id: usize, row: &ServiceRow, color: bool, wide: bool) -> Vec<Cell> {
    let restarts = row.restarts;
    let mut cells = vec![
        right_cell(id.to_string(), color, Some(Color::DarkGrey), false),
        {
            let cell = Cell::new(&row.name);
            if color {
                cell.add_attribute(Attribute::Bold)
            } else {
                cell
            }
        },
        status_cell(row.state(), color),
        right_cell(
            format_uptime(row.uptime_secs()),
            color,
            Some(Color::DarkGrey),
            false,
        ),
        right_cell(
            restarts.to_string(),
            color,
            if restarts > 0 {
                Some(Color::Yellow)
            } else {
                Some(Color::DarkGrey)
            },
            restarts > 0,
        ),
        cpu_cell(row.cpu_percent, color),
        right_cell(format_bytes(row.memory_bytes), color, None, false),
        right_cell(
            row.status
                .main_pid
                .map(|pid| pid.to_string())
                .unwrap_or_else(|| "-".to_string()),
            color,
            Some(Color::DarkGrey),
            false,
        ),
    ];
    if wide {
        cells.extend([
            right_cell(
                row.port
                    .map(|port| port.to_string())
                    .unwrap_or_else(|| "-".to_string()),
                color,
                None,
                false,
            ),
            Cell::new(row.status.unit_file_state.as_deref().unwrap_or("-")),
            Cell::new(row.user.as_deref().unwrap_or("root")),
            Cell::new(row.health.unwrap_or("-")),
        ]);
    }
    cells
}

fn render_at_width(rows: &[ServiceRow], color: bool, wide: bool, width: Option<u16>) -> String {
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .apply_modifier(UTF8_ROUND_CORNERS)
        .set_content_arrangement(ContentArrangement::Dynamic);

    // Take over both width and styling instead of letting comfy-table probe the terminal.
    // Auto-detection would stretch Dynamic columns across every spare cell on wide
    // terminals, and would drop colours entirely whenever stdout is redirected. The
    // `color` argument is already the caller's tty decision, so make it authoritative.
    table.force_no_tty();
    if color {
        table.enforce_styling();
    }
    if let Some(width) = width {
        table.set_width(width);
    }

    let mut headers = vec![
        header_cell("id", color, CellAlignment::Right),
        header_cell("name", color, CellAlignment::Left),
        header_cell("status", color, CellAlignment::Left),
        header_cell("uptime", color, CellAlignment::Right),
        header_cell("restarts", color, CellAlignment::Right),
        header_cell("cpu", color, CellAlignment::Right),
        header_cell("mem", color, CellAlignment::Right),
        header_cell("pid", color, CellAlignment::Right),
    ];
    if wide {
        headers.extend([
            header_cell("port", color, CellAlignment::Right),
            header_cell("boot", color, CellAlignment::Left),
            header_cell("user", color, CellAlignment::Left),
            header_cell("health", color, CellAlignment::Left),
        ]);
    }
    table.set_header(headers);

    for (id, row) in rows.iter().enumerate() {
        table.add_row(build_row(id, row, color, wide));
    }

    table.to_string()
}

pub fn render_table(rows: &[ServiceRow], color: bool, wide: bool) -> String {
    let natural = render_at_width(rows, color, wide, None);
    let natural_width = natural.lines().map(visible_width).max().unwrap_or(0);
    // Only re-render when the table would actually overflow; comfy-table then wraps the
    // widest cells rather than letting the terminal hard-wrap the borders.
    match terminal_width() {
        Some(terminal) if natural_width > usize::from(terminal) => {
            render_at_width(rows, color, wide, Some(terminal))
        }
        _ => natural,
    }
}

pub fn json_rows(rows: &[ServiceRow], wide: bool) -> serde_json::Value {
    let values: Vec<JsonRow<'_>> = rows
        .iter()
        .enumerate()
        .map(|(id, row)| JsonRow {
            id,
            name: &row.name,
            status: row.state().label(),
            uptime_secs: row.uptime_secs(),
            restarts: row.restarts,
            cpu_percent: row.cpu_percent.map(|cpu| (cpu * 10.0).round() / 10.0),
            memory_bytes: row.memory_bytes,
            pid: row.status.main_pid,
            port: row.port,
            bin: row.bin.to_string_lossy().into_owned(),
            health: row.health,
            wide: wide.then(|| WideJsonRow {
                boot: row.status.unit_file_state.as_deref(),
                user: row.user.as_deref().unwrap_or("root"),
            }),
        })
        .collect();
    serde_json::to_value(values).unwrap_or(serde_json::Value::Array(Vec::new()))
}

pub fn status_text(state: ServiceState, color: bool) -> String {
    if !color {
        return state.label().to_string();
    }
    match state {
        ServiceState::Online => state.label().green().to_string(),
        ServiceState::Restarting => state.label().yellow().to_string(),
        ServiceState::Errored => state.label().red().bold().to_string(),
        ServiceState::Stopped | ServiceState::Stopping => state.label().bright_black().to_string(),
        ServiceState::Unknown => state.label().magenta().to_string(),
    }
}

pub fn color_enabled(no_color: bool) -> bool {
    !no_color && std::env::var_os("NO_COLOR").is_none() && std::io::stdout().is_terminal()
}

pub fn print_rows(rows: &[ServiceRow], color: bool, wide: bool) {
    if rows.is_empty() {
        println!("No managed services. Create one with `sudo rustpm init --name myapp --bin /opt/myapp/myapp`.");
        return;
    }
    println!("{}", render_table(rows, color, wide));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::systemd::UnitStatus;

    fn row() -> ServiceRow {
        ServiceRow {
            name: "myapp".to_string(),
            status: UnitStatus {
                name: "myapp".to_string(),
                unit: "rustpm-myapp.service".to_string(),
                load_state: "loaded".to_string(),
                active_state: "active".to_string(),
                sub_state: "running".to_string(),
                main_pid: Some(42),
                n_restarts: 3,
                ..UnitStatus::default()
            },
            cpu_percent: Some(1.2),
            memory_bytes: 48 * 1024 * 1024,
            restarts: 3,
            health: None,
            port: Some(3000),
            user: None,
            bin: PathBuf::from("/opt/myapp/myapp"),
        }
    }

    fn fleet() -> Vec<ServiceRow> {
        vec![
            row(),
            ServiceRow {
                name: "tokenized-frontend".to_string(),
                cpu_percent: Some(0.0),
                memory_bytes: 52 * 1024 * 1024,
                ..row()
            },
            ServiceRow {
                name: "tokenized-python2".to_string(),
                status: UnitStatus {
                    n_restarts: 7,
                    ..row().status
                },
                restarts: 7,
                cpu_percent: Some(91.5),
                memory_bytes: 43 * 1024 * 1024,
                ..row()
            },
            ServiceRow {
                name: "tokenized-rust".to_string(),
                status: UnitStatus {
                    active_state: "inactive".to_string(),
                    sub_state: "dead".to_string(),
                    main_pid: None,
                    ..row().status
                },
                cpu_percent: None,
                memory_bytes: 0,
                ..row()
            },
        ]
    }

    #[test]
    fn table_has_pm2_columns() {
        let rendered = render_table(&[row()], false, false);
        for column in [
            "id", "name", "status", "uptime", "restarts", "cpu", "mem", "pid",
        ] {
            assert!(rendered.contains(column));
        }
        assert!(rendered.contains("myapp"));
        assert!(rendered.contains("online"));
        assert!(
            rendered.contains("19231") || rendered.contains("18231") || rendered.contains("42")
        );
    }

    /// Regression test: embedding raw ANSI in cell text inflates comfy-table's width
    /// measurement, so every column after the status one drifts out of alignment.
    #[test]
    fn colored_table_stays_aligned() {
        for color in [false, true] {
            for width in [None, Some(40), Some(60), Some(200)] {
                let rendered = match width {
                    Some(width) => render_at_width(&fleet(), color, false, Some(width)),
                    None => render_table(&fleet(), color, false),
                };
                let widths: Vec<usize> = rendered.lines().map(visible_width).collect();
                assert!(
                    widths.windows(2).all(|pair| pair[0] == pair[1]),
                    "misaligned columns with color={color} width={width:?}: {widths:?}\n{rendered}"
                );
            }
        }
    }

    #[test]
    fn colored_table_emits_styling() {
        let rendered = render_table(&fleet(), true, false);
        assert!(
            rendered.contains('\u{1b}'),
            "expected ANSI styling: {rendered}"
        );
        let plain = render_table(&fleet(), false, false);
        assert!(!plain.contains('\u{1b}'), "expected plain output: {plain}");
    }

    #[test]
    fn visible_width_ignores_escapes() {
        assert_eq!(visible_width("online"), 6);
        assert_eq!(visible_width("\u{1b}[32monline\u{1b}[0m"), 6);
        assert_eq!(visible_width("\u{1b}[1;31mERROR\u{1b}[0m  boom"), 11);
    }

    #[test]
    fn json_uses_stable_shape() {
        let value = json_rows(&[row()], false);
        assert_eq!(value[0]["name"], "myapp");
        assert_eq!(value[0]["status"], "online");
        assert_eq!(value[0]["cpu_percent"], 1.2);
        assert_eq!(value[0]["memory_bytes"], 48 * 1024 * 1024);
        assert!(value[0].get("user").is_none());
    }

    #[test]
    fn wide_list_includes_extra_metadata() {
        let mut service = row();
        service.status.unit_file_state = Some("enabled".into());
        service.health = Some("healthy");
        let rows = [service];
        let rendered = render_table(&rows, false, true);
        for value in ["3000", "enabled", "root", "healthy"] {
            assert!(rendered.contains(value));
        }
        let json = json_rows(&rows, true);
        assert_eq!(json[0]["boot"], "enabled");
        assert_eq!(json[0]["user"], "root");
        assert_eq!(json[0]["health"], "healthy");
    }
}
