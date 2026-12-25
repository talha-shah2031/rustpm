use anyhow::{anyhow, bail, Context, Result};
use std::ffi::OsString;
use std::process::Command;

use super::{unit_name, BoxFuture, SystemdBackend, UnitStatus};

const SHOW_PROPERTIES: &str = "LoadState,ActiveState,SubState,UnitFileState,MainPID,NRestarts,\
 ActiveEnterTimestampMonotonic,ControlGroup,ExecMainStatus,ExecMainCode,Result,LimitNOFILE,LimitNOFILESoft";

#[derive(Clone, Debug)]
pub struct ShellBackend {
    systemctl: OsString,
}

impl ShellBackend {
    pub fn new(systemctl: &str) -> Self {
        Self {
            systemctl: OsString::from(systemctl),
        }
    }

    fn status_blocking(&self, name: &str) -> Result<UnitStatus> {
        let unit = unit_name(name);
        let output = Command::new(&self.systemctl)
            .arg("show")
            .arg("--no-pager")
            .arg(format!("--property={SHOW_PROPERTIES}"))
            .arg(&unit)
            .output()
            .with_context(|| format!("failed to execute {:?}", self.systemctl))?;
        if !output.status.success() {
            bail!(
                "systemctl show {unit} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let mut status = parse_show_output(name, &String::from_utf8_lossy(&output.stdout));
        if status.unit.is_empty() {
            status.unit = unit;
        }
        Ok(status)
    }

    fn run_control(&self, verb: &str, name: &str) -> Result<()> {
        let unit = unit_name(name);
        let output = Command::new(&self.systemctl)
            .arg(verb)
            .arg(&unit)
            .output()
            .with_context(|| format!("failed to execute {:?}", self.systemctl))?;
        if !output.status.success() {
            bail!(
                "systemctl {verb} {unit} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    }

    fn run_control_no_unit(&self, verbs: &[&str]) -> Result<()> {
        let output = Command::new(&self.systemctl)
            .args(verbs)
            .output()
            .with_context(|| format!("failed to execute {:?}", self.systemctl))?;
        if !output.status.success() {
            bail!(
                "systemctl {} failed: {}",
                verbs.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    }

    fn environment_blocking(&self, name: &str) -> Result<Vec<(String, String)>> {
        let unit = unit_name(name);
        let output = Command::new(&self.systemctl)
            .arg("show")
            .arg("--no-pager")
            .arg("--property=Environment")
            .arg("--value")
            .arg(&unit)
            .output()
            .with_context(|| format!("failed to execute {:?}", self.systemctl))?;
        if !output.status.success() {
            bail!(
                "systemctl show {unit} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let raw = String::from_utf8_lossy(&output.stdout);
        Ok(parse_environment(raw.trim()))
    }
}

macro_rules! control_method {
    ($name:ident, $verb:literal) => {
        fn $name<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                let this = self.clone();
                let name = name.to_string();
                tokio::task::spawn_blocking(move || this.run_control($verb, &name))
                    .await
                    .map_err(|err| anyhow!("systemctl task failed: {err}"))?
            })
        }
    };
}

impl SystemdBackend for ShellBackend {
    fn status<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<UnitStatus>> {
        Box::pin(async move {
            let this = self.clone();
            let name = name.to_string();
            tokio::task::spawn_blocking(move || this.status_blocking(&name))
                .await
                .map_err(|err| anyhow!("systemctl task failed: {err}"))?
        })
    }

    control_method!(start, "start");
    control_method!(stop, "stop");
    control_method!(restart, "restart");
    control_method!(reset_failed, "reset-failed");
    control_method!(reload, "reload");
    control_method!(enable, "enable");
    control_method!(disable, "disable");

    fn daemon_reload<'a>(&'a self) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let this = self.clone();
            tokio::task::spawn_blocking(move || this.run_control_no_unit(&["daemon-reload"]))
                .await
                .map_err(|err| anyhow!("systemctl task failed: {err}"))?
        })
    }

    fn environment<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Vec<(String, String)>>> {
        Box::pin(async move {
            let this = self.clone();
            let name = name.to_string();
            tokio::task::spawn_blocking(move || this.environment_blocking(&name))
                .await
                .map_err(|err| anyhow!("systemctl task failed: {err}"))?
        })
    }
}

fn parse_show_output(name: &str, output: &str) -> UnitStatus {
    let mut status = UnitStatus {
        name: name.to_string(),
        unit: unit_name(name),
        load_state: "not-found".to_string(),
        active_state: "inactive".to_string(),
        sub_state: "dead".to_string(),
        ..UnitStatus::default()
    };
    for line in output.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "LoadState" => status.load_state = value.to_string(),
            "ActiveState" => status.active_state = value.to_string(),
            "SubState" => status.sub_state = value.to_string(),
            "UnitFileState" => status.unit_file_state = (!value.is_empty()).then(|| value.into()),
            "MainPID" => status.main_pid = parse_pid(value),
            "NRestarts" => status.n_restarts = value.parse().unwrap_or(0),
            "ActiveEnterTimestampMonotonic" => {
                status.active_enter_monotonic_us = value.parse().ok().filter(|v| *v > 0)
            }
            "ControlGroup" => {
                status.control_group =
                    (!value.is_empty() && value != "/").then(|| value.to_string())
            }
            "ExecMainStatus" => status.exec_main_status = value.parse().ok(),
            "ExecMainCode" => status.exec_main_code = value.parse().ok(),
            "Result" => status.result = (!value.is_empty()).then(|| value.to_string()),
            "LimitNOFILE" if status.limit_no_file.is_none() => {
                status.limit_no_file = parse_limit(value)
            }
            "LimitNOFILESoft" => status.limit_no_file = parse_limit(value),
            _ => {}
        }
    }
    status
}

