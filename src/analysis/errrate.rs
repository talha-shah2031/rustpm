use super::{Check, Finding, ServiceContext, Severity};
use crate::logs::{LogEntry, LogLevel};
use crate::metrics::now_ms;

pub struct ErrorRateCheck;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ErrorRates {
    pub recent_errors_per_min: f64,
    pub baseline_errors_per_min: f64,
    pub recent_warnings_per_min: f64,
    pub baseline_warnings_per_min: f64,
    pub errors_15m: usize,
    pub warnings_15m: usize,
}

impl Check for ErrorRateCheck {
    fn name(&self) -> &'static str {
        "error-rate"
    }

    fn run(&self, ctx: &ServiceContext) -> Vec<Finding> {
        let rates = compute_rates(&ctx.logs, (now_ms() * 1000) as i64);
        if rates.recent_errors_per_min > 5.0 {
            vec![Finding::new(
                Severity::Critical,
                format!(
                    "{:.1} ERROR lines/min in the last 5 minutes ({} errors in 15m, {} warnings)",
                    rates.recent_errors_per_min, rates.errors_15m, rates.warnings_15m
                ),
                format!(
                    "inspect with `rustpm logs {} --err --since 15m`",
                    ctx.config.name
                ),
            )]
        } else if (rates.errors_15m >= 3
            && rates.recent_errors_per_min > rates.baseline_errors_per_min * 2.0 + 0.2)
            || (rates.warnings_15m >= 5
                && rates.recent_warnings_per_min > rates.baseline_warnings_per_min * 2.0 + 0.5)
        {
            vec![Finding::new(
                Severity::Warn,
                format!(
                    "log rate spike: ERROR {:.1}/min (baseline {:.1}), WARN {:.1}/min (baseline {:.1})",
                    rates.recent_errors_per_min, rates.baseline_errors_per_min,
                    rates.recent_warnings_per_min, rates.baseline_warnings_per_min
                ),
                format!(
                    "compare recent releases and inspect `rustpm logs {} --grep 'ERROR|WARN' --since 15m`",
                    ctx.config.name
                ),
            )]
        } else {
            Vec::new()
        }
    }
}

pub fn compute_rates(entries: &[LogEntry], now_us: i64) -> ErrorRates {
    let window_start = now_us - 15 * 60 * 1_000_000;
    let recent_start = now_us - 5 * 60 * 1_000_000;
    let mut rates = ErrorRates::default();
    let mut recent_errors = 0usize;
    let mut recent_warnings = 0usize;
    for entry in entries {
        if entry.timestamp_us < window_start {
            continue;
        }
        if entry.level == LogLevel::Error {
            rates.errors_15m += 1;
            if entry.timestamp_us >= recent_start {
                recent_errors += 1;
            }
        } else if entry.level == LogLevel::Warn {
            rates.warnings_15m += 1;
            if entry.timestamp_us >= recent_start {
                recent_warnings += 1;
            }
        }
    }
    rates.recent_errors_per_min = recent_errors as f64 / 5.0;
    rates.baseline_errors_per_min = (rates.errors_15m - recent_errors) as f64 / 10.0;
    rates.recent_warnings_per_min = recent_warnings as f64 / 5.0;
    rates.baseline_warnings_per_min = (rates.warnings_15m - recent_warnings) as f64 / 10.0;
    rates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(level: LogLevel, age_minutes: i64) -> LogEntry {
        LogEntry {
            timestamp_us: (1_000_000_000 - age_minutes * 60) * 1_000_000,
            priority: 6,
            level,
            message: "test".to_string(),
            unit: Some("rustpm-app.service".to_string()),
            pid: None,
        }
    }

    #[test]
    fn computes_recent_and_baseline_rates() {
        let now_us = 1_000_000_000 * 1_000_000;
        let entries = vec![
            entry(LogLevel::Error, 1),
            entry(LogLevel::Error, 2),
            entry(LogLevel::Error, 12),
            entry(LogLevel::Warn, 3),
            entry(LogLevel::Info, 1),
            entry(LogLevel::Error, 20),
        ];
        let rates = compute_rates(&entries, now_us);
        assert_eq!(rates.errors_15m, 3);
        assert_eq!(rates.warnings_15m, 1);
        assert!((rates.recent_errors_per_min - 0.4).abs() < 0.001);
        assert!((rates.baseline_errors_per_min - 0.1).abs() < 0.001);
    }
}
