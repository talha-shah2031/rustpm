use super::{Check, Finding, ServiceContext, Severity};

pub struct DiskSpaceCheck;

impl Check for DiskSpaceCheck {
    fn name(&self) -> &'static str {
        "disk-space"
    }

    fn run(&self, ctx: &ServiceContext) -> Vec<Finding> {
        let Some(used) = ctx.disk_used_percent else {
            return Vec::new();
        };
        if used > 95.0 {
            vec![Finding::new(
                Severity::Critical,
                format!("filesystem containing the service is {used:.1}% full"),
                "run `journalctl --vacuum-size=500M`, rotate app logs, and remove old release artifacts",
            )]
        } else if used > 85.0 {
            vec![Finding::new(
                Severity::Warn,
                format!("filesystem containing the service is {used:.1}% full"),
                "free space now (journal vacuum, log rotation) and add disk monitoring/alerts",
            )]
        } else {
            Vec::new()
        }
    }
}
