use super::{Check, Finding, ServiceContext, Severity};
use std::fs;

pub struct ConfigSanityCheck;

impl Check for ConfigSanityCheck {
    fn name(&self) -> &'static str {
        "config"
    }

    fn run(&self, ctx: &ServiceContext) -> Vec<Finding> {
        let mut findings = Vec::new();

        let port_arg = ctx
            .config
            .port
            .map(|port| format!(" --port {port}"))
            .unwrap_or_default();
        if !ctx.unit_path.exists() {
            findings.push(Finding::new(
                Severity::Critical,
                format!("unit file {} is missing", ctx.unit_path.display()),
                format!(
                    "regenerate the unit with `sudo rustpm init --force --name {} --bin {}{}` and the service's original options",
                    ctx.config.name,
                    ctx.config.bin.display(),
                    port_arg
                ),
            ));
        } else if let Some(unit) = &ctx.unit_contents {
            for (directive, label) in [
                ("NoNewPrivileges=true", "NoNewPrivileges"),
                ("ProtectSystem=full", "ProtectSystem"),
                ("PrivateTmp=true", "PrivateTmp"),
                ("Restart=always", "Restart=always"),
            ] {
                if !unit.lines().any(|line| line.trim() == directive) {
                    findings.push(Finding::new(
                        Severity::Warn,
                        format!("unit file is missing {label}"),
                        format!(
                            "regenerate the unit with `sudo rustpm init --force --name {} --bin {}{}` and the service's original options",
                            ctx.config.name,
                            ctx.config.bin.display(),
                            port_arg
                        ),
                    ));
                }
            }
        }

        if !ctx.config.bin.exists() {
            findings.push(Finding::new(
                Severity::Critical,
                format!("binary {} does not exist", ctx.config.bin.display()),
                format!(
                    "deploy a build with `rustpm deploy {} --bin ./target/release/{}`",
                    ctx.config.name, ctx.config.name
                ),
            ));
        } else if !is_executable(&ctx.config.bin) {
            findings.push(Finding::new(
                Severity::Critical,
                format!("binary {} is not executable", ctx.config.bin.display()),
                format!("run `chmod +x {}`", ctx.config.bin.display()),
            ));
        }

        if let Some(env_file) = &ctx.config.env_file {
            if !env_file.exists() {
                findings.push(Finding::new(
                    Severity::Warn,
                    format!("environment file {} is missing", env_file.display()),
                    "create it or recreate the service with the correct --env-file",
                ));
            } else if env_is_group_or_world_accessible(env_file) {
                findings.push(Finding::new(
                    Severity::Warn,
                    format!(
                        "environment file {} is readable by group/others",
                        env_file.display()
                    ),
                    format!("run `sudo chmod 600 {}`", env_file.display()),
                ));
            }
        }

        findings
    }
}

#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &std::path::Path) -> bool {
    fs::metadata(path).is_ok()
}

#[cfg(unix)]
fn env_is_group_or_world_accessible(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|metadata| metadata.permissions().mode() & 0o077 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn env_is_group_or_world_accessible(_path: &std::path::Path) -> bool {
    false
}
