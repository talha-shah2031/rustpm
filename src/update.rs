use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::cmp::Ordering;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub const DEFAULT_REPO: &str = "talha-shah2031/rustpm";

/// GitHub API endpoints used for release lookups (overridable in tests).
#[derive(Clone, Debug)]
pub struct UpdateEndpoints {
    pub api_base: String,
    pub repo: String,
}

impl UpdateEndpoints {
    pub fn github() -> Self {
        let api_base = std::env::var("RUSTPM_UPDATE_API_BASE")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "https://api.github.com".to_string());
        let repo = std::env::var("RUSTPM_UPDATE_REPO")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_REPO.to_string());
        Self {
            api_base: api_base.trim_end_matches('/').to_string(),
            repo: repo.trim_matches('/').to_string(),
        }
    }

    pub fn new(api_base: impl Into<String>, repo: impl Into<String>) -> Self {
        Self {
            api_base: api_base.into().trim_end_matches('/').to_string(),
            repo: repo.into().trim_matches('/').to_string(),
        }
    }
}

/// A parsed release version (MAJOR.MINOR.PATCH with optional `-prerelease`).
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

impl Version {
    /// Parse `0.1.4`, `v0.1.4`, `0.1.4-rc.1`, etc.
    pub fn parse(input: &str) -> Result<Self> {
        let trimmed = input.trim();
        let without_prefix = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let invalid = || {
            anyhow!(
                "invalid version '{input}': expected MAJOR.MINOR.PATCH (for example 0.1.4 or v0.1.4)"
            )
        };
        if without_prefix.is_empty() {
            return Err(invalid());
        }
        let without_build = without_prefix.split('+').next().unwrap_or_default();
        let (core, prerelease) = match without_build.split_once('-') {
            Some((core, pre)) => {
                if pre.is_empty() {
                    return Err(invalid());
                }
                (core, Some(pre.to_string()))
            }
            None => (without_build, None),
        };
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() != 3 {
            return Err(invalid());
        }
        let mut numbers = [0u64; 3];
        for (slot, part) in numbers.iter_mut().zip(parts) {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(invalid());
            }
            *slot = part.parse::<u64>().map_err(|_| invalid())?;
        }
        Ok(Self {
            major: numbers[0],
            minor: numbers[1],
            patch: numbers[2],
            prerelease,
        })
    }

    /// Parse a user-supplied target. Returns `None` for `latest`.
    pub fn parse_target(target: &str) -> Result<Option<Self>> {
        if target.trim().eq_ignore_ascii_case("latest") {
            return Ok(None);
        }
        Ok(Some(Self::parse(target)?))
    }
}

impl std::str::FromStr for Version {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        Self::parse(value)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(prerelease) = &self.prerelease {
            write!(f, "-{prerelease}")?;
        }
        Ok(())
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut left = a.split('.');
    let mut right = b.split('.');
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let ordering = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
}

#[derive(Clone, Debug)]
pub struct Release {
    pub tag_name: String,
    pub version: Version,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Debug, Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
}

/// Result of `rustpm check update`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateCheck {
    pub installed: Version,
    pub latest: Version,
    pub latest_tag: String,
    pub update_available: bool,
}

/// What `rustpm update` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    AlreadyUpToDate,
    Updated,
    Downgraded,
    NpmManaged,
}

#[derive(Clone, Debug)]
pub struct UpdateOutcome {
    pub status: UpdateStatus,
    pub installed: Version,
    pub target: Version,
    pub message: String,
    pub backup: Option<PathBuf>,
    pub npm_command: Option<String>,
}

pub struct UpdateRequest<'a> {
    /// `latest`, `0.1.4`, or `v0.1.4`.
    pub target: &'a str,
    pub installed: &'a Version,
    pub current_exe: &'a Path,
    /// CPU architecture component of the release asset name (`x86_64`/`aarch64`).
    pub arch: &'a str,
    pub endpoints: &'a UpdateEndpoints,
}

fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(format!("rustpm/{}", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(60))
        .build()
        .context("failed to build HTTP client")
}

fn authorize(request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    match std::env::var("GITHUB_TOKEN") {
        Ok(token) if !token.trim().is_empty() => request.bearer_auth(token.trim()),
        _ => request,
    }
}

