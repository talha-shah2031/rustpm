use super::{Check, Finding, ServiceContext, Severity};
use crate::metrics::store::percentile;

pub struct HealthCheck;

impl Check for HealthCheck {
    fn name(&self) -> &'static str {
        "health"
    }

    fn run(&self, ctx: &ServiceContext) -> Vec<Finding> {
        let mut findings = Vec::new();
        let latencies: Vec<u64> = ctx
            .health_samples
            .iter()
            .filter(|sample| sample.ok)
            .map(|sample| sample.latency_ms)
            .collect();

        if let Some(health) = &ctx.health {
            if !health.ok {
                let url = ctx
                    .config
                    .health_url()
                    .unwrap_or_else(|| "the configured health endpoint".to_string());
                findings.push(Finding::new(
                    Severity::Critical,
                    format!(
                        "health check {} is failing ({})",
                        ctx.config.health.path,
                        health.describe()
                    ),
                    format!(
                        "curl -v {} and inspect `rustpm logs {} --err --since 10m`",
                        url, ctx.config.name
                    ),
                ));
            }
        } else if ctx.status.main_pid.is_some() && ctx.config.health_check_enabled() {
            findings.push(Finding::new(
                Severity::Warn,
                "health endpoint has not been sampled yet",
                "run `rustpm doctor` again or start the agent with `sudo rustpm daemon --install`",
            ));
        }

        if ctx.health_samples.len() < 5
            && ctx.health.as_ref().map(|health| health.ok).unwrap_or(false)
        {
            findings.push(Finding::new(
                Severity::Info,
                "not enough persisted health samples for a p95 latency trend",
                "run `sudo rustpm daemon --install` so monit/doctor have 24h health history",
            ));
        }

        if let (Some(p50), Some(p95)) = (
            percentile(latencies.clone(), 50.0),
            percentile(latencies, 95.0),
        ) {
            if p95 > 3000 {
                findings.push(Finding::new(
                    Severity::Critical,
                    format!("health latency: p50 {p50} ms, p95 {p95} ms"),
                    "profile slow handlers, database calls, and connection pool saturation",
                ));
            } else if p95 > 1000 {
                findings.push(Finding::new(
                    Severity::Warn,
                    format!("health latency: p50 {p50} ms, p95 {p95} ms"),
                    "check whether the health endpoint does real dependency work; keep it shallow",
                ));
            } else {
                findings.push(Finding::new(
                    Severity::Info,
                    format!("health latency: p50 {p50} ms, p95 {p95} ms"),
                    "compare these values against your service latency target",
                ));
            }
        }

        let failures = ctx
            .health_samples
            .iter()
            .filter(|sample| !sample.ok)
            .count();
        if failures >= 3 {
            findings.push(Finding::new(
                Severity::Warn,
                format!("{failures} failed health samples in the recent window"),
                "correlate failures with errors and resource pressure; inspect `rustpm monit`",
            ));
        }
        findings
    }
}
