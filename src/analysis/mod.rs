pub mod configcheck;
pub mod crashloop;
pub mod disk;
pub mod errrate;
pub mod fds;
pub mod healthcheck;
pub mod memtrend;
pub mod oom;

use serde::Serialize;
use std::path::PathBuf;

use crate::config::ServiceConfig;
use crate::health::HealthResult;
use crate::logs::LogEntry;
use crate::metrics::cgroup::CgroupSample;
use crate::metrics::store::{HealthSample, Sample};
use crate::systemd::UnitStatus;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warn,
    Critical,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Critical => "critical",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub message: String,
    pub fix: String,
}

impl Finding {
    pub fn new(severity: Severity, message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            severity,
            message: message.into(),
            fix: fix.into(),
        }
    }
}

pub struct ServiceContext {
    pub config: ServiceConfig,
    pub status: UnitStatus,
    pub cgroup: Option<CgroupSample>,
    pub samples: Vec<Sample>,
    pub health_samples: Vec<HealthSample>,
    pub health: Option<HealthResult>,
    pub logs: Vec<LogEntry>,
    pub fd_count: Option<usize>,
    pub limit_no_file: Option<u64>,
    pub unit_path: PathBuf,
    pub unit_contents: Option<String>,
    pub disk_used_percent: Option<f64>,
}

pub trait Check {
    fn name(&self) -> &'static str;
    fn run(&self, ctx: &ServiceContext) -> Vec<Finding>;
}

pub struct Runner {
    checks: Vec<Box<dyn Check>>,
}

impl Default for Runner {
    fn default() -> Self {
        Self {
            checks: vec![
                Box::new(crashloop::CrashLoopCheck),
                Box::new(memtrend::MemoryTrendCheck),
                Box::new(errrate::ErrorRateCheck),
                Box::new(healthcheck::HealthCheck),
                Box::new(oom::OomCheck),
                Box::new(fds::FileDescriptorCheck),
                Box::new(disk::DiskSpaceCheck),
                Box::new(configcheck::ConfigSanityCheck),
            ],
        }
    }
}

impl Runner {
    pub fn run(&self, ctx: &ServiceContext) -> Vec<(String, Vec<Finding>)> {
        self.checks
            .iter()
            .map(|check| (check.name().to_string(), check.run(ctx)))
            .collect()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ServiceReport {
    pub service: String,
    pub findings: Vec<Finding>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_orders_from_info_to_critical() {
        assert!(Severity::Info < Severity::Warn);
        assert!(Severity::Warn < Severity::Critical);
    }
}