fn parse_pid(value: &str) -> Option<u32> {
    value.parse::<u32>().ok().filter(|pid| *pid > 0)
}

fn parse_limit(value: &str) -> Option<u64> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed == "infinity" {
        return None;
    }
    trimmed
        .split(':')
        .next()
        .and_then(|soft| soft.parse::<u64>().ok())
}

/// Parse the value of systemd's Environment property into key/value pairs.
pub fn parse_environment(value: &str) -> Vec<(String, String)> {
    split_shell_words(value)
        .into_iter()
        .filter_map(|word| {
            let (key, value) = word.split_once('=')?;
            Some((key.to_string(), value.to_string()))
        })
        .collect()
}

fn split_shell_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut quote: Option<char> = None;
    let mut has_content = false;

    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(q), c) if c == q => {
                quote = None;
            }
            (Some('\''), c) => current.push(c),
            (Some(_), '\\') => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            (Some(_), c) => current.push(c),
            (None, '\'') | (None, '"') => {
                quote = Some(ch);
                has_content = true;
            }
            (None, '\\') => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                has_content = true;
            }
            (None, c) if c.is_whitespace() => {
                if has_content || !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                    has_content = false;
                }
            }
            (None, c) => {
                current.push(c);
                has_content = true;
            }
        }
    }
    if has_content || !current.is_empty() {
        words.push(current);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::systemd::ServiceState;

    #[test]
    fn parses_systemctl_show() {
        let output = "\
LoadState=loaded
ActiveState=failed
SubState=failed
MainPID=0
NRestarts=12
ActiveEnterTimestampMonotonic=123456
ControlGroup=/system.slice/rustpm-myapp.service
ExecMainStatus=1
ExecMainCode=1
Result=exit-code
LimitNOFILE=65535
";
        let status = parse_show_output("myapp", output);
        assert_eq!(status.load_state, "loaded");
        assert_eq!(status.state(), ServiceState::Errored);
        assert_eq!(status.main_pid, None);
        assert_eq!(status.n_restarts, 12);
        assert_eq!(status.active_enter_monotonic_us, Some(123456));
        assert_eq!(status.limit_no_file, Some(65535));
        assert_eq!(status.result.as_deref(), Some("exit-code"));
    }

    #[test]
    fn parses_missing_unit() {
        let status = parse_show_output("gone", "LoadState=not-found\nActiveState=inactive\n");
        assert_eq!(status.load_state, "not-found");
        assert_eq!(status.state(), ServiceState::Stopped);
    }

    #[test]
    fn parses_environment_with_quotes() {
        let got = parse_environment(
            "RUST_LOG=info APP_ENV=production GREETING=\"hello world\" PATH=/usr/bin:/bin",
        );
        assert_eq!(got.len(), 4);
        assert_eq!(got[1], ("APP_ENV".to_string(), "production".to_string()));
        assert_eq!(got[2], ("GREETING".to_string(), "hello world".to_string()));
    }

    #[test]
    fn splits_escaped_spaces() {
        assert_eq!(
            split_shell_words("A=hello\\ world B=\"x y\""),
            vec!["A=hello world".to_string(), "B=x y".to_string()]
        );
    }
}
