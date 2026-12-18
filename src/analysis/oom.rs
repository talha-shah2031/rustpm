use super::{Check, Finding, ServiceContext, Severity};

pub struct OomCheck;

impl Check for OomCheck {
    fn name(&self) -> &'static str {
        "oom-kills"
    }

    fn run(&self, ctx: &ServiceContext) -> Vec<Finding> {
        let oom_kills = ctx
            .cgroup
            .as_ref()
            .map(|sample| sample.oom_kills)
            .unwrap_or(0);
        let journal_oom = ctx.logs.iter().any(|entry| {
            let message = entry.message.to_ascii_lowercase();
            message.contains("oom-kill") || message.contains("out of memory")
        });
        if oom_kills > 0 || journal_oom {
            vec![Finding::new(
                Severity::Critical,
                format!(
                    "OOM kill detected (cgroup oom_kill count: {oom_kills})"
                ),
                "raise MemoryMax/instance size, fix leaks, and inspect `rustpm logs --err` for allocation spikes",
            )]
        } else {
            Vec::new()
        }
    }
}
