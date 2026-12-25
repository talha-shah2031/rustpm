use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::cli::Cli;

/// Filesystem locations used by rustpm. Injectable so tests never touch /etc.
#[derive(Clone, Debug)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub unit_dir: PathBuf,
    pub state_dir: PathBuf,
    pub systemctl: String,
}

impl Paths {
    pub fn from_cli(cli: &Cli) -> Self {
        Self {
            config_dir: cli
                .config_dir
                .clone()
                .unwrap_or_else(|| PathBuf::from("/etc/rustpm")),
            unit_dir: cli
                .unit_dir
                .clone()
                .unwrap_or_else(|| PathBuf::from("/etc/systemd/system")),
            state_dir: cli
                .state_dir
                .clone()
                .unwrap_or_else(|| PathBuf::from("/var/lib/rustpm")),
            systemctl: cli.systemctl.clone(),
        }
    }

    pub fn for_root(root: &Path) -> Self {
        Self {
            config_dir: root.join("etc/rustpm"),
            unit_dir: root.join("etc/systemd/system"),
            state_dir: root.join("var/lib/rustpm"),
            systemctl: "systemctl".to_string(),
        }
    }

    pub fn service_config(&self, name: &str) -> PathBuf {
        self.config_dir.join(format!("{name}.toml"))
    }

    pub fn global_config(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn unit_file(&self, name: &str) -> PathBuf {
        self.unit_dir.join(format!("rustpm-{name}.service"))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GlobalConfig {
    #[serde(default)]
    pub default_user: Option<String>,
    #[serde(default = "default_true")]
    pub hardening: bool,
    #[serde(default = "default_health_path")]
    pub health_path: String,
    #[serde(default = "default_health_timeout")]
    pub health_timeout_secs: u64,
    #[serde(default = "default_interval")]
    pub sample_interval_secs: u64,
    /// systemd StartLimitIntervalSec (seconds) for managed units.
    #[serde(default = "default_start_limit_interval")]
    pub start_limit_interval_secs: u64,
    /// systemd StartLimitBurst for managed units.
    #[serde(default = "default_start_limit_burst")]
    pub start_limit_burst: u32,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            default_user: None,
            hardening: true,
            health_path: default_health_path(),
            health_timeout_secs: default_health_timeout(),
            sample_interval_secs: default_interval(),
            start_limit_interval_secs: default_start_limit_interval(),
            start_limit_burst: default_start_limit_burst(),
        }
    }
}

fn default_start_limit_interval() -> u64 {
    60
}

fn default_start_limit_burst() -> u32 {
    5
}

fn default_true() -> bool {
    true
}

fn default_health_path() -> String {
    "/health".to_string()
}

fn default_health_timeout() -> u64 {
    30
}

fn default_interval() -> u64 {
    5
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ServiceConfig {
    pub name: String,
    pub bin: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default)]
    pub install_dir: PathBuf,
    #[serde(default)]
    pub env_file: Option<PathBuf>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default)]
    pub health: HealthConfig,
    #[serde(default)]
    pub limits: LimitsConfig,
    #[serde(default)]
    pub deploy: DeployConfig,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum HealthKind {
    #[default]
    Http,
    Tcp,
    None,
}

impl HealthKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Tcp => "tcp",
            Self::None => "none",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HealthConfig {
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<HealthKind>,
    #[serde(default = "default_health_path")]
    pub path: String,
    #[serde(default = "default_expected_status")]
    pub expected_status: u16,
    #[serde(default = "default_health_timeout")]
    pub timeout_secs: u64,
    #[serde(default = "default_health_interval")]
    pub interval_ms: u64,
}

fn default_expected_status() -> u16 {
    200
}