async fn fetch_release(
    client: &reqwest::Client,
    endpoints: &UpdateEndpoints,
    requested: Option<&Version>,
) -> Result<Release> {
    let url = match requested {
        Some(version) => format!(
            "{}/repos/{}/releases/tags/v{}",
            endpoints.api_base, endpoints.repo, version
        ),
        None => format!(
            "{}/repos/{}/releases/latest",
            endpoints.api_base, endpoints.repo
        ),
    };
    let response = authorize(client.get(&url))
        .send()
        .await
        .map_err(|err| anyhow!("network error while contacting GitHub API at {url}: {err}"))?;
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.text().await.map_err(|err| {
        anyhow!("network error while reading GitHub API response from {url}: {err}")
    })?;

    if status.as_u16() == 404 {
        if let Some(version) = requested {
            bail!(
                "unknown version {version}: release v{version} was not found in {}",
                endpoints.repo
            );
        }
        bail!(
            "no published releases found for {} (HTTP 404 from {url})",
            endpoints.repo
        );
    }
    if !status.is_success() {
        return Err(github_api_error(status.as_u16(), &headers, &body, &url));
    }

    let parsed: ApiRelease = serde_json::from_str(&body)
        .map_err(|err| anyhow!("invalid release data from GitHub API at {url}: {err}"))?;
    let version = Version::parse(&parsed.tag_name).map_err(|err| {
        anyhow!(
            "release tag '{}' from GitHub is not a supported version: {err}",
            parsed.tag_name
        )
    })?;
    let assets = parsed
        .assets
        .into_iter()
        .map(|asset| ReleaseAsset {
            name: asset.name,
            download_url: asset.browser_download_url,
        })
        .collect();
    Ok(Release {
        tag_name: parsed.tag_name,
        version,
        assets,
    })
}

fn github_api_error(
    status: u16,
    headers: &reqwest::header::HeaderMap,
    body: &str,
    url: &str,
) -> anyhow::Error {
    let remaining = headers
        .get("x-ratelimit-remaining")
        .and_then(|value| value.to_str().ok());
    let lowered = body.to_ascii_lowercase();
    if status == 429 || remaining == Some("0") || lowered.contains("rate limit") {
        return anyhow!(
            "GitHub API rate limit exceeded while requesting {url}; try again later or set GITHUB_TOKEN"
        );
    }
    let snippet: String = body.trim().chars().take(200).collect();
    if snippet.is_empty() {
        anyhow!("GitHub API request failed with HTTP {status} for {url}")
    } else {
        anyhow!("GitHub API request failed with HTTP {status} for {url}: {snippet}")
    }
}

/// Check the latest GitHub release without changing anything or requiring root.
pub async fn check_update(installed: &Version, endpoints: &UpdateEndpoints) -> Result<UpdateCheck> {
    let client = http_client()?;
    let release = fetch_release(&client, endpoints, None).await?;
    Ok(UpdateCheck {
        installed: installed.clone(),
        latest: release.version.clone(),
        latest_tag: release.tag_name,
        update_available: release.version > *installed,
    })
}

/// Whether the executable path belongs to an npm-managed installation.
pub fn is_npm_managed_path(path: &Path) -> bool {
    let candidate = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    candidate.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|part| part == "node_modules")
    })
}

fn asset_arch(arch: &str) -> Result<&'static str> {
    match arch {
        "x86_64" | "amd64" => Ok("x86_64"),
        "aarch64" | "arm64" => Ok("aarch64"),
        other => bail!("unsupported CPU architecture for self-update: {other}"),
    }
}

async fn download(client: &reqwest::Client, url: &str, label: &str) -> Result<Vec<u8>> {
    let response = authorize(client.get(url))
        .send()
        .await
        .map_err(|err| anyhow!("network error while downloading {label} from {url}: {err}"))?;
    let status = response.status();
    if !status.is_success() {
        bail!("failed to download {label} from {url}: HTTP {status}");
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|err| anyhow!("network error while downloading {label} from {url}: {err}"))?;
    Ok(bytes.to_vec())
}

fn parse_checksum(text: &str) -> Result<String> {
    let token = text
        .split_whitespace()
        .next()
        .ok_or_else(|| anyhow!("published .sha256 file is empty"))?;
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("published .sha256 file is malformed: expected a 64-character hex digest");
    }
    Ok(token.to_ascii_lowercase())
}

fn output_matches_version(output: &str, expected: &Version) -> bool {
    let wanted = expected.to_string();
    output.split_whitespace().any(|token| {
        let token = token.trim_matches(|ch: char| {
            !(ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' || ch == '+')
        });
        token == wanted
            || token.strip_prefix('v').or_else(|| token.strip_prefix('V')) == Some(wanted.as_str())
    })
}

struct TempGuard {
    path: PathBuf,
    armed: bool,
}

impl TempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

fn temp_download_path(dir: &Path) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let extension = if cfg!(windows) { ".tmp.exe" } else { ".tmp" };
    dir.join(format!(
        ".rustpm-update-{}-{nanos}{extension}",
        std::process::id()
    ))
}

