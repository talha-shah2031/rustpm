use ratatui::{backend::TestBackend, style::Color, Terminal};
use rustpm::{
    config::ServiceConfig, health::HealthResult, logs::parse::parse_journal_line,
    metrics::MetricStore, systemd::UnitStatus, ui::tui::App,
};
use std::fmt::Write;

fn main() -> anyhow::Result<()> {
    let configs = ["myapp", "worker"]
        .into_iter()
        .enumerate()
        .map(|(index, name)| {
            toml::from_str::<ServiceConfig>(&format!(
                "name = \"{name}\"\nbin = \"/opt/{name}/{name}\"\nport = {}",
                3000 + index
            ))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut app = App::new(configs, MetricStore::new("target/monit-demo"));
    for (index, service) in app.services.iter_mut().enumerate() {
        service.status = UnitStatus {
            active_state: if index == 0 { "active" } else { "activating" }.into(),
            sub_state: if index == 0 {
                "running"
            } else {
                "auto-restart"
            }
            .into(),
            main_pid: (index == 0).then_some(18231),
            n_restarts: [0, 4][index],
            ..UnitStatus::default()
        };
        service.cpu_percent = Some([1.2, 0.0][index]);
        service.memory_bytes = [48, 4][index] * 1024 * 1024;
        for point in 0..65 {
            service.cpu_history.push(20 + (point * 103 % 540));
            service
                .mem_history
                .push(12_000_000 + (point * 155_203 % 9_803_201) + point * 470_000);
        }
    }
    app.set_health(
        0,
        HealthResult {
            ok: true,
            status: Some(200),
            latency_ms: 4,
            error: None,
        },
    );
    app.set_logs(0, [
        ("6", "INFO myapp: listening on 0.0.0.0:3000"),
        ("6", "INFO myapp: GET /health 200 in 4 ms"),
        ("4", "WARN myapp::db: pool checkout took 276 ms"),
        ("6", "INFO myapp: GET /api/items 200 in 11 ms"),
    ].into_iter().enumerate().filter_map(|(index, (priority, message))| {
        parse_journal_line(&serde_json::json!({
            "MESSAGE": message, "PRIORITY": priority,
            "__REALTIME_TIMESTAMP": (1_767_225_600_123_456_u64 + index as u64 * 3_000_000).to_string()
        }).to_string())
    }).collect());
    let mut terminal = Terminal::new(TestBackend::new(108, 28))?;
    terminal.draw(|frame| app.draw(frame))?;
    let buffer = terminal.backend().buffer();
    let mut svg = String::from("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1000\" height=\"475\" role=\"img\" aria-label=\"rustpm monit\"><rect width=\"100%\" height=\"100%\" rx=\"12\" fill=\"#10151e\"/><g font-family=\"monospace\" font-size=\"14\" xml:space=\"preserve\">\n");
    for y in 0..buffer.area.height {
        let mut x = 0;
        while x < buffer.area.width {
            let cell = &buffer[(x, y)];
            let start = x;
            let mut text = String::new();
            while x < buffer.area.width
                && buffer[(x, y)].fg == cell.fg
                && buffer[(x, y)].bg == cell.bg
            {
                text.push_str(buffer[(x, y)].symbol());
                x += 1;
            }
            if cell.bg == Color::DarkGray {
                writeln!(
                    svg,
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"16\" fill=\"#293244\"/>",
                    14 + start * 9,
                    12 + y * 16,
                    (x - start) * 9
                )?;
            }
            let text = text
                .trim_end()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            if !text.is_empty() {
                let color = match cell.fg {
                    Color::Green => "#7bdd9b",
                    Color::Blue => "#83b4ff",
                    Color::Cyan => "#7bdce6",
                    Color::Yellow => "#f8cd70",
                    Color::Red => "#ff8f91",
                    Color::DarkGray => "#949eaf",
                    _ => "#e4ecf6",
                };
                writeln!(svg, "<text x=\"{}\" y=\"{}\" textLength=\"{}\" lengthAdjust=\"spacingAndGlyphs\" fill=\"{color}\">{text}</text>",
                    14 + start * 9, 25 + y * 16, (x - start - trailing_spaces(buffer, start, x, y)) * 9)?;
            }
        }
    }
    svg.push_str("</g></svg>\n");
    std::fs::write("docs/monit.svg", svg)?;
    Ok(())
}

fn trailing_spaces(buffer: &ratatui::buffer::Buffer, start: u16, end: u16, y: u16) -> u16 {
    (start..end)
        .rev()
        .take_while(|x| buffer[(*x, y)].symbol() == " ")
        .count() as u16
}
