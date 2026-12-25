use rustpm::update::{self, UpdateEndpoints, UpdateRequest, UpdateStatus, Version};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type Route = (u16, Vec<(String, String)>, Vec<u8>);

struct FakeServer {
    base: String,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl FakeServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::new(Mutex::new(HashMap::new()));
        let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let routes_clone = routes.clone();
        let requests_clone = requests.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let routes = routes_clone.clone();
                let requests = requests_clone.clone();
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 1024];
                    loop {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(read) => {
                                buffer.extend_from_slice(&chunk[..read]);
                                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                    break;
                                }
                            }
                        }
                    }
                    let text = String::from_utf8_lossy(&buffer);
                    let path = text
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_string();
                    requests.lock().unwrap().push(path.clone());
                    let (status, headers, body) = routes
                        .lock()
                        .unwrap()
                        .get(&path)
                        .cloned()
                        .unwrap_or_else(|| (404, Vec::new(), b"not found".to_vec()));
                    let reason = match status {
                        200 => "OK",
                        403 => "Forbidden",
                        404 => "Not Found",
                        429 => "Too Many Requests",
                        _ => "Error",
                    };
                    let mut head = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                        body.len()
                    );
                    for (key, value) in headers {
                        head.push_str(&format!("{key}: {value}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.flush().await;
                });
            }
        });
        Self {
            base: format!("http://{addr}"),
            routes,
            requests,
        }
    }

    fn route(&self, path: impl Into<String>, status: u16, headers: &[(&str, &str)], body: &[u8]) {
        self.routes.lock().unwrap().insert(
            path.into(),
            (
                status,
                headers
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.to_string()))
                    .collect(),
                body.to_vec(),
            ),
        );
    }

    fn release(&self, tag: &str, asset_name: &str, bytes: &[u8], checksum: Option<String>) {
        let asset_url = format!("{}/download/{tag}/{asset_name}", self.base);
        let checksum_url = format!("{asset_url}.sha256");
        let assets = format!(
            r#"[{{"name":"{asset_name}","browser_download_url":"{asset_url}"}},{{"name":"{asset_name}.sha256","browser_download_url":"{checksum_url}"}}]"#
        );
        let body = format!(r#"{{"tag_name":"{tag}","assets":{assets}}}"#);
        self.route(
            format!("/repos/test/repo/releases/tags/{tag}"),
            200,
            &[("content-type", "application/json")],
            body.as_bytes(),
        );
        self.route(
            "/repos/test/repo/releases/latest",
            200,
            &[("content-type", "application/json")],
            body.as_bytes(),
        );
        self.route(format!("/download/{tag}/{asset_name}"), 200, &[], bytes);
        let checksum =
            checksum.unwrap_or_else(|| format!("{}  {asset_name}\n", update::sha256_hex(bytes)));
        self.route(
            format!("/download/{tag}/{asset_name}.sha256"),
            200,
            &[],
            checksum.as_bytes(),
        );
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    fn endpoints(&self) -> UpdateEndpoints {
        UpdateEndpoints::new(&self.base, "test/repo")
    }
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "rustpm-update-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

const ASSET: &str = "rustpm-x86_64-unknown-linux-musl";

fn package_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).unwrap()
}

fn built_binary() -> Vec<u8> {
    fs::read(env!("CARGO_BIN_EXE_rustpm")).unwrap()
}

#[tokio::test]
async fn check_update_and_already_up_to_date_do_not_download() {
    let server = FakeServer::start().await;
    let current = package_version();
    server.release(&format!("v{current}"), ASSET, b"unused", None);
    let dir = TempDir::new("up-to-date");
    let exe = dir.path.join("rustpm");
    fs::write(&exe, b"old binary").unwrap();

    let check_same = update::check_update(&current, &server.endpoints())
        .await
        .unwrap();
    assert_eq!(check_same.latest, current);
    assert!(!check_same.update_available);
    assert_eq!(check_same.latest_tag, format!("v{current}"));

    let older = Version::parse("0.0.1").unwrap();
    let check_old = update::check_update(&older, &server.endpoints())
        .await
        .unwrap();
    assert!(check_old.update_available);
    assert_eq!(check_old.latest, current);

    let outcome = update::update(UpdateRequest {
        target: "latest",
        installed: &current,
        current_exe: &exe,
        arch: "x86_64",
        endpoints: &server.endpoints(),
    })
    .await
    .unwrap();
    assert_eq!(outcome.status, UpdateStatus::AlreadyUpToDate);
    assert!(
        outcome.message.contains("already up to date"),
        "{}",
        outcome.message
    );
    assert_eq!(fs::read(&exe).unwrap(), b"old binary");
    assert!(!exe.with_file_name("rustpm.previous").exists());
    assert!(server
        .requests()
        .iter()
        .all(|path| !path.contains("/download/")));
}

