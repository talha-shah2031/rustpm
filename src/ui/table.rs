use comfy_table::{presets::UTF8_FULL, Cell, ContentArrangement, Table};
use owo_colors::OwoColorize;
use serde::Serialize;
use std::path::PathBuf;

use crate::health::HealthResult;
use crate::metrics::{format_bytes, format_uptime};
use crate::systemd::{ServiceState, UnitStatus};

#[derive(Clone, Debug)]
pub struct ServiceRow {
    pub name: String,
    pub status: UnitStatus,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: u64,
    pub health: Option<HealthResult>,
    pub port: u16,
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
    restarts: u32,
    cpu_percent: Option<f64>,
    memory_bytes: u64,
    pid: Option<u32>,
    port: u16,
    bin: String,
    health: Option<String>,
}

pub fn render_table(rows: &[ServiceRow], color: bool) -> String {
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(vec![
            "id", "name", "status", "uptime", "restarts", "cpu", "mem", "pid",
        ]);

    for (id, row) in rows.iter().enumerate() {
        table.add_row(vec![
            Cell::new(id.to_string()),
            Cell::new(&row.name),
            Cell::new(status_text(row.state(), color)),
            Cell::new(format_uptime(row.uptime_secs())),
            Cell::new(row.status.n_restarts.to_string()),
            Cell::new(
                row.cpu_percent
                    .map(|cpu| format!("{cpu:.1}%"))
                    .unwrap_or_else(|| "-".to_string()),
            ),
            Cell::new(format_bytes(row.memory_bytes)),
            Cell::new(
                row.status
                    .main_pid
                    .map(|pid| pid.to_string())
                    .unwrap_or_else(|| "-".to_string()),
            ),
        ]);
    }
    table.to_string()
}

pub fn json_rows(rows: &[ServiceRow]) -> serde_json::Value {
    let values: Vec<JsonRow<'_>> = rows
        .iter()
        .enumerate()
        .map(|(id, row)| JsonRow {
            id,
            name: &row.name,
            status: row.state().label(),
            uptime_secs: row.uptime_secs(),
            restarts: row.status.n_restarts,
            cpu_percent: row.cpu_percent.map(|cpu| (cpu * 10.0).round() / 10.0),
            memory_bytes: row.memory_bytes,
            pid: row.status.main_pid,
            port: row.port,
            bin: row.bin.to_string_lossy().into_owned(),
            health: row.health.as_ref().map(|health| health.describe()),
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
    use std::io::IsTerminal;
    !no_color && std::env::var_os("NO_COLOR").is_none() && std::io::stdout().is_terminal()
}

pub fn print_rows(rows: &[ServiceRow], color: bool) {
    if rows.is_empty() {
        println!("No managed services. Create one with `sudo rustpm init --name myapp --bin /opt/myapp/myapp`.");
        return;
    }
    println!("{}", render_table(rows, color));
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
            health: None,
            port: 3000,
            bin: PathBuf::from("/opt/myapp/myapp"),
        }
    }

    #[test]
    fn table_has_pm2_columns() {
        let rendered = render_table(&[row()], false);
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

    #[test]
    fn json_uses_stable_shape() {
        let value = json_rows(&[row()]);
        assert_eq!(value[0]["name"], "myapp");
        assert_eq!(value[0]["status"], "online");
        assert_eq!(value[0]["cpu_percent"], 1.2);
        assert_eq!(value[0]["memory_bytes"], 48 * 1024 * 1024);
    }
}
