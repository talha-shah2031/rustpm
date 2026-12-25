use std::fmt::Write as _;
use std::path::Path;

use crate::config::{GlobalConfig, ServiceConfig};

/// Render a systemd unit for a managed service.
pub fn generate_unit(config: &ServiceConfig, global: &GlobalConfig, hardening: bool) -> String {
    let mut out = String::new();
    writeln!(out, "[Unit]").unwrap();
    writeln!(out, "Description=rustpm managed service: {}", config.name).unwrap();
    writeln!(out, "After=network.target").unwrap();
    writeln!(
        out,
        "StartLimitIntervalSec={}",
        global.start_limit_interval_secs
    )
    .unwrap();
    writeln!(out, "StartLimitBurst={}", global.start_limit_burst).unwrap();
    writeln!(out).unwrap();

    writeln!(out, "[Service]").unwrap();
    writeln!(out, "Type=exec").unwrap();
    if let Some(user) = &config.user {
        writeln!(out, "User={user}").unwrap();
    }
    let cwd = config.cwd.clone().unwrap_or_else(|| config.install_dir());
    writeln!(
        out,
        "WorkingDirectory={}",
        cwd.display().to_string().replace('%', "%%")
    )
    .unwrap();
    let executable = quote_value(&config.bin.display().to_string());
    if config.args.is_empty() {
        writeln!(out, "ExecStart={executable}").unwrap();
    } else {
        // The ':' prefix disables systemd environment substitution in literal argv.
        write!(out, "ExecStart=:{executable}").unwrap();
        for arg in &config.args {
            if arg == ";" {
                write!(out, " \\;").unwrap();
            } else {
                write!(out, " {}", quote_value(arg)).unwrap();
            }
        }
        writeln!(out).unwrap();
    }
    writeln!(out, "ExecReload=/bin/kill -HUP $MAINPID").unwrap();
    if let Some(env_file) = &config.env_file {
        writeln!(
            out,
            "EnvironmentFile={}",
            env_file.display().to_string().replace('%', "%%")
        )
        .unwrap();
    } else {
        writeln!(out, "EnvironmentFile=").unwrap();
    }
    writeln!(out, "Restart=always").unwrap();
    writeln!(out, "RestartSec=3").unwrap();
    writeln!(out, "KillSignal=SIGTERM").unwrap();
    writeln!(out, "TimeoutStopSec=30").unwrap();
    writeln!(out, "LimitNOFILE=65535").unwrap();

    if let Some(memory) = &config.limits.memory_max {
        writeln!(out, "MemoryMax={memory}").unwrap();
    }
    if let Some(cpu) = &config.limits.cpu_quota {
        writeln!(out, "CPUQuota={cpu}").unwrap();
    }

    if hardening {
        writeln!(out, "NoNewPrivileges=true").unwrap();
        writeln!(out, "ProtectSystem=full").unwrap();
        writeln!(out, "PrivateTmp=true").unwrap();
    }

    writeln!(out).unwrap();
    writeln!(out, "[Install]").unwrap();
    writeln!(out, "WantedBy=multi-user.target").unwrap();
    out
}

pub fn generate_agent_unit(exe: &Path, state_dir: &Path, interval: u64) -> String {
    let mut out = String::new();
    writeln!(out, "[Unit]").unwrap();
    writeln!(out, "Description=rustpm metrics agent").unwrap();
    writeln!(out, "After=network.target").unwrap();
    writeln!(out).unwrap();
    writeln!(out, "[Service]").unwrap();
    writeln!(out, "Type=exec").unwrap();
    writeln!(
        out,
        "ExecStart={} daemon --interval {interval}",
        quote_value(&exe.display().to_string())
    )
    .unwrap();
    writeln!(out, "Restart=always").unwrap();
    writeln!(out, "RestartSec=5").unwrap();
    writeln!(
        out,
        "Environment=RUSTPM_STATE_DIR={}",
        quote_value(&state_dir.display().to_string())
    )
    .unwrap();
    writeln!(out, "NoNewPrivileges=true").unwrap();
    writeln!(out, "ProtectSystem=full").unwrap();
    writeln!(out, "PrivateTmp=true").unwrap();
    writeln!(out).unwrap();
    writeln!(out, "[Install]").unwrap();
    writeln!(out, "WantedBy=multi-user.target").unwrap();
    out
}