fn default_health_interval() -> u64 {
    500
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            kind: None,
            path: default_health_path(),
            expected_status: default_expected_status(),
            timeout_secs: default_health_timeout(),
            interval_ms: default_health_interval(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct LimitsConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_max: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_quota: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct DeployConfig {
    /// Arguments used by `rustpm deploy --verify`. Defaults to ["--version"].
    #[serde(default)]
    pub verify_args: Vec<String>,
}

impl ServiceConfig {
    pub fn install_dir(&self) -> PathBuf {
        if self.install_dir.as_os_str().is_empty() {
            self.bin
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."))
        } else {
            self.install_dir.clone()
        }
    }

    pub fn health_kind(&self) -> HealthKind {
        match self.health.kind {
            Some(kind) => kind,
            None if self.port.is_some() => HealthKind::Http,
            None => HealthKind::None,
        }
    }

    pub fn health_check_enabled(&self) -> bool {
        self.port.is_some() && self.health_kind() != HealthKind::None
    }

    pub fn health_url(&self) -> Option<String> {
        (self.health_kind() == HealthKind::Http)
            .then(|| {
                self.port
                    .map(|port| format!("http://127.0.0.1:{}{}", port, self.health.path))
            })
            .flatten()
    }

    pub fn validate(&self) -> Result<()> {
        validate_service_name(&self.name)?;
        if matches!(self.name.as_str(), "all" | "agent" | "config") {
            bail!("'{}' is reserved by rustpm", self.name);
        }
        for path in [&self.bin, &self.install_dir]
            .into_iter()
            .chain(self.env_file.iter())
            .chain(self.cwd.iter())
        {
            if !path.to_str().is_some_and(|text| {
                !text.chars().any(char::is_control)
                    && text.trim_end() == text
                    && !text.ends_with('\\')
            }) {
                bail!("unit paths must be UTF-8 without control characters, trailing whitespace, or a trailing backslash");
            }
        }
        if !self.bin.is_absolute() {
            bail!("bin must be an absolute path, got {}", self.bin.display());
        }
        if !self.install_dir().is_absolute() {
            bail!(
                "install_dir must be an absolute path, got {}",
                self.install_dir().display()
            );
        }
        if self.cwd.as_ref().is_some_and(|cwd| !cwd.is_absolute()) {
            bail!("cwd must be an absolute path");
        }
        if self
            .args
            .iter()
            .any(|arg| arg.chars().any(char::is_control))
        {
            bail!("launch arguments must not contain control characters");
        }
        if let Some(env_file) = &self.env_file {
            if !env_file.is_absolute() {
                bail!(
                    "env_file must be an absolute path, got {}",
                    env_file.display()
                );
            }
        }
        if let Some(user) = &self.user {
            if user.is_empty()
                || !user
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
            {
                bail!("user must be a Unix user name or numeric uid");
            }
        }
        if self.port == Some(0) {
            bail!("port must be between 1 and 65535");
        }
        match (self.health.kind, self.port) {
            (Some(HealthKind::Http), None) => {
                bail!("health.type = \"http\" requires a port");
            }
            (Some(HealthKind::Tcp), None) => {
                bail!("health.type = \"tcp\" requires an explicit port");
            }
            _ => {}
        }
        if self.health.path.is_empty() || !self.health.path.starts_with('/') {
            bail!("health.path must start with '/'");
        }
        if !(100..=599).contains(&self.health.expected_status) {
            bail!("health.expected_status must be an HTTP status code");
        }
        if self.health.timeout_secs == 0 {
            bail!("health.timeout_secs must be greater than zero");
        }
        if self.health.interval_ms == 0 {
            bail!("health.interval_ms must be greater than zero");
        }
        if let Some(memory) = &self.limits.memory_max {
            validate_memory_limit(memory)?;
        }
        if let Some(cpu) = &self.limits.cpu_quota {
            validate_cpu_quota(cpu)?;
        }
        Ok(())
    }
}

pub fn validate_service_name(name: &str) -> Result<()> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        bail!("service name must be 1-32 characters");
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        bail!("service name must start with a lowercase letter or digit");
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        bail!("service name may only contain lowercase letters, digits, '-' and '_'");
    }
    Ok(())
}

