use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::systemd::UnitStatus;

#[derive(Clone, Debug, Default, Serialize)]
pub struct CgroupSample {
    pub memory_bytes: u64,
    pub cpu_usage_usec: u64,
    pub memory_max: Option<u64>,
    pub oom_kills: u64,
}

pub const CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// Read memory/cpu/oom counters for a unit. Cgroup v2 is preferred; /proc is
/// used when systemd did not expose a control group (or it has disappeared).
pub fn read_sample(status: &UnitStatus) -> Option<CgroupSample> {
    if let Some(control_group) = &status.control_group {
        let path = Path::new(CGROUP_ROOT).join(control_group.trim_start_matches('/'));
        if let Some(sample) = read_cgroup_sample(&path) {
            return Some(sample);
        }
    }
    status.main_pid.and_then(read_proc_sample)
}

pub fn read_cgroup_sample(path: &Path) -> Option<CgroupSample> {
    let memory_bytes = fs::read_to_string(path.join("memory.current"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())?;
    let cpu_usage_usec = fs::read_to_string(path.join("cpu.stat"))
        .ok()
        .and_then(|s| parse_cpu_usage_usec(&s))?;
    let memory_max = fs::read_to_string(path.join("memory.max"))
        .ok()
        .and_then(|s| parse_memory_max(&s));
    let oom_kills = fs::read_to_string(path.join("memory.events"))
        .ok()
        .and_then(|s| parse_memory_events(&s, "oom_kill"))
        .unwrap_or(0);

    Some(CgroupSample {
        memory_bytes,
        cpu_usage_usec,
        memory_max,
        oom_kills,
    })
}

pub fn parse_cpu_usage_usec(contents: &str) -> Option<u64> {
    contents.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        match (parts.next(), parts.next()) {
            (Some("usage_usec"), Some(value)) => value.parse().ok(),
            _ => None,
        }
    })
}

pub fn parse_memory_max(contents: &str) -> Option<u64> {
    let trimmed = contents.trim();
    if trimmed == "max" || trimmed.is_empty() {
        None
    } else {
        trimmed.parse().ok()
    }
}

pub fn parse_memory_events(contents: &str, key: &str) -> Option<u64> {
    contents.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        match (parts.next(), parts.next()) {
            (Some(found), Some(value)) if found == key => value.parse().ok(),
            _ => None,
        }
    })
}

#[cfg(target_os = "linux")]
fn read_proc_sample(pid: u32) -> Option<CgroupSample> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let memory_bytes = status.lines().find_map(|line| {
        let rss = line
            .strip_prefix("VmRSS:")?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?;
        Some(rss.saturating_mul(1024))
    })?;
    let cpu_usage_usec = fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| parse_proc_stat_cpu(&stat))
        .unwrap_or(0);
    Some(CgroupSample {
        memory_bytes,
        cpu_usage_usec,
        memory_max: None,
        oom_kills: 0,
    })
}

#[cfg(not(target_os = "linux"))]
fn read_proc_sample(_pid: u32) -> Option<CgroupSample> {
    None
}

/// utime + stime converted from 100 Hz clock ticks to microseconds.
pub fn parse_proc_stat_cpu(stat: &str) -> Option<u64> {
    let close = stat.rfind(')')?;
    let rest = stat.get(close + 1..)?.trim();
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // After comm/state, utime is field 14 overall and stime field 15.
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    Some((utime + stime).saturating_mul(10_000))
}

/// Keeps the previous cgroup CPU counter so a percentage can be derived from
/// two samples without blocking.
#[derive(Debug, Default)]
pub struct CpuTracker {
    previous: HashMap<String, (u64, Instant)>,
}

impl CpuTracker {
    pub fn observe(&mut self, name: &str, sample: &CgroupSample, now: Instant) -> Option<f64> {
        let previous = self
            .previous
            .insert(name.to_string(), (sample.cpu_usage_usec, now));
        let (previous_usage, previous_at) = previous?;
        let elapsed = now.saturating_duration_since(previous_at);
        if elapsed < Duration::from_millis(100) {
            return None;
        }
        let delta = sample.cpu_usage_usec.checked_sub(previous_usage)?;
        Some(cpu_percent(delta, elapsed))
    }
}

pub fn cpu_percent(delta_usage_usec: u64, elapsed: Duration) -> f64 {
    let elapsed_usec = elapsed.as_micros().max(1) as f64;
    (delta_usage_usec as f64 / elapsed_usec) * 100.0
}

#[cfg(target_os = "linux")]
pub fn fd_count(pid: u32) -> Option<usize> {
    fs::read_dir(format!("/proc/{pid}/fd"))
        .ok()
        .map(|entries| entries.filter_map(Result::ok).count())
}

#[cfg(not(target_os = "linux"))]
pub fn fd_count(_pid: u32) -> Option<usize> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cpu_stat() {
        let contents = "usage_usec 123456789\nuser_usec 100\nsystem_usec 50\n";
        assert_eq!(parse_cpu_usage_usec(contents), Some(123_456_789));
        assert_eq!(parse_cpu_usage_usec("garbage"), None);
    }

    #[test]
    fn parses_memory_limits_and_events() {
        assert_eq!(parse_memory_max("max\n"), None);
        assert_eq!(parse_memory_max("536870912\n"), Some(536_870_912));
        assert_eq!(
            parse_memory_events("low 0\nhigh 1\noom 0\noom_kill 7\n", "oom_kill"),
            Some(7)
        );
        assert_eq!(parse_memory_events("oom_kill 2\n", "oom"), None);
    }

    #[test]
    fn parses_proc_stat_after_process_name_with_spaces() {
        let mut fields = vec!["S"]; // state
        while fields.len() < 11 {
            fields.push("0");
        }
        fields.push("100"); // utime
        fields.push("50"); // stime
        let stat = format!("42 (my app) {}", fields.join(" "));
        assert_eq!(parse_proc_stat_cpu(&stat), Some(1_500_000));
    }

    #[test]
    fn calculates_cpu_percentage() {
        let pct = cpu_percent(500_000, Duration::from_millis(500));
        assert!((pct - 100.0).abs() < 0.001);
        let pct = cpu_percent(50_000, Duration::from_millis(500));
        assert!((pct - 10.0).abs() < 0.001);
    }

    #[test]
    fn tracker_needs_two_samples() {
        let mut tracker = CpuTracker::default();
        let now = Instant::now();
        let sample = CgroupSample {
            cpu_usage_usec: 1_000,
            ..CgroupSample::default()
        };
        assert_eq!(tracker.observe("a", &sample, now), None);
        let sample = CgroupSample {
            cpu_usage_usec: 501_000,
            ..CgroupSample::default()
        };
        let pct = tracker
            .observe("a", &sample, now + Duration::from_millis(500))
            .unwrap();
        assert!((pct - 100.0).abs() < 0.001);
    }
}
