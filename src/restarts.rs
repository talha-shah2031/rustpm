use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use crate::systemd::{BoxFuture, SystemdBackend, UnitStatus};

/// Persisted restart accounting for one service.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct RestartRecord {
    /// Lifetime restart total maintained by rustpm.
    #[serde(default)]
    pub total: u64,
    /// Raw systemd `NRestarts` value already absorbed into `total`.
    #[serde(default)]
    pub systemd_seen: u32,
    /// Kernel boot ID when `systemd_seen` was last reconciled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<String>,
}

/// Per-service restart totals stored under `<state_dir>/restarts/`.
///
/// This is separate from [`crate::metrics::store::MetricStore`] so metric pruning
/// never removes restart history.
#[derive(Clone, Debug)]
pub struct RestartStore {
    state_dir: PathBuf,
    boot_id: Option<String>,
}

impl RestartStore {
    pub fn new(state_dir: impl Into<PathBuf>) -> Self {
        let state_dir = state_dir.into();
        Self {
            state_dir,
            boot_id: current_boot_id(),
        }
    }

    /// Construct a store with an explicit boot ID (used by tests).
    pub fn with_boot_id(state_dir: impl Into<PathBuf>, boot_id: Option<String>) -> Self {
        Self {
            state_dir: state_dir.into(),
            boot_id,
        }
    }

    pub fn dir(&self) -> PathBuf {
        self.state_dir.join("restarts")
    }

    pub fn record_path(&self, name: &str) -> PathBuf {
        self.dir().join(format!("{name}.json"))
    }

    pub fn load(&self, name: &str) -> Option<RestartRecord> {
        let contents = fs::read_to_string(self.record_path(name)).ok()?;
        serde_json::from_str(&contents).ok()
    }

    /// Reconcile the raw systemd counter with the persisted total, persist the
    /// result when possible, and return the displayed lifetime total.
    pub fn observe(&self, name: &str, raw_n_restarts: u32) -> u64 {
        let mut record = self.load(name).unwrap_or_default();
        Self::reconcile(&mut record, raw_n_restarts, self.boot_id.as_deref());
        let _ = self.save(name, &record);
        record.total
    }

    /// Read the current total without requiring a raw count (best effort).
    pub fn total(&self, name: &str, raw_n_restarts: Option<u32>) -> u64 {
        match raw_n_restarts {
            Some(raw) => self.observe(name, raw),
            None => self
                .load(name)
                .map(|record| record.total)
                .unwrap_or_default(),
        }
    }

    /// A successful start means systemd's counter starts a fresh epoch; any
    /// earlier auto-restarts must already have been absorbed with `observe`.
    pub fn after_start(&self, name: &str) -> u64 {
        self.after_reset(name, false)
    }

    /// A successful reset-failed also starts a fresh systemd counter epoch.
    pub fn after_reset_failed(&self, name: &str) -> u64 {
        self.after_reset(name, false)
    }

    /// A successful manual/deploy/rollback restart resets the systemd counter
    /// epoch and adds one restart to the lifetime total.
    pub fn after_restart(&self, name: &str) -> u64 {
        self.after_reset(name, true)
    }

    fn after_reset(&self, name: &str, add_restart: bool) -> u64 {
        let mut record = self.load(name).unwrap_or_default();
        if add_restart {
            record.total = record.total.saturating_add(1);
        }
        record.systemd_seen = 0;
        if let Some(boot_id) = &self.boot_id {
            record.boot_id = Some(boot_id.clone());
        }
        let _ = self.save(name, &record);
        record.total
    }

    pub fn clear(&self, name: &str) {
        let _ = fs::remove_file(self.record_path(name));
    }

