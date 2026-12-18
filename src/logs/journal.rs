use anyhow::{bail, Context, Result};
use std::ffi::OsString;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use super::parse::{parse_journal_line, LogEntry};

#[derive(Clone, Debug)]
pub struct JournalOptions {
    pub lines: usize,
    pub since: Option<String>,
    pub err_only: bool,
    pub follow: bool,
}

impl Default for JournalOptions {
    fn default() -> Self {
        Self {
            lines: 100,
            since: None,
            err_only: false,
            follow: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Journal {
    program: OsString,
}

impl Default for Journal {
    fn default() -> Self {
        Self::new()
    }
}

impl Journal {
    pub fn new() -> Self {
        let program =
            std::env::var_os("JOURNALCTL").unwrap_or_else(|| OsString::from("journalctl"));
        Self { program }
    }

    fn command(&self, units: &[String], options: &JournalOptions) -> Command {
        let mut command = Command::new(&self.program);
        command.arg("--no-pager");
        for unit in units {
            command.arg("-u").arg(unit);
        }
        command
            .arg("-n")
            .arg(options.lines.to_string())
            .arg("-o")
            .arg("json");
        if options.err_only {
            command.arg("--priority=err");
        }
        if let Some(since) = &options.since {
            command.arg("--since").arg(normalize_since(since));
        }
        if options.follow {
            command.arg("-f");
        }
        command
    }

    pub async fn fetch(&self, units: &[String], options: &JournalOptions) -> Result<Vec<LogEntry>> {
        if units.is_empty() {
            bail!("no services selected for journal");
        }
        let output = self
            .command(units, options)
            .output()
            .await
            .with_context(|| format!("failed to execute {:?}", self.program))?;
        if !output.status.success() {
            bail!(
                "journalctl failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(parse_journal_line)
            .collect())
    }

    pub async fn follow<F>(
        &self,
        units: &[String],
        options: &JournalOptions,
        mut on_entry: F,
    ) -> Result<()>
    where
        F: FnMut(LogEntry),
    {
        if units.is_empty() {
            bail!("no services selected for journal");
        }
        let mut child = self
            .command(units, options)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("failed to execute {:?}", self.program))?;
        let stdout = child
            .stdout
            .take()
            .context("journalctl did not produce stdout")?;
        let mut lines = BufReader::new(stdout).lines();
        loop {
            tokio::select! {
                line = lines.next_line() => {
                    match line {
                        Ok(Some(line)) => {
                            if let Some(entry) = parse_journal_line(&line) {
                                on_entry(entry);
                            }
                        }
                        Ok(None) => {
                            let status = child.wait().await?;
                            anyhow::ensure!(status.success(), "journalctl exited with {status}");
                            return Ok(());
                        }
                        Err(err) => {
                            let _ = child.kill().await;
                            return Err(err).context("failed to read journalctl output");
                        }
                    }
                }
                _ = tokio::signal::ctrl_c() => {
                    break;
                }
            }
        }
        let _ = child.kill().await;
        Ok(())
    }
}

pub fn unit_names(names: &[String]) -> Vec<String> {
    names
        .iter()
        .map(|name| crate::systemd::unit_name(name))
        .collect()
}

/// journalctl accepts "1h" in many versions but older systemd releases are
/// happier with the long form. Normalize the common short forms.
fn normalize_since(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() < 2 || !trimmed.is_ascii() {
        return trimmed.to_string();
    }
    let (number, unit) = trimmed.split_at(trimmed.len() - 1);
    if number.is_empty() || !number.chars().all(|ch| ch.is_ascii_digit()) {
        return trimmed.to_string();
    }
    let unit = match unit {
        "s" => "seconds",
        "m" => "minutes",
        "h" => "hours",
        "d" => "days",
        "w" => "weeks",
        _ => return trimmed.to_string(),
    };
    format!("{number} {unit} ago")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_uses_argument_array() {
        let journal = Journal::new();
        let command = journal.command(
            &["rustpm-myapp.service".to_string()],
            &JournalOptions {
                lines: 25,
                since: Some("1h".to_string()),
                err_only: true,
                follow: false,
            },
        );
        let args: Vec<String> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"-u".to_string()));
        assert!(args.contains(&"rustpm-myapp.service".to_string()));
        assert!(args.contains(&"-n".to_string()));
        assert!(args.contains(&"25".to_string()));
        assert!(args.contains(&"--since".to_string()));
        assert!(args.contains(&"1 hours ago".to_string()));
        assert!(args.contains(&"--priority=err".to_string()));
        assert!(!args.contains(&"-f".to_string()));
    }

    #[test]
    fn normalizes_short_since_values() {
        assert_eq!(normalize_since("1h"), "1 hours ago");
        assert_eq!(normalize_since("15m"), "15 minutes ago");
        assert_eq!(normalize_since("2026-01-01"), "2026-01-01");
        assert_eq!(normalize_since("today"), "today");
    }
}