#[tokio::test]
async fn unknown_version_returns_a_clear_error_and_changes_nothing() {
    let server = FakeServer::start().await;
    let dir = TempDir::new("unknown");
    let exe = dir.path.join("rustpm");
    fs::write(&exe, b"old binary").unwrap();
    let installed = package_version();

    let error = update::update(UpdateRequest {
        target: "v9.9.9",
        installed: &installed,
        current_exe: &exe,
        arch: "x86_64",
        endpoints: &server.endpoints(),
    })
    .await
    .unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("unknown version"), "{message}");
    assert!(message.contains("9.9.9"), "{message}");
    assert_eq!(fs::read(&exe).unwrap(), b"old binary");
    assert!(!exe.with_file_name("rustpm.previous").exists());
}

#[tokio::test]
async fn checksum_mismatch_aborts_before_replacing_the_binary() {
    let server = FakeServer::start().await;
    let current = package_version();
    server.release(
        &format!("v{current}"),
        ASSET,
        b"new binary payload",
        Some(format!("{}  {ASSET}\n", "0".repeat(64))),
    );
    let dir = TempDir::new("checksum");
    let exe = dir.path.join("rustpm");
    fs::write(&exe, b"old binary").unwrap();
    let installed = Version::parse("0.1.0").unwrap();

    let error = update::update(UpdateRequest {
        target: "latest",
        installed: &installed,
        current_exe: &exe,
        arch: "x86_64",
        endpoints: &server.endpoints(),
    })
    .await
    .unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("checksum mismatch"), "{message}");
    assert_eq!(fs::read(&exe).unwrap(), b"old binary");
    assert!(!exe.with_file_name("rustpm.previous").exists());
    let entries: Vec<_> = fs::read_dir(&dir.path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(entries, vec!["rustpm"]);
}

#[tokio::test]
async fn npm_managed_installs_print_npm_command_and_are_not_overwritten() {
    let server = FakeServer::start().await;
    let dir = TempDir::new("npm");
    let exe = dir
        .path
        .join("node_modules")
        .join("rustpm-linux-x64")
        .join("bin")
        .join("rustpm");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, b"npm managed binary").unwrap();
    let installed = package_version();
    let next = Version {
        patch: installed.patch + 1,
        ..installed.clone()
    };
    server.release(&format!("v{next}"), ASSET, b"unused", None);

    let outcome = update::update(UpdateRequest {
        target: "latest",
        installed: &installed,
        current_exe: &exe,
        arch: "x86_64",
        endpoints: &server.endpoints(),
    })
    .await
    .unwrap();
    assert_eq!(outcome.status, UpdateStatus::NpmManaged);
    assert_eq!(
        outcome.npm_command.as_deref(),
        Some(format!("npm install -g rustpm@{next}").as_str())
    );
    assert_eq!(fs::read(&exe).unwrap(), b"npm managed binary");
    assert!(!exe.with_file_name("rustpm.previous").exists());
    assert!(server
        .requests()
        .iter()
        .all(|path| !path.contains("/download/")));
}

#[tokio::test]
async fn successful_update_replaces_binary_and_keeps_backup() {
    let server = FakeServer::start().await;
    let current = package_version();
    let new_binary = built_binary();
    server.release(&format!("v{current}"), ASSET, &new_binary, None);
    let dir = TempDir::new("success");
    let exe = dir.path.join("rustpm");
    fs::write(&exe, b"old binary").unwrap();
    let installed = Version::parse("0.1.0").unwrap();

    let outcome = update::update(UpdateRequest {
        target: &current.to_string(),
        installed: &installed,
        current_exe: &exe,
        arch: "x86_64",
        endpoints: &server.endpoints(),
    })
    .await
    .unwrap();
    assert_eq!(outcome.status, UpdateStatus::Updated);
    assert!(
        outcome.message.contains("updated rustpm"),
        "{}",
        outcome.message
    );
    assert_eq!(fs::read(&exe).unwrap(), new_binary);

    let backup = exe.with_file_name("rustpm.previous");
    assert_eq!(outcome.backup.as_deref(), Some(backup.as_path()));
    assert_eq!(fs::read(&backup).unwrap(), b"old binary");

    let mut entries: Vec<_> = fs::read_dir(&dir.path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    entries.sort();
    assert_eq!(entries, vec!["rustpm", "rustpm.previous"]);
    assert!(server
        .requests()
        .iter()
        .any(|path| path.ends_with(&format!("{ASSET}.sha256"))));
}

#[tokio::test]
async fn explicit_older_version_downgrades_with_a_clear_message() {
    let server = FakeServer::start().await;
    let target = package_version();
    let new_binary = built_binary();
    server.release(&format!("v{target}"), ASSET, &new_binary, None);
    let dir = TempDir::new("downgrade");
    let exe = dir.path.join("rustpm");
    fs::write(&exe, b"newer binary").unwrap();
    let installed = Version {
        patch: target.patch + 1,
        ..target.clone()
    };

    let outcome = update::update(UpdateRequest {
        target: &format!("v{target}"),
        installed: &installed,
        current_exe: &exe,
        arch: "x86_64",
        endpoints: &server.endpoints(),
    })
    .await
    .unwrap();
    assert_eq!(outcome.status, UpdateStatus::Downgraded);
    assert!(
        outcome.message.to_ascii_lowercase().contains("downgrade"),
        "{}",
        outcome.message
    );
    assert_eq!(fs::read(&exe).unwrap(), new_binary);
    assert_eq!(
        fs::read(exe.with_file_name("rustpm.previous")).unwrap(),
        b"newer binary"
    );

    // `update latest` must never silently downgrade a locally newer build.
    let latest = update::update(UpdateRequest {
        target: "latest",
        installed: &installed,
        current_exe: &exe,
        arch: "x86_64",
        endpoints: &server.endpoints(),
    })
    .await
    .unwrap();
    assert_eq!(latest.status, UpdateStatus::AlreadyUpToDate);
    assert!(
        latest.message.contains("nothing to do"),
        "{}",
        latest.message
    );
}

#[tokio::test]
async fn github_rate_limit_and_network_errors_are_clear() {
    let server = FakeServer::start().await;
    server.route(
        "/repos/test/repo/releases/latest",
        403,
        &[("x-ratelimit-remaining", "0")],
        br#"{"message":"API rate limit exceeded"}"#,
    );
    let installed = package_version();
    let error = update::check_update(&installed, &server.endpoints())
        .await
        .unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("rate limit"), "{message}");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_port = listener.local_addr().unwrap().port();
    drop(listener);
    let endpoints = UpdateEndpoints::new(format!("http://127.0.0.1:{dead_port}"), "test/repo");
    let error = update::check_update(&installed, &endpoints)
        .await
        .unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("network error"), "{message}");
}