pub fn validate_memory_limit(value: &str) -> Result<()> {
    let trimmed = value.trim();
    let (number, suffix) = match trimmed.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((idx, _)) => trimmed.split_at(idx),
        None => (trimmed, ""),
    };
    if number.is_empty() || number.parse::<u64>().is_err() {
        bail!("memory_limit must look like 512M or 1G");
    }
    if !matches!(suffix, "" | "K" | "M" | "G" | "T" | "k" | "m" | "g" | "t") {
        bail!("memory_limit suffix must be K, M, G, or T");
    }
    Ok(())
}

pub fn validate_cpu_quota(value: &str) -> Result<()> {
    let trimmed = value.trim();
    let Some(number) = trimmed.strip_suffix('%') else {
        bail!("cpu_quota must be a percentage such as 100%");
    };
    let parsed = number
        .parse::<f64>()
        .with_context(|| format!("invalid cpu quota '{value}'"))?;
    if !parsed.is_finite() || parsed <= 0.0 {
        bail!("cpu_quota must be greater than zero");
    }
    Ok(())
}

pub fn load_global(paths: &Paths) -> Result<GlobalConfig> {
    let path = paths.global_config();
    if !path.exists() {
        return Ok(GlobalConfig::default());
    }
    let contents =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    let config: GlobalConfig =
        toml::from_str(&contents).with_context(|| format!("failed to parse {}", path.display()))?;
    if config.health_timeout_secs == 0 {
        bail!(
            "health_timeout_secs in {} must be greater than zero",
            path.display()
        );
    }
    if config.sample_interval_secs == 0 {
        bail!(
            "sample_interval_secs in {} must be greater than zero",
            path.display()
        );
    }
    if config.start_limit_interval_secs == 0 {
        bail!(
            "start_limit_interval_secs in {} must be greater than zero",
            path.display()
        );
    }
    if config.start_limit_burst == 0 {
        bail!(
            "start_limit_burst in {} must be greater than zero",
            path.display()
        );
    }
    Ok(config)
}

pub fn load_service(paths: &Paths, name: &str) -> Result<ServiceConfig> {
    validate_service_name(name)?;
    let path = paths.service_config(name);
    let contents = fs::read_to_string(&path).with_context(|| {
        format!(
            "no rustpm service named '{name}' (expected {})",
            path.display()
        )
    })?;
    let config: ServiceConfig =
        toml::from_str(&contents).with_context(|| format!("failed to parse {}", path.display()))?;
    if config.name != name {
        bail!(
            "service file {} contains name '{}', expected '{}'",
            path.display(),
            config.name,
            name
        );
    }
    config.validate()?;
    Ok(config)
}

pub fn load_all(paths: &Paths) -> Result<Vec<ServiceConfig>> {
    if !paths.config_dir.exists() {
        return Ok(Vec::new());
    }
    let mut configs = Vec::new();
    for entry in fs::read_dir(&paths.config_dir)
        .with_context(|| format!("failed to read {}", paths.config_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("toml") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem == "config" || stem == "agent" {
            continue;
        }
        configs.push(load_service(paths, stem)?);
    }
    configs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(configs)
}

pub fn save_service(paths: &Paths, config: &ServiceConfig) -> Result<()> {
    config.validate()?;
    fs::create_dir_all(&paths.config_dir)
        .with_context(|| format!("failed to create {}", paths.config_dir.display()))?;
    let path = paths.service_config(&config.name);
    let contents = toml::to_string_pretty(config)?;
    write_atomic(&path, contents.as_bytes())?;
    Ok(())
}

fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("rustpm"),
        std::process::id()
    ));
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o644);
        }
        let mut file = options
            .open(&tmp)
            .with_context(|| format!("failed to create {}", tmp.display()))?;
        file.write_all(contents)?;
        file.sync_all()?;
    }
    #[cfg(windows)]
    {
        if path.exists() {
            fs::remove_file(path)?;
        }
    }
    fs::rename(&tmp, path).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

