#[cfg(target_os = "linux")]
pub use imp::DbusBackend;

#[cfg(target_os = "linux")]
mod imp {
    use anyhow::{Context, Result};
    use zbus::zvariant::OwnedObjectPath;
    use zbus::{Connection, Proxy};

    use crate::systemd::{unit_name, BoxFuture, SystemdBackend, UnitStatus};

    const MANAGER_DEST: &str = "org.freedesktop.systemd1";
    const MANAGER_PATH: &str = "/org/freedesktop/systemd1";
    const MANAGER_IFACE: &str = "org.freedesktop.systemd1.Manager";

    #[derive(Clone)]
    pub struct DbusBackend {
        connection: Connection,
    }

    impl DbusBackend {
        pub async fn new() -> Result<Self> {
            let connection = Connection::system()
                .await
                .context("failed to connect to the system D-Bus")?;
            let backend = Self { connection };
            backend
                .manager()
                .await?
                .call_method("Subscribe", &())
                .await?;
            Ok(backend)
        }

        async fn manager(&self) -> Result<Proxy<'_>> {
            Proxy::new(&self.connection, MANAGER_DEST, MANAGER_PATH, MANAGER_IFACE)
                .await
                .context("failed to create systemd manager proxy")
        }

        async fn unit_proxies(&self, name: &str) -> Result<(Proxy<'_>, Proxy<'_>)> {
            let unit = unit_name(name);
            let manager = self.manager().await?;
            let path: OwnedObjectPath = manager
                .call("LoadUnit", &(unit.as_str(),))
                .await
                .with_context(|| format!("systemd unit {unit} was not found"))?;
            let unit_proxy = Proxy::new_owned(
                self.connection.clone(),
                MANAGER_DEST,
                path.clone(),
                "org.freedesktop.systemd1.Unit",
            )
            .await?;
            let service_proxy = Proxy::new_owned(
                self.connection.clone(),
                MANAGER_DEST,
                path,
                "org.freedesktop.systemd1.Service",
            )
            .await?;
            Ok((unit_proxy, service_proxy))
        }

        async fn status_inner(&self, name: &str) -> Result<UnitStatus> {
            let unit = unit_name(name);
            let (unit_proxy, service_proxy) = match self.unit_proxies(name).await {
                Ok(proxies) => proxies,
                Err(err)
                    if matches!(err.downcast_ref::<zbus::Error>(),
                    Some(zbus::Error::MethodError(name, _, _)) if name.as_str() == "org.freedesktop.systemd1.NoSuchUnit") =>
                {
                    return Ok(UnitStatus {
                        name: name.to_owned(),
                        unit,
                        load_state: "not-found".into(),
                        active_state: "inactive".into(),
                        sub_state: "dead".into(),
                        ..UnitStatus::default()
                    })
                }
                Err(err) => return Err(err),
            };

            let load_state: String = unit_proxy.get_property("LoadState").await?;
            let active_state: String = unit_proxy.get_property("ActiveState").await?;
            let sub_state: String = unit_proxy.get_property("SubState").await?;
            let active_enter: u64 = unit_proxy
                .get_property("ActiveEnterTimestampMonotonic")
                .await
                .unwrap_or(0);
            let control_group: String = service_proxy
                .get_property("ControlGroup")
                .await
                .unwrap_or_default();
            let main_pid: u32 = service_proxy.get_property("MainPID").await.unwrap_or(0);
            let n_restarts: u32 = service_proxy.get_property("NRestarts").await.unwrap_or(0);
            let exec_main_status: i32 = service_proxy
                .get_property("ExecMainStatus")
                .await
                .unwrap_or(0);
            let exec_main_code: i32 = service_proxy
                .get_property("ExecMainCode")
                .await
                .unwrap_or(0);
            let result: String = service_proxy
                .get_property("Result")
                .await
                .unwrap_or_default();
            let limit_no_file: u64 = service_proxy
                .get_property("LimitNOFILESoft")
                .await
                .unwrap_or(u64::MAX);

            Ok(UnitStatus {
                name: name.to_string(),
                unit,
                load_state,
                active_state,
                sub_state,
                unit_file_state: unit_proxy
                    .get_property::<String>("UnitFileState")
                    .await
                    .ok()
                    .filter(|state| !state.is_empty()),
                main_pid: (main_pid > 0).then_some(main_pid),
                n_restarts,
                active_enter_monotonic_us: (active_enter > 0).then_some(active_enter),
                control_group: (!control_group.is_empty() && control_group != "/")
                    .then_some(control_group),
                exec_main_status: Some(exec_main_status),
                exec_main_code: Some(exec_main_code),
                result: (!result.is_empty()).then_some(result),
                limit_no_file: (limit_no_file != u64::MAX).then_some(limit_no_file),
            })
        }

