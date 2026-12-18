use regex::Regex;
use serde::Serialize;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }

    pub fn from_priority(priority: u8) -> Self {
        match priority {
            0..=3 => Self::Error,
            4 => Self::Warn,
            5..=6 => Self::Info,
            7 => Self::Debug,
            _ => Self::Info,
        }
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let stripped = strip_ansi(text);
        let structured: serde_json::Value = serde_json::from_str(&stripped).unwrap_or_default();
        let level = structured
            .get("level")
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                level_regex()
                    .captures(&stripped)?
                    .get(1)
                    .map(|found| found.as_str())
            })?;
        match level {
            "TRACE" => Some(Self::Trace),
            "DEBUG" => Some(Self::Debug),
            "INFO" => Some(Self::Info),
            "WARN" => Some(Self::Warn),
            "ERROR" => Some(Self::Error),
            _ => None,
        }
    }

    pub fn is_error(self) -> bool {
        self == Self::Error
    }
}

fn level_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*\[?(?:\d{4}-\d{2}-\d{2}T\S+\s+)?(TRACE|DEBUG|INFO|WARN|ERROR)\b")
            .expect("valid regex")
    })
}

fn ansi_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\x1b\[[0-9;]*m").expect("valid regex"))
}

pub fn strip_ansi(text: &str) -> String {
    ansi_regex()
        .replace_all(text, "")
        .chars()
        .filter(|ch| !ch.is_control() || *ch == '\t')
        .collect()
}

#[derive(Clone, Debug, Serialize)]
pub struct LogEntry {
    pub timestamp_us: i64,
    pub priority: u8,
    pub level: LogLevel,
    pub message: String,
    pub unit: Option<String>,
    pub pid: Option<u32>,
}

impl LogEntry {
    pub fn source_service(&self) -> Option<&str> {
        let unit = self.unit.as_deref()?;
        let stripped = unit.strip_prefix("rustpm-").unwrap_or(unit);
        Some(stripped.strip_suffix(".service").unwrap_or(stripped))
    }
}

pub fn parse_journal_line(line: &str) -> Option<LogEntry> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let message = journal_message(&value)?;
    let timestamp_us = value
        .get("__REALTIME_TIMESTAMP")
        .and_then(|v| v.as_str())
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let priority = value
        .get("PRIORITY")
        .and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse().ok())
                .or_else(|| v.as_u64().map(|n| n as u8))
        })
        .unwrap_or(6);
    let unit = value
        .get("UNIT")
        .or_else(|| value.get("OBJECT_SYSTEMD_UNIT"))
        .or_else(|| value.get("_SYSTEMD_UNIT"))
        .or_else(|| value.get("SYSLOG_IDENTIFIER"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let pid = value
        .get("_PID")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse().ok());
    let level = LogLevel::from_text(&message).unwrap_or_else(|| LogLevel::from_priority(priority));

    Some(LogEntry {
        timestamp_us,
        priority,
        level,
        message,
        unit,
        pid,
    })
}

fn journal_message(value: &serde_json::Value) -> Option<String> {
    let message = value.get("MESSAGE")?;
    if let Some(text) = message.as_str() {
        return Some(text.to_string());
    }
    if let Some(bytes) = message.as_array() {
        let bytes: Vec<u8> = bytes
            .iter()
            .filter_map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok()))
            .collect();
        return Some(String::from_utf8_lossy(&bytes).into_owned());
    }
    Some(message.to_string())
}

/// Convert a journald realtime timestamp into a readable UTC timestamp.
pub fn format_timestamp_us(timestamp_us: i64) -> String {
    if timestamp_us <= 0 {
        return "-".to_string();
    }
    let seconds = timestamp_us.div_euclid(1_000_000);
    let micros = timestamp_us.rem_euclid(1_000_000);
    let days = seconds.div_euclid(86_400);
    let second_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = second_of_day / 3600;
    let minute = (second_of_day % 3600) / 60;
    let second = second_of_day % 60;
    format!(
        "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{:03}",
        micros / 1000
    )
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    (
        year + if month <= 2 { 1 } else { 0 },
        month as u32,
        day as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_tracing_level() {
        assert_eq!(
            LogLevel::from_text("2026-01-01T12:00:00.123Z  INFO myapp: listening"),
            Some(LogLevel::Info)
        );
        assert_eq!(
            LogLevel::from_text("\x1b[31mERROR\x1b[0m database unavailable"),
            Some(LogLevel::Error)
        );
        assert_eq!(
            LogLevel::from_text("[2026-01-01T00:00:00Z WARN  hyper] slow"),
            Some(LogLevel::Warn)
        );
    }

    #[test]
    fn falls_back_to_syslog_priority() {
        assert_eq!(LogLevel::from_text("plain message"), None);
        assert_eq!(LogLevel::from_priority(2), LogLevel::Error);
        assert_eq!(LogLevel::from_priority(4), LogLevel::Warn);
        assert_eq!(LogLevel::from_priority(6), LogLevel::Info);
        assert_eq!(LogLevel::from_priority(7), LogLevel::Debug);
    }

    #[test]
    fn parses_journal_json() {
        let line = r#"{"__REALTIME_TIMESTAMP":"1767225600123456","PRIORITY":"3","MESSAGE":"ERROR db down","_SYSTEMD_UNIT":"rustpm-myapp.service","_PID":"123"}"#;
        let entry = parse_journal_line(line).unwrap();
        assert_eq!(entry.level, LogLevel::Error);
        assert_eq!(entry.pid, Some(123));
        assert_eq!(entry.source_service(), Some("myapp"));
        assert_eq!(entry.timestamp_us, 1_767_225_600_123_456);
    }

    #[test]
    fn parses_byte_array_messages() {
        let line = r#"{"MESSAGE":[104,105],"PRIORITY":"6"}"#;
        let entry = parse_journal_line(line).unwrap();
        assert_eq!(entry.message, "hi");
        assert_eq!(entry.level, LogLevel::Info);
    }

    #[test]
    fn formats_timestamp_in_utc() {
        assert_eq!(format_timestamp_us(0), "-");
        assert_eq!(
            format_timestamp_us(1_767_225_600_123_456),
            "2026-01-01 00:00:00.123"
        );
    }
}
