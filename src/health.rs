use anyhow::{bail, Result};
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use crate::config::{HealthConfig, HealthKind};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone, Debug, Default)]
pub struct HealthResult {
    pub ok: bool,
    pub status: Option<u16>,
    pub latency_ms: u64,
    pub error: Option<String>,
    pub note: Option<String>,
}

impl HealthResult {
    pub fn describe(&self) -> String {
        if let Some(note) = &self.note {
            return note.clone();
        }
        match (&self.error, self.status) {
            (Some(err), _) => format!("failed: {err}"),
            (None, Some(status)) => format!("HTTP {status} in {} ms", self.latency_ms),
            (None, None) => "failed".to_string(),
        }
    }
}

pub trait HealthProbe: Send + Sync {
    fn check<'a>(&'a self, config: &'a HealthConfig, port: u16) -> BoxFuture<'a, HealthResult>;
}

#[derive(Clone, Debug)]
pub struct HttpHealthProbe {
    client: reqwest::Client,
}

impl HttpHealthProbe {
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { client })
    }
}

impl Default for HttpHealthProbe {
    fn default() -> Self {
        Self::new().expect("reqwest client")
    }
}

impl HealthProbe for HttpHealthProbe {
    fn check<'a>(&'a self, config: &'a HealthConfig, port: u16) -> BoxFuture<'a, HealthResult> {
        Box::pin(async move {
            match config.kind.unwrap_or(HealthKind::Http) {
                HealthKind::Http => self.check_http(config, port).await,
                HealthKind::Tcp => self.check_tcp(config, port).await,
                HealthKind::None => HealthResult {
                    ok: true,
                    note: Some("health check disabled".to_string()),
                    ..HealthResult::default()
                },
            }
        })
    }
}

impl HttpHealthProbe {
    async fn check_http(&self, config: &HealthConfig, port: u16) -> HealthResult {
        let url = health_url(port, &config.path);
        let started = Instant::now();
        let result = self
            .client
            .get(&url)
            .timeout(Duration::from_secs(config.timeout_secs))
            .send()
            .await;
        let latency_ms = started.elapsed().as_millis() as u64;
        match result {
            Ok(response) => {
                let status = response.status().as_u16();
                HealthResult {
                    ok: status == config.expected_status,
                    status: Some(status),
                    latency_ms,
                    error: None,
                    note: None,
                }
            }
            Err(err) => HealthResult {
                ok: false,
                status: None,
                latency_ms,
                error: Some(short_error(&err.to_string())),
                note: None,
            },
        }
    }

    async fn check_tcp(&self, config: &HealthConfig, port: u16) -> HealthResult {
        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(config.timeout_secs),
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await;
        let latency_ms = started.elapsed().as_millis() as u64;
        match result {
            Ok(Ok(_stream)) => HealthResult {
                ok: true,
                status: None,
                latency_ms,
                error: None,
                note: Some(format!("tcp connect ok in {latency_ms} ms")),
            },
            Ok(Err(err)) => HealthResult {
                ok: false,
                status: None,
                latency_ms,
                error: Some(short_error(&err.to_string())),
                note: None,
            },
            Err(_) => HealthResult {
                ok: false,
                status: None,
                latency_ms,
                error: Some(format!("timed out after {}s", config.timeout_secs)),
                note: None,
            },
        }
    }
}

fn short_error(error: &str) -> String {
    if error.len() <= 160 {
        return error.to_string();
    }
    let boundary = (0..=160)
        .rev()
        .find(|index| error.is_char_boundary(*index))
        .unwrap_or(0);
    format!("{}…", &error[..boundary])
}

pub async fn wait_healthy<F, Fut>(
    probe: &dyn HealthProbe,
    config: &HealthConfig,
    port: u16,
    timeout: Duration,
    mut online: F,
) -> Result<HealthResult>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<bool>>,
{
    let mut last = None;
    let outcome = tokio::time::timeout(timeout, async {
        loop {
            if online().await? {
                let result = probe.check(config, port).await;
                if result.ok && online().await? {
                    return Ok(result);
                }
                last = Some(result.describe());
            }
            tokio::time::sleep(Duration::from_millis(config.interval_ms)).await;
        }
    })
    .await;
    match outcome {
        Ok(result) => result,
        Err(_) => bail!(
            "health check {} timed out after {}s (last: {})",
            config.path,
            timeout.as_secs(),
            last.as_deref().unwrap_or("no response")
        ),
    }
}

/// Split a path into a URL base. Kept here so deploy tests can validate the URL.
pub fn health_url(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_health_urls() {
        assert_eq!(health_url(3000, "/health"), "http://127.0.0.1:3000/health");
    }

    #[test]
    fn truncates_long_errors_on_char_boundary() {
        let err = "é".repeat(200);
        let short = short_error(&err);
        assert!(short.len() <= 163);
        assert!(short.ends_with('…'));
    }

    #[tokio::test]
    async fn tcp_probe_succeeds_and_reports_connection_failure() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = listener.accept().await;
        });
        let probe = HttpHealthProbe::new().unwrap();
        let config = HealthConfig {
            kind: Some(HealthKind::Tcp),
            timeout_secs: 1,
            ..HealthConfig::default()
        };
        let result = probe.check(&config, port).await;
        assert!(result.ok);
        assert!(result.describe().contains("tcp connect ok"));

        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed.local_addr().unwrap().port();
        drop(closed);
        let failed = probe.check(&config, closed_port).await;
        assert!(!failed.ok);
        assert!(failed.describe().starts_with("failed:"));
    }
}