pub fn resolve_selector(paths: &Paths, selector: &str) -> Result<Vec<ServiceConfig>> {
    if selector == "all" {
        let configs = load_all(paths)?;
        if configs.is_empty() {
            bail!(
                "no managed services found in {}",
                paths.config_dir.display()
            );
        }
        return Ok(configs);
    }

    validate_service_name(selector)?;
    if paths.service_config(selector).exists() {
        return Ok(vec![load_service(paths, selector)?]);
    }
    if let Ok(index) = selector.parse::<usize>() {
        let configs = load_all(paths)?;
        if let Some(config) = configs.get(index) {
            return Ok(vec![config.clone()]);
        }
        if configs.is_empty() {
            bail!(
                "no managed services found in {}",
                paths.config_dir.display()
            );
        }
        bail!(
            "no service with id {index}; run `rustpm list` to see ids (0-{})",
            configs.len() - 1
        );
    }

    validate_service_name(selector)?;
    Ok(vec![load_service(paths, selector)?])
}

pub fn resolve_one(paths: &Paths, selector: &str) -> Result<ServiceConfig> {
    if selector == "all" {
        bail!("this command requires one service, not 'all'");
    }
    let mut configs = resolve_selector(paths, selector)?;
    Ok(configs.remove(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ServiceConfig {
        ServiceConfig {
            name: "myapp".to_string(),
            bin: PathBuf::from("/opt/myapp/myapp"),
            cwd: None,
            args: Vec::new(),
            install_dir: PathBuf::from("/opt/myapp"),
            env_file: Some(PathBuf::from("/opt/myapp/.env")),
            user: Some("ec2-user".to_string()),
            port: Some(3000),
            health: HealthConfig::default(),
            limits: LimitsConfig::default(),
            deploy: DeployConfig::default(),
        }
    }

    #[test]
    fn validates_service_names() {
        for valid in [
            "a",
            "myapp",
            "worker-1",
            "a_b",
            "0",
            "a".repeat(32).as_str(),
        ] {
            assert!(validate_service_name(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "",
            "MyApp",
            "-app",
            "_app",
            "a.b",
            "a b",
            "a".repeat(33).as_str(),
        ] {
            assert!(validate_service_name(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn rejects_relative_paths_and_bad_ports() {
        let mut config = sample();
        config.bin = PathBuf::from("myapp");
        assert!(config.validate().is_err());

        let mut config = sample();
        config.port = Some(0);
        assert!(config.validate().is_err());
    }

    #[test]
    fn validates_limits() {
        for value in ["512M", "1G", "1024", "2T"] {
            assert!(validate_memory_limit(value).is_ok(), "{value}");
        }
        for value in ["", "M", "512X", "abc"] {
            assert!(validate_memory_limit(value).is_err(), "{value}");
        }
        for value in ["100%", "25.5%"] {
            assert!(validate_cpu_quota(value).is_ok(), "{value}");
        }
        for value in ["", "100", "abc%", "0%"] {
            assert!(validate_cpu_quota(value).is_err(), "{value}");
        }
    }

    #[test]
    fn config_round_trips() {
        let config = sample();
        let text = toml::to_string_pretty(&config).unwrap();
        let parsed: ServiceConfig = toml::from_str(&text).unwrap();
        assert_eq!(parsed.name, "myapp");
        assert_eq!(parsed.port, Some(3000));
        assert_eq!(parsed.health.path, "/health");
    }

    #[test]
    fn missing_port_stays_missing_and_is_not_serialized() {
        let mut config = sample();
        config.port = None;
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(!text.contains("port ="));
        let parsed: ServiceConfig = toml::from_str(&text).unwrap();
        assert_eq!(parsed.port, None);
        assert_eq!(parsed.health_url(), None);
    }

    #[test]
    fn parses_health_types_and_requires_port_for_active_probes() {
        let dir = std::path::absolute(std::env::temp_dir().join("rustpm-health-test")).unwrap();
        let base = format!(
            "name = \"myapp\"\nbin = {:?}\n",
            dir.join("myapp").to_string_lossy()
        );
        let mut default_without_port: ServiceConfig = toml::from_str(&base).unwrap();
        default_without_port.install_dir = dir.clone();
        assert_eq!(default_without_port.health_kind(), HealthKind::None);
        assert!(!default_without_port.health_check_enabled());
        assert!(default_without_port.validate().is_ok());

        let mut tcp_without_port: ServiceConfig =
            toml::from_str(&format!("{base}\n[health]\ntype = \"tcp\"\n")).unwrap();
        tcp_without_port.install_dir = dir.clone();
        assert!(tcp_without_port
            .validate()
            .unwrap_err()
            .to_string()
            .contains("requires an explicit port"));

        let mut http_without_port: ServiceConfig =
            toml::from_str(&format!("{base}\n[health]\ntype = \"http\"\n")).unwrap();
        http_without_port.install_dir = dir.clone();
        assert!(http_without_port
            .validate()
            .unwrap_err()
            .to_string()
            .contains("requires a port"));

        let mut none_with_port: ServiceConfig =
            toml::from_str(&format!("{base}port = 4100\n[health]\ntype = \"none\"\n")).unwrap();
        none_with_port.install_dir = dir.clone();
        assert_eq!(none_with_port.health_kind(), HealthKind::None);
        assert!(!none_with_port.health_check_enabled());
        assert_eq!(none_with_port.health_url(), None);
        assert!(none_with_port.validate().is_ok());

        let mut tcp_with_port: ServiceConfig =
            toml::from_str(&format!("{base}port = 4100\n[health]\ntype = \"tcp\"\n")).unwrap();
        tcp_with_port.install_dir = dir.clone();
        assert_eq!(tcp_with_port.health_kind(), HealthKind::Tcp);
        assert!(tcp_with_port.health_check_enabled());
        assert_eq!(tcp_with_port.health_url(), None);
        assert!(tcp_with_port.validate().is_ok());

        let mut legacy_http: ServiceConfig =
            toml::from_str(&format!("{base}port = 4100\n")).unwrap();
        legacy_http.install_dir = dir;
        assert_eq!(legacy_http.health_kind(), HealthKind::Http);
        assert_eq!(
            legacy_http.health_url().as_deref(),
            Some("http://127.0.0.1:4100/health")
        );
        assert!(legacy_http.validate().is_ok());
    }

    #[test]
    fn existing_explicit_port_is_preserved() {
        let text = r#"
name = "myapp"
bin = "/opt/myapp/myapp"
port = 3000
"#;
        let parsed: ServiceConfig = toml::from_str(text).unwrap();
        assert_eq!(parsed.port, Some(3000));
        assert_eq!(
            parsed.health_url().as_deref(),
            Some("http://127.0.0.1:3000/health")
        );
    }

    #[test]
    fn global_start_limits_have_defaults_and_reject_zero() {
        let root = std::env::temp_dir().join(format!(
            "rustpm-global-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = Paths::for_root(&root);
        fs::create_dir_all(&paths.config_dir).unwrap();
        let defaults = load_global(&paths).unwrap();
        assert_eq!(defaults.start_limit_interval_secs, 60);
        assert_eq!(defaults.start_limit_burst, 5);

        fs::write(
            paths.global_config(),
            "start_limit_interval_secs = 0\nstart_limit_burst = 5\n",
        )
        .unwrap();
        assert!(load_global(&paths)
            .unwrap_err()
            .to_string()
            .contains("start_limit_interval_secs"));

        fs::write(
            paths.global_config(),
            "start_limit_interval_secs = 30\nstart_limit_burst = 0\n",
        )
        .unwrap();
        assert!(load_global(&paths)
            .unwrap_err()
            .to_string()
            .contains("start_limit_burst"));

        fs::write(
            paths.global_config(),
            "start_limit_interval_secs = 30\nstart_limit_burst = 3\n",
        )
        .unwrap();
        let custom = load_global(&paths).unwrap();
        assert_eq!(custom.start_limit_interval_secs, 30);
        assert_eq!(custom.start_limit_burst, 3);

        fs::remove_dir_all(&root).unwrap();
    }
}