#[tokio::test]
async fn update_rejects_missing_release_asset() {
    let server = FakeServer::start().await;
    let installed = package_version();
    let next = Version {
        patch: installed.patch + 1,
        ..installed.clone()
    };
    server.release(&format!("v{next}"), "wrong-asset-name", b"bytes", None);
    let dir = TempDir::new("asset");
    let exe = dir.path.join("rustpm");
    fs::write(&exe, b"old").unwrap();

    let error = update::update(UpdateRequest {
        target: "latest",
        installed: &installed,
        current_exe: &exe,
        arch: "x86_64",
        endpoints: &server.endpoints(),
    })
    .await
    .unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("does not contain"), "{message}");
    assert!(message.contains(ASSET), "{message}");
}

#[tokio::test]
async fn cli_check_update_and_unknown_version_exit_codes() {
    let server = FakeServer::start().await;
    let installed = package_version();
    let next = Version {
        patch: installed.patch + 1,
        ..installed.clone()
    };
    server.release(&format!("v{next}"), ASSET, b"unused", None);

    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_rustpm"))
        .args(["check", "update"])
        .env("RUSTPM_UPDATE_API_BASE", &server.base)
        .env("RUSTPM_UPDATE_REPO", "test/repo")
        .output()
        .await
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!("installed: {installed}")),
        "{stdout}"
    );
    assert!(stdout.contains(&format!("latest:    v{next}")), "{stdout}");
    assert!(stdout.contains("update available"), "{stdout}");

    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_rustpm"))
        .args(["check", "update", "--json"])
        .env("RUSTPM_UPDATE_API_BASE", &server.base)
        .env("RUSTPM_UPDATE_REPO", "test/repo")
        .output()
        .await
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("valid JSON");
    assert_eq!(json["installed"], installed.to_string());
    assert_eq!(json["latest"], format!("v{next}"));
    assert_eq!(json["update_available"], true);

    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_rustpm"))
        .args(["update", "9.9.9"])
        .env("RUSTPM_UPDATE_API_BASE", &server.base)
        .env("RUSTPM_UPDATE_REPO", "test/repo")
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unknown version"), "{stderr}");

    server.route(
        "/repos/test/repo/releases/latest",
        403,
        &[("x-ratelimit-remaining", "0")],
        br#"{"message":"API rate limit exceeded"}"#,
    );
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_rustpm"))
        .args(["check", "update"])
        .env("RUSTPM_UPDATE_API_BASE", &server.base)
        .env("RUSTPM_UPDATE_REPO", "test/repo")
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("rate limit"), "{stderr}");
}

#[tokio::test]
async fn cli_npm_managed_update_prints_command_without_touching_binary() {
    let server = FakeServer::start().await;
    let installed = package_version();
    let next = Version {
        patch: installed.patch + 1,
        ..installed.clone()
    };
    server.release(&format!("v{next}"), ASSET, b"unused", None);

    let dir = TempDir::new("cli-npm");
    let bin_dir = dir
        .path
        .join("node_modules")
        .join("rustpm-linux-x64")
        .join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let exe_name = if cfg!(windows) {
        "rustpm.exe"
    } else {
        "rustpm"
    };
    let exe: &Path = &bin_dir.join(exe_name);
    fs::copy(env!("CARGO_BIN_EXE_rustpm"), exe).unwrap();
    let before = fs::read(exe).unwrap();

    let output = tokio::process::Command::new(exe)
        .args(["update", "latest"])
        .env("RUSTPM_UPDATE_API_BASE", &server.base)
        .env("RUSTPM_UPDATE_REPO", "test/repo")
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), format!("npm install -g rustpm@{next}"));
    assert_eq!(fs::read(exe).unwrap(), before);
    assert!(!bin_dir.join(format!("{exe_name}.previous")).exists());
}
