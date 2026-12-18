use super::Check;
use super::{Finding, ServiceContext, Severity};
use crate::metrics::now_ms;

pub struct CrashLoopCheck;

impl Check for CrashLoopCheck {
    fn name(&self) -> &'static str {
        "crash-loop"
    }

    fn run(&self, ctx: &ServiceContext) -> Vec<Finding> {
        let cutoff_us = (now_ms().saturating_sub(10 * 60 * 1000) as i64) * 1000;
        let exits = ctx
            .logs
            .iter()
            .filter(|entry| entry.timestamp_us >= cutoff_us)
            .filter(|entry| entry.pid == Some(1) && entry.message.contains("Scheduled restart job"))
            .count();

        if exits > 5 {
            vec![Finding::new(
                Severity::Critical,
                format!(
                    "{exits} exit/restart events in the last 10 minutes (systemd auto-restart is thrashing)"
                ),
                format!(
                    "inspect the last failure with `rustpm logs {} --err --since 30m`; fix the crash or temporarily stop it with `rustpm stop {}`",
                    ctx.config.name, ctx.config.name
                ),
            )]
        } else if ctx.status.n_restarts >= 5 && ctx.status.uptime_secs() < 600 {
            vec![Finding::new(
                Severity::Warn,
                format!(
                    "service has {} restarts and has only been up for {}s",
                    ctx.status.n_restarts,
                    ctx.status.uptime_secs()
                ),
                format!(
                    "check `rustpm logs {} --err --since 30m` for the startup failure",
                    ctx.config.name
                ),
            )]
        } else {
            Vec::new()
        }
    }
}