/// systemd splits command lines itself. Quote arguments that contain spaces or
/// characters with special meaning, and escape quotes/backslashes.
fn quote_value(value: &str) -> String {
    let value = value.replace('%', "%%");
    if !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._:-%".contains(c))
    {
        return value;
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DeployConfig, HealthConfig, LimitsConfig};
    use std::path::PathBuf;

    fn config() -> ServiceConfig {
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
            limits: LimitsConfig {
                memory_max: Some("512M".to_string()),
                cpu_quota: Some("100%".to_string()),
            },
            deploy: DeployConfig::default(),
        }
    }

    #[test]
    fn generated_unit_contains_required_directives() {
        let unit = generate_unit(&config(), &GlobalConfig::default(), true);
        for expected in [
            "ExecStart=/opt/myapp/myapp",
            "EnvironmentFile=/opt/myapp/.env",
            "Restart=always",
            "RestartSec=3",
            "StartLimitIntervalSec=60",
            "StartLimitBurst=5",
            "LimitNOFILE=65535",
            "KillSignal=SIGTERM",
            "TimeoutStopSec=30",
            "After=network.target",
            "WantedBy=multi-user.target",
            "NoNewPrivileges=true",
            "ProtectSystem=full",
            "PrivateTmp=true",
            "MemoryMax=512M",
            "CPUQuota=100%",
            "User=ec2-user",
        ] {
            assert!(unit.contains(expected), "missing {expected} in:\n{unit}");
        }
    }

    #[test]
    fn hardening_can_be_disabled() {
        let unit = generate_unit(&config(), &GlobalConfig::default(), false);
        assert!(!unit.contains("NoNewPrivileges=true"));
        assert!(!unit.contains("ProtectSystem=full"));
        assert!(!unit.contains("PrivateTmp=true"));
    }

    #[test]
    fn paths_with_spaces_are_quoted() {
        let mut config = config();
        config.bin = PathBuf::from("/opt/my app/my app");
        let unit = generate_unit(&config, &GlobalConfig::default(), true);
        assert!(unit.contains("ExecStart=\"/opt/my app/my app\""));
    }

    #[test]
    fn start_limits_can_be_overridden_from_global_config() {
        let global = GlobalConfig {
            start_limit_interval_secs: 30,
            start_limit_burst: 3,
            ..GlobalConfig::default()
        };
        let unit = generate_unit(&config(), &global, true);
        assert!(unit.contains("[Unit]\n"));
        assert!(unit.contains("StartLimitIntervalSec=30\n"));
        assert!(unit.contains("StartLimitBurst=3\n"));
    }

    #[test]
    fn unit_preserves_literal_launch_arguments() {
        let mut config = config();
        config.cwd = Some(PathBuf::from("/srv/my app/%data"));
        config.args = ["--config", "a b", "$HOME/%i", "", ";", r#"a\b"c"#]
            .into_iter()
            .map(String::from)
            .collect();
        let unit = generate_unit(&config, &GlobalConfig::default(), true);
        assert!(unit.contains("WorkingDirectory=/srv/my app/%%data\n"));
        assert!(unit
            .contains(r#"ExecStart=:/opt/myapp/myapp --config "a b" "$HOME/%%i" "" \; "a\\b\"c""#));
    }

    #[test]
    fn agent_unit_uses_current_binary() {
        let unit = generate_agent_unit(
            Path::new("/usr/local/bin/rustpm"),
            Path::new("/var/lib/rustpm"),
            5,
        );
        assert!(unit.contains("ExecStart=/usr/local/bin/rustpm daemon --interval 5"));
        assert!(unit.contains("RUSTPM_STATE_DIR=/var/lib/rustpm"));
    }
}