fn write_temp_binary(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o755);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("failed to create temporary binary {}", path.display()))?;
    use std::io::Write;
    file.write_all(bytes)
        .with_context(|| format!("failed to write temporary binary {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("failed to sync temporary binary {}", path.display()))?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .with_context(|| format!("failed to make {} executable", path.display()))?;
    }
    Ok(())
}

fn verify_downloaded_binary(path: &Path, expected: &Version) -> Result<()> {
    let output = Command::new(path)
        .arg("--version")
        .output()
        .map_err(|err| {
            anyhow!(
                "downloaded binary {} could not be executed for --version validation: {err}",
                path.display()
            )
        })?;
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() {
        bail!(
            "downloaded binary --version failed ({}): {}",
            output.status,
            combined.trim()
        );
    }
    if !output_matches_version(&combined, expected) {
        bail!(
            "downloaded binary reported '{}', expected rustpm {expected}",
            combined.trim()
        );
    }
    Ok(())
}

fn install_binary(temp: &Path, current: &Path, backup: &Path) -> Result<()> {
    if backup.exists() {
        fs::remove_file(backup)
            .with_context(|| format!("failed to remove old backup {}", backup.display()))?;
    }
    let had_current = current.exists();
    if had_current {
        if fs::hard_link(current, backup).is_ok() {
            // Backup shares the old inode with the soon-to-be-replaced binary.
        } else {
            let _ = fs::remove_file(backup);
            fs::copy(current, backup).with_context(|| {
                format!(
                    "failed to back up {} to {}",
                    current.display(),
                    backup.display()
                )
            })?;
        }
    }

    #[cfg(unix)]
    {
        fs::rename(temp, current).with_context(|| {
            format!(
                "failed to atomically replace {} with {}; the previous binary is at {}",
                current.display(),
                temp.display(),
                backup.display()
            )
        })?;
        if let Some(parent) = current.parent() {
            if let Ok(dir) = fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }
    #[cfg(windows)]
    {
        if current.exists() {
            fs::remove_file(current)
                .with_context(|| format!("failed to remove {}", current.display()))?;
        }
        if let Err(err) = fs::rename(temp, current) {
            if had_current {
                let _ = fs::copy(backup, current);
            }
            return Err(anyhow!(
                "failed to replace {} with {}: {err}",
                current.display(),
                temp.display()
            ));
        }
    }
    Ok(())
}

/// Download, verify, validate, and install a release binary.
pub async fn update(request: UpdateRequest<'_>) -> Result<UpdateOutcome> {
    let explicit = Version::parse_target(request.target)?;
    let client = http_client()?;
    let release = fetch_release(&client, request.endpoints, explicit.as_ref()).await?;
    let target = release.version.clone();

    if is_npm_managed_path(request.current_exe) {
        let command = format!("npm install -g rustpm@{target}");
        return Ok(UpdateOutcome {
            status: UpdateStatus::NpmManaged,
            installed: request.installed.clone(),
            target,
            message: command.clone(),
            backup: None,
            npm_command: Some(command),
        });
    }

    if target == *request.installed {
        return Ok(UpdateOutcome {
            status: UpdateStatus::AlreadyUpToDate,
            installed: request.installed.clone(),
            target,
            message: format!("rustpm {} is already up to date", request.installed),
            backup: None,
            npm_command: None,
        });
    }

    let downgrade = target < *request.installed;
    if downgrade && explicit.is_none() {
        return Ok(UpdateOutcome {
            status: UpdateStatus::AlreadyUpToDate,
            installed: request.installed.clone(),
            target: target.clone(),
            message: format!(
                "rustpm {} is newer than the latest release {}; nothing to do",
                request.installed, release.tag_name
            ),
            backup: None,
            npm_command: None,
        });
    }

    let arch = asset_arch(request.arch)?;
    let asset_name = format!("rustpm-{arch}-unknown-linux-musl");
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == asset_name)
        .ok_or_else(|| {
            anyhow!(
                "release {} does not contain the expected asset {asset_name}",
                release.tag_name
            )
        })?;
    let checksum_url = release
        .assets
        .iter()
        .find(|candidate| candidate.name == format!("{asset_name}.sha256"))
        .map(|candidate| candidate.download_url.clone())
        .unwrap_or_else(|| format!("{}.sha256", asset.download_url));

    let binary = download(&client, &asset.download_url, &asset_name).await?;
    let checksum_text = download(&client, &checksum_url, &format!("{asset_name}.sha256")).await?;
    let checksum_text =
        String::from_utf8(checksum_text).context("published .sha256 file is not valid UTF-8")?;
    let expected = parse_checksum(&checksum_text)?;
    let actual = sha256_hex(&binary);
    if actual != expected {
        bail!(
            "checksum mismatch for {asset_name}: expected {expected}, got {actual}; rustpm was not changed"
        );
    }
    if binary.is_empty() {
        bail!("downloaded binary {asset_name} is empty; rustpm was not changed");
    }

    let parent = request
        .current_exe
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temp_path = temp_download_path(parent);
    let mut temp_guard = TempGuard::new(temp_path.clone());
    write_temp_binary(&temp_path, &binary).with_context(|| {
        format!(
            "failed to stage update next to {} (try running with sudo)",
            request.current_exe.display()
        )
    })?;
    verify_downloaded_binary(&temp_path, &target)?;

    let backup = sibling_with_suffix(request.current_exe, ".previous");
    install_binary(&temp_path, request.current_exe, &backup)?;
    temp_guard.disarm();

    let (status, message) = if downgrade {
        (
            UpdateStatus::Downgraded,
            format!(
                "downgraded rustpm from {} to {target} (previous binary saved as {})",
                request.installed,
                backup.display()
            ),
        )
    } else {
        (
            UpdateStatus::Updated,
            format!(
                "updated rustpm from {} to {target} (previous binary saved as {})",
                request.installed,
                backup.display()
            ),
        )
    };

    Ok(UpdateOutcome {
        status,
        installed: request.installed.clone(),
        target,
        message,
        backup: Some(backup),
        npm_command: None,
    })
}

