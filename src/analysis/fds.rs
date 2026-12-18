use super::{Check, Finding, ServiceContext, Severity};

pub struct FileDescriptorCheck;

impl Check for FileDescriptorCheck {
    fn name(&self) -> &'static str {
        "file-descriptors"
    }

    fn run(&self, ctx: &ServiceContext) -> Vec<Finding> {
        let (Some(open), Some(limit)) = (ctx.fd_count, ctx.limit_no_file) else {
            return Vec::new();
        };
        if limit == 0 {
            return Vec::new();
        }
        let ratio = open as f64 / limit as f64;
        if ratio > 0.95 {
            vec![Finding::new(
                Severity::Critical,
                format!(
                    "{open} of {limit} file descriptors are in use ({:.0}%)",
                    ratio * 100.0
                ),
                "find leaked sockets/files, then raise LimitNOFILE and restart the service",
            )]
        } else if ratio > 0.85 {
            vec![Finding::new(
                Severity::Warn,
                format!("{open} of {limit} file descriptors are in use ({:.0}%)", ratio * 100.0),
                "inspect connection pools and open files; raise LimitNOFILE before the next growth event",
            )]
        } else {
            Vec::new()
        }
    }
}
