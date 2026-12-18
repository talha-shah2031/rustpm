use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Sample {
    pub ts_ms: u64,
    pub cpu_percent: f64,
    pub memory_bytes: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct HealthSample {
    pub ts_ms: u64,
    pub latency_ms: u64,
    pub ok: bool,
    pub status: Option<u16>,
}

#[derive(Clone, Debug)]
pub struct RingBuffer<T> {
    capacity: usize,
    items: VecDeque<T>,
}

impl<T> RingBuffer<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            items: VecDeque::with_capacity(capacity.max(1)),
        }
    }

    pub fn push(&mut self, item: T) {
        if self.items.len() == self.capacity {
            self.items.pop_front();
        }
        self.items.push_back(item);
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.items.iter()
    }
}

#[derive(Clone, Debug)]
pub struct MetricStore {
    state_dir: PathBuf,
}

impl MetricStore {
    pub fn new(state_dir: impl Into<PathBuf>) -> Self {
        Self {
            state_dir: state_dir.into(),
        }
    }

    pub fn metrics_dir(&self) -> PathBuf {
        self.state_dir.join("metrics")
    }

    pub fn sample_path(&self, name: &str) -> PathBuf {
        self.metrics_dir().join(format!("{name}.jsonl"))
    }

    pub fn health_path(&self, name: &str) -> PathBuf {
        self.metrics_dir().join(format!("{name}.health.jsonl"))
    }

    pub fn append_sample(&self, name: &str, sample: &Sample) -> std::io::Result<()> {
        append_json(
            &daily_path(&self.sample_path(name), sample.ts_ms / DAY_MS),
            sample,
        )
    }

    pub fn append_health(&self, name: &str, sample: &HealthSample) -> std::io::Result<()> {
        append_json(
            &daily_path(&self.health_path(name), sample.ts_ms / DAY_MS),
            sample,
        )
    }

    pub fn load_samples(&self, name: &str, max_age: Duration) -> Vec<Sample> {
        let cutoff = now_ms().saturating_sub(max_age.as_millis() as u64);
        load_window(&self.sample_path(name), cutoff)
            .into_iter()
            .filter(|sample: &Sample| sample.ts_ms >= cutoff)
            .collect()
    }

    pub fn load_health(&self, name: &str, max_age: Duration) -> Vec<HealthSample> {
        let cutoff = now_ms().saturating_sub(max_age.as_millis() as u64);
        load_window(&self.health_path(name), cutoff)
            .into_iter()
            .filter(|sample: &HealthSample| sample.ts_ms >= cutoff)
            .collect()
    }

    pub fn prune(&self) -> std::io::Result<()> {
        let cutoff = now_ms().saturating_sub(DAY_MS) / DAY_MS;
        let entries = match fs::read_dir(self.metrics_dir()) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        for entry in entries {
            let entry = entry?;
            let file = entry.file_name();
            let day = file
                .to_str()
                .and_then(|name| name.strip_suffix(".jsonl"))
                .and_then(|name| name.rsplit_once('.'))
                .and_then(|(_, day)| day.parse::<u64>().ok());
            if day.is_some_and(|day| day < cutoff) && entry.file_type()?.is_file() {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }
}

const DAY_MS: u64 = 86_400_000;

fn daily_path(path: &Path, day: u64) -> PathBuf {
    path.with_extension(format!("{day}.jsonl"))
}

fn load_window<T: for<'de> Deserialize<'de>>(path: &Path, cutoff: u64) -> Vec<T> {
    let mut values = load_json_lines(path);
    for day in cutoff / DAY_MS..=now_ms() / DAY_MS {
        values.extend(load_json_lines(&daily_path(path, day)));
    }
    values
}

fn append_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(&line)?;
    Ok(())
}

fn load_json_lines<T: for<'de> Deserialize<'de>>(path: &Path) -> Vec<T> {
    let Ok(contents) = fs::read_to_string(path) else {
        return Vec::new();
    };
    contents
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

pub fn format_uptime(seconds: u64) -> String {
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    let minutes = minutes % 60;
    if hours < 24 {
        return format!("{hours}h {minutes}m");
    }
    let days = hours / 24;
    let hours = hours % 24;
    format!("{days}d {hours}h")
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes as f64 >= GIB {
        format!("{:.1} GB", bytes as f64 / GIB)
    } else if bytes as f64 >= MIB {
        format!("{:.0} MB", bytes as f64 / MIB)
    } else if bytes as f64 >= KIB {
        format!("{:.0} KB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn percentile(mut values: Vec<u64>, percentile: f64) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let rank = ((percentile / 100.0) * (values.len() - 1) as f64).round() as usize;
    values.get(rank).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_uptime_like_pm2() {
        assert_eq!(format_uptime(0), "0s");
        assert_eq!(format_uptime(42), "42s");
        assert_eq!(format_uptime(120), "2m");
        assert_eq!(format_uptime(3 * 3600 + 4 * 60), "3h 4m");
        assert_eq!(format_uptime(3 * 86_400 + 4 * 3600), "3d 4h");
    }

    #[test]
    fn formats_bytes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(48 * 1024 * 1024), "48 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.0 GB");
    }

    #[test]
    fn ring_buffer_drops_oldest() {
        let mut ring = RingBuffer::new(3);
        ring.push(1);
        ring.push(2);
        ring.push(3);
        ring.push(4);
        assert_eq!(ring.iter().copied().collect::<Vec<_>>(), vec![2, 3, 4]);
    }

    #[test]
    fn calculates_percentiles() {
        assert_eq!(percentile(vec![10, 20, 30, 40, 50], 50.0), Some(30));
        assert_eq!(percentile(vec![10, 20, 30, 40, 50], 95.0), Some(50));
        assert_eq!(percentile(vec![], 50.0), None);
    }
}