/// Pure-Rust SHA-256 so self-update verification needs no extra crates.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in message.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (index, word) in w.iter_mut().take(16).enumerate() {
            let start = index * 4;
            *word = u32::from_be_bytes([
                chunk[start],
                chunk[start + 1],
                chunk[start + 2],
                chunk[start + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    state.iter().map(|word| format!("{word:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn version_parsing_and_comparison() {
        assert_eq!("0.1.4".parse::<Version>().unwrap().to_string(), "0.1.4");
        assert_eq!("v0.1.4".parse::<Version>().unwrap().to_string(), "0.1.4");
        assert_eq!("V1.2.3".parse::<Version>().unwrap().to_string(), "1.2.3");
        assert!("1.2".parse::<Version>().is_err());
        assert!("not-a-version".parse::<Version>().is_err());
        assert!(Version::parse_target("latest").unwrap().is_none());
        assert!(Version::parse_target("v0.1.4").unwrap().is_some());

        assert!(Version::parse("0.1.4").unwrap() < Version::parse("0.1.5").unwrap());
        assert!(Version::parse("0.1.9").unwrap() < Version::parse("0.2.0").unwrap());
        assert!(Version::parse("0.2.0").unwrap() < Version::parse("1.0.0").unwrap());
        assert!(Version::parse("1.0.0-rc.1").unwrap() < Version::parse("1.0.0").unwrap());
        assert!(Version::parse("1.0.0-rc.2").unwrap() < Version::parse("1.0.0-rc.10").unwrap());
        assert!(Version::parse("1.0.0-alpha").unwrap() < Version::parse("1.0.0-beta").unwrap());
        assert_eq!(
            Version::parse("0.1.5+build.7").unwrap(),
            Version::parse("v0.1.5").unwrap()
        );
    }

    #[test]
    fn checksum_parsing_accepts_sha256sum_format() {
        let digest = "ab".repeat(32);
        assert_eq!(
            parse_checksum(&format!("{digest}  rustpm-x86_64-unknown-linux-musl\n")).unwrap(),
            digest
        );
        assert!(parse_checksum("deadbeef").is_err());
        assert!(parse_checksum("").is_err());
    }

    #[test]
    fn npm_path_detection() {
        assert!(is_npm_managed_path(Path::new(
            "/usr/lib/node_modules/rustpm-linux-x64/bin/rustpm"
        )));
        assert!(!is_npm_managed_path(Path::new("/usr/local/bin/rustpm")));
    }

    #[test]
    fn version_output_matching() {
        let expected = Version::parse("0.1.5").unwrap();
        assert!(output_matches_version("rustpm 0.1.5\n", &expected));
        assert!(output_matches_version("rustpm v0.1.5\n", &expected));
        assert!(!output_matches_version("rustpm 0.1.4\n", &expected));
        assert!(!output_matches_version("rustpm 10.1.5\n", &expected));
    }
}
