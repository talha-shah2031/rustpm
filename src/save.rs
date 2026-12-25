use anyhow::Result;

use crate::systemd::{ServiceState, SystemdBackend};

/// Outcome of `rustpm save` across all managed services.
#[derive(Debug, Default)]
pub struct SaveReport {
    /// Boot-state changes that were actually applied.
    pub changes: Vec<String>,
    /// Services whose boot state was deliberately left alone or kept enabled.
    pub warnings: Vec<String>,
    /// Per-service failures; callers should exit non-zero when non-empty.
    pub errors: Vec<String>,
}

fn is_persistently_enabled(state: Option<&str>) -> bool {
    matches!(
        state,
        Some("enabled" | "linked" | "linked-runtime" | "alias")
    )
}

fn is_enabled_anywhere(state: Option<&str>) -> bool {
    matches!(
        state,
        Some("enabled" | "enabled-runtime" | "linked" | "linked-runtime" | "alias")
    )
}

/// Synchronize each service's boot enablement with its current runtime state:
///
/// * online -> enable at boot
/// * stopped -> disable at boot
/// * failed/restarting -> keep (or make) enabled at boot and warn
/// * stopping/unknown -> leave untouched and warn
///
/// Every service is attempted even if an earlier one failed.
pub async fn save_all(backend: &dyn SystemdBackend, names: &[String]) -> Result<SaveReport> {
    let mut report = SaveReport::default();
    for name in names {
        let status = match backend.status(name).await {
            Ok(status) => status,
            Err(err) => {
                report.errors.push(format!("{name}: {err:#}"));
                continue;
            }
        };
        let state = status.state();
        let file_state = status.unit_file_state.as_deref();

        match state {
            ServiceState::Online => {
                if !is_persistently_enabled(file_state) {
                    match backend.enable(name).await {
                        Ok(()) => report
                            .changes
                            .push(format!("enabled {name} at boot (running)")),
                        Err(err) => report.errors.push(format!("{name}: {err:#}")),
                    }
                }
            }
            ServiceState::Stopped => {
                if is_enabled_anywhere(file_state) {
                    match backend.disable(name).await {
                        Ok(()) => report
                            .changes
                            .push(format!("disabled {name} at boot (stopped)")),
                        Err(err) => report.errors.push(format!("{name}: {err:#}")),
                    }
                }
            }
            ServiceState::Errored | ServiceState::Restarting => {
                if !is_persistently_enabled(file_state) {
                    match backend.enable(name).await {
                        Ok(()) => report
                            .changes
                            .push(format!("enabled {name} at boot (state: {})", state.label())),
                        Err(err) => {
                            report.errors.push(format!("{name}: {err:#}"));
                            continue;
                        }
                    }
                }
                report.warnings.push(format!(
                    "{name} is {}; keeping it enabled at boot (it may be crash-looping)",
                    state.label()
                ));
            }
            ServiceState::Stopping | ServiceState::Unknown => {
                report.warnings.push(format!(
                    "{name} is {}; leaving its boot state untouched",
                    state.label()
                ));
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::systemd::{BoxFuture, UnitStatus};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct MockSystemd {
        statuses: HashMap<String, UnitStatus>,
        enabled: Mutex<Vec<String>>,
        disabled: Mutex<Vec<String>>,
        fail_status: HashMap<String, String>,
        fail_enable: HashMap<String, String>,
        fail_disable: HashMap<String, String>,
    }

    impl SystemdBackend for MockSystemd {
        fn status<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<UnitStatus>> {
            Box::pin(async move {
                if let Some(error) = self.fail_status.get(name) {
                    anyhow::bail!("{error}");
                }
                self.statuses
                    .get(name)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("unknown unit {name}"))
            })
        }

        fn start<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn stop<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn restart<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn reset_failed<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn reload<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn enable<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                if let Some(error) = self.fail_enable.get(name) {
                    anyhow::bail!("{error}");
                }
                self.enabled.lock().unwrap().push(name.to_string());
                Ok(())
            })
        }

        fn disable<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                if let Some(error) = self.fail_disable.get(name) {
                    anyhow::bail!("{error}");
                }
                self.disabled.lock().unwrap().push(name.to_string());
                Ok(())
            })
        }

        fn daemon_reload<'a>(&'a self) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn environment<'a>(
            &'a self,
            _name: &'a str,
        ) -> BoxFuture<'a, Result<Vec<(String, String)>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    fn status(name: &str, active: &str, sub: &str, file_state: Option<&str>) -> UnitStatus {
        UnitStatus {
            name: name.to_string(),
            unit: crate::systemd::unit_name(name),
            load_state: "loaded".to_string(),
            active_state: active.to_string(),
            sub_state: sub.to_string(),
            unit_file_state: file_state.map(str::to_string),
            ..UnitStatus::default()
        }
    }

    fn mock() -> Arc<MockSystemd> {
        Arc::new(MockSystemd {
            statuses: HashMap::from([
                // Already correct: must not be touched or printed.
                (
                    "running-enabled".to_string(),
                    status("running-enabled", "active", "running", Some("enabled")),
                ),
                (
                    "stopped-disabled".to_string(),
                    status("stopped-disabled", "inactive", "dead", Some("disabled")),
                ),
                // Needs changes.
                (
                    "running-disabled".to_string(),
                    status("running-disabled", "active", "running", Some("disabled")),
                ),
                (
                    "running-runtime".to_string(),
                    status(
                        "running-runtime",
                        "active",
                        "running",
                        Some("enabled-runtime"),
                    ),
                ),
                (
                    "stopped-enabled".to_string(),
                    status("stopped-enabled", "inactive", "dead", Some("enabled")),
                ),
                // Failed: keep enabled (enabling if needed) and warn.
                (
                    "failed-enabled".to_string(),
                    status("failed-enabled", "failed", "failed", Some("enabled")),
                ),
                (
                    "failed-disabled".to_string(),
                    status("failed-disabled", "failed", "failed", Some("disabled")),
                ),
                (
                    "restarting".to_string(),
                    status("restarting", "active", "auto-restart", Some("disabled")),
                ),
                // Unknown/stopping: untouched and warned.
                (
                    "stopping".to_string(),
                    status("stopping", "deactivating", "stop", Some("enabled")),
                ),
                (
                    "unknown".to_string(),
                    status("unknown", "weird", "weird", Some("disabled")),
                ),
            ]),
            ..MockSystemd::default()
        })
    }

    #[tokio::test]
    async fn save_applies_state_matrix_and_reports_warnings() {
        let backend = mock();
        let names: Vec<String> = backend.statuses.keys().cloned().collect();
        let report = save_all(backend.as_ref(), &names).await.unwrap();

        let mut enabled = backend.enabled.lock().unwrap().clone();
        enabled.sort();
        assert_eq!(
            enabled,
            vec![
                "failed-disabled",
                "restarting",
                "running-disabled",
                "running-runtime"
            ]
        );
        assert_eq!(
            backend.disabled.lock().unwrap().clone(),
            vec!["stopped-enabled"]
        );

        assert_eq!(report.changes.len(), 5);
        assert!(report
            .changes
            .iter()
            .any(|line| line.contains("enabled running-runtime at boot")));
        assert!(report
            .changes
            .iter()
            .any(|line| line.contains("disabled stopped-enabled at boot")));
        assert!(report.errors.is_empty());

        for expected in [
            "failed-enabled is errored",
            "failed-disabled is errored",
            "restarting is restarting",
            "stopping is stopping",
            "unknown is unknown",
        ] {
            assert!(
                report.warnings.iter().any(|line| line.contains(expected)),
                "missing warning {expected}: {:?}",
                report.warnings
            );
        }
        assert!(!report
            .changes
            .iter()
            .any(|line| line.contains("running-enabled") || line.contains("stopped-disabled")));
    }

    #[tokio::test]
    async fn save_continues_after_errors() {
        let mut backend = mock();
        Arc::get_mut(&mut backend).unwrap().fail_enable.insert(
            "running-disabled".to_string(),
            "permission denied".to_string(),
        );
        Arc::get_mut(&mut backend)
            .unwrap()
            .fail_status
            .insert("restarting".to_string(), "bus unavailable".to_string());
        let names: Vec<String> = backend.statuses.keys().cloned().collect();
        let report = save_all(backend.as_ref(), &names).await.unwrap();

        assert!(report
            .errors
            .iter()
            .any(|line| line.contains("running-disabled") && line.contains("permission denied")));
        assert!(report
            .errors
            .iter()
            .any(|line| line.contains("restarting") && line.contains("bus unavailable")));
        // Other services were still processed after those failures.
        assert!(backend
            .enabled
            .lock()
            .unwrap()
            .contains(&"failed-disabled".to_string()));
        assert!(backend
            .disabled
            .lock()
            .unwrap()
            .contains(&"stopped-enabled".to_string()));
        assert!(!report
            .changes
            .iter()
            .any(|line| line.contains("running-disabled")));
    }
}
