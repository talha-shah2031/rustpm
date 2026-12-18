use super::{Check, Finding, ServiceContext, Severity};
use crate::metrics::now_ms;

const MIB: f64 = 1024.0 * 1024.0;

pub struct MemoryTrendCheck;

impl Check for MemoryTrendCheck {
    fn name(&self) -> &'static str {
        "memory-trend"
    }

    fn run(&self, ctx: &ServiceContext) -> Vec<Finding> {
        let mut findings = Vec::new();

        if let Some(max) = ctx.cgroup.as_ref().and_then(|sample| sample.memory_max) {
            if ctx
                .cgroup
                .as_ref()
                .map(|sample| sample.memory_bytes)
                .unwrap_or(0) as f64
                > max as f64 * 0.9
            {
                findings.push(Finding::new(
                    Severity::Critical,
                    format!(
                        "memory is above 90% of MemoryMax ({})",
                        crate::metrics::format_bytes(max)
                    ),
                    "raise MemoryMax or fix the allocation spike; systemd will OOM-kill at the limit",
                ));
            }
        }

        let cutoff = now_ms().saturating_sub(30 * 60 * 1000);
        let points: Vec<(f64, f64)> = ctx
            .samples
            .iter()
            .filter(|sample| sample.ts_ms >= cutoff)
            .map(|sample| (sample.ts_ms as f64 / 60_000.0, sample.memory_bytes as f64))
            .collect();
        if points.len() < 5 {
            return findings;
        }
        let (min, max) = points
            .iter()
            .map(|(minute, _)| *minute)
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), minute| {
                (low.min(minute), high.max(minute))
            });
        if max - min < 2.0 {
            return findings;
        }
        let slope = linear_slope(&points);
        let slope_mib_per_min = slope / MIB;
        if slope_mib_per_min > 5.0 {
            findings.push(Finding::new(
                Severity::Critical,
                format!("memory is growing at {slope_mib_per_min:.1} MiB/min over the last 30 minutes"),
                "capture a heap profile, inspect request queues/caches, and consider a temporary memory limit",
            ));
        } else if slope_mib_per_min > 1.0 {
            findings.push(Finding::new(
                Severity::Warn,
                format!("memory is growing at {slope_mib_per_min:.1} MiB/min over the last 30 minutes"),
                "watch the trend in `rustpm monit`; if it persists, profile allocations and restart during a maintenance window",
            ));
        }
        findings
    }
}

/// Least-squares slope for `(x, y)` points. Returns 0 for fewer than two points.
pub fn linear_slope(points: &[(f64, f64)]) -> f64 {
    if points.len() < 2 {
        return 0.0;
    }
    let count = points.len() as f64;
    let mean_x = points.iter().map(|(x, _)| x).sum::<f64>() / count;
    let mean_y = points.iter().map(|(_, y)| y).sum::<f64>() / count;
    let numerator: f64 = points
        .iter()
        .map(|(x, y)| (x - mean_x) * (y - mean_y))
        .sum();
    let denominator: f64 = points.iter().map(|(x, _)| (x - mean_x).powi(2)).sum();
    if denominator.abs() < f64::EPSILON {
        0.0
    } else {
        numerator / denominator
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slope_is_zero_for_flat_series() {
        let points = [(0.0, 100.0), (1.0, 100.0), (2.0, 100.0)];
        assert_eq!(linear_slope(&points), 0.0);
    }

    #[test]
    fn slope_matches_linear_growth() {
        let points = [(0.0, 100.0), (1.0, 200.0), (2.0, 300.0), (3.0, 400.0)];
        assert!((linear_slope(&points) - 100.0).abs() < 0.0001);
    }

    #[test]
    fn slope_handles_noise() {
        let points = [(0.0, 100.0), (1.0, 101.0), (2.0, 99.0), (3.0, 100.0)];
        assert!(linear_slope(&points).abs() < 0.5);
    }
}