    fn save(&self, name: &str, record: &RestartRecord) -> std::io::Result<()> {
        fs::create_dir_all(self.dir())?;
        let path = self.record_path(name);
        let contents = serde_json::to_vec(record)?;
        let tmp = self
            .dir()
            .join(format!(".{name}.json.tmp.{}", std::process::id()));
        {
            let mut options = fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            let mut file = options.open(&tmp)?;
            file.write_all(&contents)?;
            file.sync_all()?;
        }
        #[cfg(windows)]
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    fn reconcile(record: &mut RestartRecord, raw_n_restarts: u32, boot_id: Option<&str>) {
        if let Some(current_boot) = boot_id {
            let boot_changed = record
                .boot_id
                .as_deref()
                .is_some_and(|previous| previous != current_boot);
            if boot_changed {
                record.systemd_seen = 0;
            }
            record.boot_id = Some(current_boot.to_string());
        }
        if raw_n_restarts > record.systemd_seen {
            record.total = record
                .total
                .saturating_add(u64::from(raw_n_restarts - record.systemd_seen));
            record.systemd_seen = raw_n_restarts;
        } else if raw_n_restarts < record.systemd_seen {
            // An external reset (or a state file written before the reset was
            // observed). Never reduce the lifetime total.
            record.systemd_seen = raw_n_restarts;
        }
    }
}

fn current_boot_id() -> Option<String> {
    fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Backend decorator that keeps restart accounting up to date for every
/// start, restart, stop, reset-failed, and status read.
pub struct TrackedBackend {
    inner: Box<dyn SystemdBackend>,
    store: RestartStore,
}

impl TrackedBackend {
    pub fn new(inner: Box<dyn SystemdBackend>, store: RestartStore) -> Self {
        Self { inner, store }
    }

    async fn absorb_current(&self, name: &str) {
        if let Ok(status) = self.inner.status(name).await {
            self.store.observe(name, status.n_restarts);
        }
    }
}

impl SystemdBackend for TrackedBackend {
    fn status<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<UnitStatus>> {
        Box::pin(async move {
            let status = self.inner.status(name).await?;
            self.store.observe(name, status.n_restarts);
            Ok(status)
        })
    }

    fn start<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.absorb_current(name).await;
            let result = self.inner.start(name).await;
            if result.is_ok() {
                self.store.after_start(name);
            }
            result
        })
    }

    fn stop<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.absorb_current(name).await;
            self.inner.stop(name).await
        })
    }

    fn restart<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.absorb_current(name).await;
            let result = self.inner.restart(name).await;
            if result.is_ok() {
                self.store.after_restart(name);
            }
            result
        })
    }

    fn reset_failed<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.absorb_current(name).await;
            let result = self.inner.reset_failed(name).await;
            if result.is_ok() {
                self.store.after_reset_failed(name);
            }
            result
        })
    }

    fn reload<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
        self.inner.reload(name)
    }

    fn enable<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
        self.inner.enable(name)
    }

    fn disable<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
        self.inner.disable(name)
    }

    fn daemon_reload<'a>(&'a self) -> BoxFuture<'a, Result<()>> {
        self.inner.daemon_reload()
    }

    fn environment<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Vec<(String, String)>>> {
        self.inner.environment(name)
    }
}

/// Read the kernel boot ID once for callers that only need to inspect state.
pub fn boot_id() -> Option<String> {
    current_boot_id()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_store(boot_id: &str, tag: &str) -> (PathBuf, RestartStore) {
        let root = std::env::temp_dir().join(format!(
            "rustpm-restarts-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        (
            root.clone(),
            RestartStore::with_boot_id(root, Some(boot_id.into())),
        )
    }

    #[test]
    fn accumulates_systemd_auto_restart_deltas_without_double_counting() {
        let (root, store) = temp_store("boot-a", "delta");
        assert_eq!(store.observe("myapp", 0), 0);
        assert_eq!(store.observe("myapp", 2), 2);
        assert_eq!(store.observe("myapp", 2), 2);
        assert_eq!(store.observe("myapp", 5), 5);
        assert_eq!(store.observe("myapp", 4), 5);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn manual_restart_resets_seen_and_adds_one() {
        let (root, store) = temp_store("boot-a", "manual");
        store.observe("myapp", 3);
        assert_eq!(store.after_restart("myapp"), 4);
        let record = store.load("myapp").unwrap();
        assert_eq!(record.total, 4);
        assert_eq!(record.systemd_seen, 0);
        assert_eq!(store.observe("myapp", 1), 5);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn start_and_reset_failed_reset_seen_without_adding_a_restart() {
        let (root, store) = temp_store("boot-a", "reset");
        store.observe("myapp", 3);
        assert_eq!(store.after_start("myapp"), 3);
        assert_eq!(store.load("myapp").unwrap().systemd_seen, 0);
        store.observe("myapp", 2);
        assert_eq!(store.after_reset_failed("myapp"), 5);
        let record = store.load("myapp").unwrap();
        assert_eq!(record.total, 5);
        assert_eq!(record.systemd_seen, 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn boot_id_change_resets_seen_but_preserves_total() {
        let (root, store_a) = temp_store("boot-a", "boot");
        store_a.observe("myapp", 4);
        assert_eq!(store_a.load("myapp").unwrap().total, 4);

        let store_b = RestartStore::with_boot_id(&root, Some("boot-b".into()));
        assert_eq!(store_b.observe("myapp", 0), 4);
        let record = store_b.load("myapp").unwrap();
        assert_eq!(record.systemd_seen, 0);
        assert_eq!(record.boot_id.as_deref(), Some("boot-b"));
        assert_eq!(store_b.observe("myapp", 1), 5);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn clear_removes_only_the_service_record() {
        let (root, store) = temp_store("boot-a", "clear");
        store.observe("myapp", 2);
        store.observe("other", 3);
        store.clear("myapp");
        assert!(store.load("myapp").is_none());
        assert_eq!(store.load("other").unwrap().total, 3);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn store_is_independent_of_metrics_pruning_directory() {
        let (root, store) = temp_store("boot-a", "layout");
        assert!(store.dir().ends_with(Path::new("restarts")));
        assert_ne!(store.dir(), root.join("metrics"));
        fs::remove_dir_all(root).unwrap();
    }
}