        async fn call_unit_method(&self, method: &str, name: &str) -> Result<()> {
            let unit = unit_name(name);
            let manager = self.manager().await?;
            let mut jobs = manager.receive_signal("JobRemoved").await?;
            let job: OwnedObjectPath = manager
                .call(method, &(unit.as_str(), "replace"))
                .await
                .with_context(|| format!("systemd {method} {unit} failed"))?;
            tokio::time::timeout(std::time::Duration::from_secs(90), async {
                while let Some(message) = std::future::poll_fn(|cx| {
                    zbus::export::futures_core::Stream::poll_next(std::pin::Pin::new(&mut jobs), cx)
                })
                .await
                {
                    let (_, path, _, result): (u32, OwnedObjectPath, String, String) =
                        message.body().deserialize()?;
                    if path == job {
                        anyhow::ensure!(
                            result == "done",
                            "{unit}: systemd job ended with {result}"
                        );
                        return Ok(());
                    }
                }
                anyhow::bail!("{unit}: systemd job stream closed")
            })
            .await
            .context("timed out waiting for systemd job")?
        }
    }

    impl SystemdBackend for DbusBackend {
        fn status<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<UnitStatus>> {
            Box::pin(async move { self.status_inner(name).await })
        }

        fn start<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move { self.call_unit_method("StartUnit", name).await })
        }

        fn stop<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move { self.call_unit_method("StopUnit", name).await })
        }

        fn restart<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move { self.call_unit_method("RestartUnit", name).await })
        }

        fn reset_failed<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                let unit = unit_name(name);
                let manager = self.manager().await?;
                let result = manager
                    .call_method("ResetFailedUnit", &(unit.as_str(),))
                    .await;
                if let Err(zbus::Error::MethodError(name, _, _)) = &result {
                    if name.as_str() == "org.freedesktop.systemd1.NoSuchUnit" {
                        return Ok(());
                    }
                }
                result
                    .map(|_: ()| ())
                    .with_context(|| format!("systemd reset-failed {unit} failed"))
            })
        }

        fn reload<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move { self.call_unit_method("ReloadUnit", name).await })
        }

        fn enable<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                let unit = unit_name(name);
                let manager = self.manager().await?;
                manager
                    .call_method("EnableUnitFiles", &(vec![unit.as_str()], false, false))
                    .await
                    .with_context(|| format!("systemd enable {unit} failed"))?;
                self.daemon_reload().await
            })
        }

        fn disable<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                let unit = unit_name(name);
                let manager = self.manager().await?;
                manager
                    .call_method("DisableUnitFiles", &(vec![unit.as_str()], false))
                    .await
                    .with_context(|| format!("systemd disable {unit} failed"))?;
                self.daemon_reload().await
            })
        }

        fn daemon_reload<'a>(&'a self) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                let manager = self.manager().await?;
                manager
                    .call_method("Reload", &())
                    .await
                    .context("systemd daemon-reload failed")?;
                Ok(())
            })
        }

        fn environment<'a>(
            &'a self,
            name: &'a str,
        ) -> BoxFuture<'a, Result<Vec<(String, String)>>> {
            Box::pin(async move {
                let (_, service_proxy) = match self.unit_proxies(name).await {
                    Ok(proxies) => proxies,
                    Err(_) => return Ok(Vec::new()),
                };
                let environment: Vec<String> = service_proxy
                    .get_property("Environment")
                    .await
                    .unwrap_or_default();
                Ok(environment
                    .into_iter()
                    .filter_map(|item| {
                        let (key, value) = item.split_once('=')?;
                        Some((key.to_string(), value.to_string()))
                    })
                    .collect())
            })
        }
    }
}
