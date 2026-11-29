//! In-application software updates from GitHub Releases.
//!
//! The updater is deliberately simple and conservative:
//!
//! * the only network endpoint is the GitHub Releases API for
//!   [`GITHUB_REPOSITORY`] (public, unauthenticated, only on explicit user
//!   action; no background checks and no telemetry);
//! * the downloaded binary must be a Linux ELF executable, must match the size
//!   published in the release and must match the SHA-256 checksum from the
//!   release (`SHA256SUMS` asset, or the GitHub asset digest);
//! * the running executable is replaced atomically (write temp file → fsync →
//!   rename). If its directory is not writable (for example
//!   `/usr/local/bin`), the new binary is stored under the user's data
//!   directory and an explicit install command is shown instead — the
//!   application never escalates privileges.
//!
//! Release assets are produced by `.github/workflows/release.yml`:
//! `opengear-x86_64-unknown-linux-gnu` plus `SHA256SUMS`.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};
use thiserror::Error;

/// GitHub account that owns the release repository.
pub const GITHUB_OWNER: &str = "Betlund";
/// GitHub repository name.
pub const GITHUB_REPO: &str = "opengear";
/// Repository slug used in messages and the UI.
pub const GITHUB_REPOSITORY: &str = "Betlund/opengear";
/// GitHub API endpoint for the newest published (non-prerelease) release.
pub const RELEASES_LATEST_URL: &str =
    "https://api.github.com/repos/Betlund/opengear/releases/latest";
/// Release asset name for this platform.
pub const BINARY_ASSET: &str = "opengear-x86_64-unknown-linux-gnu";
/// Release asset with SHA-256 checksums.
pub const CHECKSUMS_ASSET: &str = "SHA256SUMS";
/// Maximum accepted binary size (the real binary is ~4 MiB).
pub const MAX_BINARY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_METADATA_BYTES: u64 = 4 * 1024 * 1024;
const CHECK_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const CHECK_TOTAL_TIMEOUT: Duration = Duration::from_secs(120);
const DOWNLOAD_TOTAL_TIMEOUT: Duration = Duration::from_secs(300);

/// Error type for the GitHub updater.
#[derive(Debug, Error)]
pub enum UpdateError {
    /// The network request failed.
    #[error("network error: {0}")]
    Network(String),
    /// GitHub answered with an unexpected HTTP status.
    #[error("GitHub returned HTTP {status} for {url}{detail}")]
    Http {
        /// HTTP status code.
        status: u64,
        /// Requested URL.
        url: String,
        /// Optional server message.
        detail: String,
    },
    /// The GitHub response could not be understood.
    #[error("could not parse the GitHub release response: {0}")]
    Parse(String),
    /// The release has no binary asset for this platform.
    #[error("release {0} has no asset named {BINARY_ASSET}")]
    MissingAsset(String),
    /// The release does not publish a usable checksum.
    #[error("release {0} does not publish a SHA-256 checksum for {BINARY_ASSET}")]
    MissingChecksum(String),
    /// The downloaded binary does not match the published checksum.
    #[error("SHA-256 mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch {
        /// Published checksum.
        expected: String,
        /// Checksum of the downloaded bytes.
        actual: String,
    },
    /// The download is larger than allowed or than the release says.
    #[error("downloaded update has an unexpected size ({actual} bytes, expected {expected})")]
    BadSize {
        /// Actual size.
        actual: u64,
        /// Expected size (0 when the release did not specify one).
        expected: u64,
    },
    /// The downloaded file is not a Linux ELF executable.
    #[error("downloaded update is not a Linux x86-64 executable")]
    InvalidBinary,
    /// Reading or writing a local file failed.
    #[error("I/O error while {action}: {source}")]
    Io {
        /// What was being attempted.
        action: String,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// The running executable path could not be determined.
    #[error("cannot determine the running executable path: {0}")]
    CurrentExe(String),
}

impl UpdateError {
    fn io(action: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            action: action.into(),
            source,
        }
    }
}

/// A published GitHub release newer than the running version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRelease {
    /// Normalised version (no leading `v`).
    pub version: String,
    /// Git tag name (`v0.1.4`).
    pub tag: String,
    /// Release title.
    pub title: String,
    /// Release notes (Markdown source, shown as plain text).
    pub notes: String,
    /// Publication date (ISO-8601 string from the API).
    pub published_at: String,
    /// Binary asset name.
    pub asset_name: String,
    /// Binary asset download URL.
    pub asset_url: String,
    /// Published asset size in bytes (0 if unknown).
    pub asset_size: u64,
    /// SHA-256 digest from the GitHub asset metadata, if present.
    pub digest: Option<String>,
    /// URL of the `SHA256SUMS` asset, if present.
    pub checksums_url: Option<String>,
}

/// Result of an update check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    /// The running version is the newest published release.
    UpToDate,
    /// A newer release is available.
    Available(Box<AppRelease>),
    /// The repository has no published release yet.
    NoPublishedRelease,
}

/// Where the verified new binary ended up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOutcome {
    /// The running executable was replaced in place; restart to use it.
    Installed {
        /// Path of the new executable.
        exe: PathBuf,
        /// Version that was installed.
        version: String,
    },
    /// The executable directory is not writable; the binary was saved and must
    /// be installed by the user.
    SavedForManualInstall {
        /// Where the verified binary was written.
        path: PathBuf,
        /// Target path the binary should be copied to (the running executable).
        target: PathBuf,
        /// Version that was downloaded.
        version: String,
    },
}

impl InstallOutcome {
    /// Version that was installed.
    pub fn version(&self) -> &str {
        match self {
            Self::Installed { version, .. } | Self::SavedForManualInstall { version, .. } => {
                version
            }
        }
    }
}

/// Parse a `major.minor.patch` version, stripping a leading `v`.
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim();
    let text = text
        .strip_prefix('v')
        .or_else(|| text.strip_prefix('V'))
        .unwrap_or(text);
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Check whether `candidate` is newer than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

/// Handle a GitHub `/releases/latest` response body.
pub fn parse_release_response(
    body: &[u8],
    current_version: &str,
) -> Result<CheckOutcome, UpdateError> {
    let value: serde_json::Value = serde_json::from_slice(body)
        .map_err(|error| UpdateError::Parse(format!("invalid JSON: {error}")))?;

    if value.get("tag_name").is_none() {
        if let Some(message) = value.get("message").and_then(|message| message.as_str()) {
            return Err(UpdateError::Parse(format!("GitHub API message: {message}")));
        }
        return Err(UpdateError::Parse("response has no tag_name".to_string()));
    }
    if value
        .get("draft")
        .and_then(|draft| draft.as_bool())
        .unwrap_or(false)
        || value
            .get("prerelease")
            .and_then(|prerelease| prerelease.as_bool())
            .unwrap_or(false)
    {
        return Ok(CheckOutcome::NoPublishedRelease);
    }

    let tag = value
        .get("tag_name")
        .and_then(|tag| tag.as_str())
        .ok_or_else(|| UpdateError::Parse("release has no tag name".to_string()))?;
    let version = parse_version(tag)
        .ok_or_else(|| UpdateError::Parse(format!("unsupported release tag {tag:?}")))?;
    let current = parse_version(current_version).ok_or_else(|| {
        UpdateError::Parse(format!("unsupported running version {current_version:?}"))
    })?;

    let assets = value
        .get("assets")
        .and_then(|assets| assets.as_array())
        .ok_or_else(|| UpdateError::Parse("release has no asset list".to_string()))?;

    let binary = assets
        .iter()
        .find(|asset| asset.get("name").and_then(|name| name.as_str()) == Some(BINARY_ASSET))
        .ok_or_else(|| UpdateError::MissingAsset(tag.to_string()))?;
    let asset_url = binary
        .get("browser_download_url")
        .and_then(|url| url.as_str())
        .ok_or_else(|| UpdateError::Parse("binary asset has no download URL".to_string()))?;
    let checksums_url = assets
        .iter()
        .find(|asset| asset.get("name").and_then(|name| name.as_str()) == Some(CHECKSUMS_ASSET))
        .and_then(|asset| asset.get("browser_download_url"))
        .and_then(|url| url.as_str())
        .map(str::to_string);
    let digest = binary
        .get("digest")
        .and_then(|digest| digest.as_str())
        .and_then(normalise_digest);

    if version <= current {
        return Ok(CheckOutcome::UpToDate);
    }

    Ok(CheckOutcome::Available(Box::new(AppRelease {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        tag: tag.to_string(),
        title: value
            .get("name")
            .and_then(|name| name.as_str())
            .unwrap_or(tag)
            .to_string(),
        notes: value
            .get("body")
            .and_then(|body| body.as_str())
            .unwrap_or("")
            .to_string(),
        published_at: value
            .get("published_at")
            .and_then(|date| date.as_str())
            .unwrap_or("")
            .to_string(),
        asset_name: BINARY_ASSET.to_string(),
        asset_url: asset_url.to_string(),
        asset_size: binary
            .get("size")
            .and_then(|size| size.as_u64())
            .unwrap_or(0),
        digest,
        checksums_url,
    })))
}

/// Query the GitHub Releases API for a newer version.
pub fn check_for_update(current_version: &str) -> Result<CheckOutcome, UpdateError> {
    let response = http_request(
        RELEASES_LATEST_URL,
        MAX_METADATA_BYTES,
        true,
        CHECK_CONNECT_TIMEOUT,
        CHECK_TOTAL_TIMEOUT,
        None,
    )?;
    match response.status {
        200 => parse_release_response(&response.body, current_version),
        404 => Ok(CheckOutcome::NoPublishedRelease),
        status => Err(UpdateError::Http {
            status,
            url: RELEASES_LATEST_URL.to_string(),
            detail: github_message(&response.body),
        }),
    }
}

/// Fetch the newest published release even when it is not newer than the
/// running version. Used by the `--install-app-update` development helper to
/// exercise the real download/checksum/install path.
pub fn fetch_latest_release() -> Result<Option<AppRelease>, UpdateError> {
    let response = http_request(
        RELEASES_LATEST_URL,
        MAX_METADATA_BYTES,
        true,
        CHECK_CONNECT_TIMEOUT,
        CHECK_TOTAL_TIMEOUT,
        None,
    )?;
    match response.status {
        200 => match parse_release_response(&response.body, "0.0.0")? {
            CheckOutcome::Available(release) => Ok(Some(*release)),
            CheckOutcome::UpToDate | CheckOutcome::NoPublishedRelease => Ok(None),
        },
        404 => Ok(None),
        status => Err(UpdateError::Http {
            status,
            url: RELEASES_LATEST_URL.to_string(),
            detail: github_message(&response.body),
        }),
    }
}

/// Download, checksum-verify and install the release binary.
///
/// `target_exe` is normally [`std::env::current_exe`]. It is a parameter so the
/// install path can be tested without replacing the test runner.
pub fn download_and_install(
    release: &AppRelease,
    target_exe: &Path,
    progress: impl Fn(u64, u64),
) -> Result<InstallOutcome, UpdateError> {
    let expected = match fetch_checksums(release)? {
        Some(checksum) => checksum,
        None => release
            .digest
            .clone()
            .ok_or_else(|| UpdateError::MissingChecksum(release.tag.clone()))?,
    };

    let response = http_request(
        &release.asset_url,
        MAX_BINARY_BYTES,
        false,
        CHECK_CONNECT_TIMEOUT,
        DOWNLOAD_TOTAL_TIMEOUT,
        Some(&progress),
    )?;
    let bytes = match response.status {
        200 => response.body,
        status => {
            return Err(UpdateError::Http {
                status,
                url: release.asset_url.clone(),
                detail: String::new(),
            })
        }
    };
    if release.asset_size > 0 && bytes.len() as u64 != release.asset_size {
        return Err(UpdateError::BadSize {
            actual: bytes.len() as u64,
            expected: release.asset_size,
        });
    }
    let actual = sha256_hex(&bytes);
    if !actual.eq_ignore_ascii_case(&expected) {
        return Err(UpdateError::ChecksumMismatch { expected, actual });
    }
    validate_binary(&bytes)?;
    install_verified_binary(&bytes, target_exe, &release.version)
}

fn fetch_checksums(release: &AppRelease) -> Result<Option<String>, UpdateError> {
    let Some(url) = &release.checksums_url else {
        return Ok(None);
    };
    let response = http_request(
        url,
        MAX_METADATA_BYTES,
        false,
        CHECK_CONNECT_TIMEOUT,
        CHECK_TOTAL_TIMEOUT,
        None,
    )?;
    if response.status != 200 {
        return Err(UpdateError::Http {
            status: response.status,
            url: url.clone(),
            detail: String::new(),
        });
    }
    let text = String::from_utf8_lossy(&response.body);
    Ok(parse_sha256sums(&text, &release.asset_name))
}

/// Extract the SHA-256 for `asset_name` from a `sha256sum` listing.
pub fn parse_sha256sums(text: &str, asset_name: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(name) = parts.next() else { continue };
        let name = name.trim_start_matches('*');
        let name = name.rsplit('/').next().unwrap_or(name);
        if name == asset_name && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn normalise_digest(digest: &str) -> Option<String> {
    let digest = digest.trim();
    let digest = digest.strip_prefix("sha256:").unwrap_or(digest);
    if digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(digest.to_ascii_lowercase())
    } else {
        None
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut text = String::with_capacity(64);
    for byte in digest {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Validate the downloaded bytes as a Linux x86-64 ELF executable.
pub fn validate_binary(bytes: &[u8]) -> Result<(), UpdateError> {
    if bytes.len() < 64 || &bytes[0..4] != b"\x7fELF" {
        return Err(UpdateError::InvalidBinary);
    }
    // EI_CLASS == 2 (ELF64), e_machine == 0x3E (x86-64).
    if bytes[4] != 2 || bytes[18] != 0x3e || bytes[19] != 0 {
        return Err(UpdateError::InvalidBinary);
    }
    Ok(())
}

/// Atomically install already verified bytes, or save them for a manual
/// privileged install when the executable directory is not writable.
pub fn install_verified_binary(
    bytes: &[u8],
    target_exe: &Path,
    version: &str,
) -> Result<InstallOutcome, UpdateError> {
    validate_binary(bytes)?;
    let parent = target_exe.parent().ok_or_else(|| {
        UpdateError::CurrentExe(format!("{} has no parent directory", target_exe.display()))
    })?;

    if directory_is_writable(parent) {
        let file_name = target_exe
            .file_name()
            .ok_or_else(|| UpdateError::CurrentExe(target_exe.display().to_string()))?;
        let temp = parent.join(format!(
            ".{}.update-{}.tmp",
            file_name.to_string_lossy(),
            std::process::id()
        ));
        let backup = parent.join(format!("{}.old", file_name.to_string_lossy()));
        fs::write(&temp, bytes)
            .map_err(|error| UpdateError::io(format!("writing {}", temp.display()), error))?;
        if let Ok(metadata) = fs::metadata(&temp) {
            let mut permissions = metadata.permissions();
            permissions.set_mode(0o755);
            let _ = fs::set_permissions(&temp, permissions);
        }
        // Flush the data before it can replace the working executable.
        if let Ok(file) = fs::File::open(&temp) {
            let _ = file.sync_all();
        }

        if backup.exists() {
            let _ = fs::remove_file(&backup);
        }
        fs::rename(target_exe, &backup).map_err(|error| {
            UpdateError::io(format!("backing up {}", target_exe.display()), error)
        })?;
        match fs::rename(&temp, target_exe) {
            Ok(()) => Ok(InstallOutcome::Installed {
                exe: target_exe.to_path_buf(),
                version: version.to_string(),
            }),
            Err(error) => {
                // Restore the previous binary so the application keeps working.
                let _ = fs::rename(&backup, target_exe);
                let _ = fs::remove_file(&temp);
                Err(UpdateError::io(
                    format!("installing {}", target_exe.display()),
                    error,
                ))
            }
        }
    } else {
        let directory = manual_update_directory();
        fs::create_dir_all(&directory)
            .map_err(|error| UpdateError::io(format!("creating {}", directory.display()), error))?;
        let path = directory.join(format!("opengear-{version}"));
        fs::write(&path, bytes)
            .map_err(|error| UpdateError::io(format!("writing {}", path.display()), error))?;
        if let Ok(metadata) = fs::metadata(&path) {
            let mut permissions = metadata.permissions();
            permissions.set_mode(0o755);
            let _ = fs::set_permissions(&path, permissions);
        }
        Ok(InstallOutcome::SavedForManualInstall {
            path,
            target: target_exe.to_path_buf(),
            version: version.to_string(),
        })
    }
}

/// Directory used when the running executable cannot be replaced directly.
pub fn manual_update_directory() -> PathBuf {
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(data_home).join("opengear").join("updates");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".local/share/opengear/updates")
}

/// Suggested shell command for a manual install.
pub fn manual_install_command(outcome: &InstallOutcome) -> Option<String> {
    match outcome {
        InstallOutcome::SavedForManualInstall { path, target, .. } => Some(format!(
            "sudo install -m 755 '{}' '{}'",
            path.display(),
            target.display()
        )),
        InstallOutcome::Installed { .. } => None,
    }
}

fn directory_is_writable(directory: &Path) -> bool {
    let probe = directory.join(format!(".opengear-write-test-{}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

struct HttpResponse {
    status: u64,
    body: Vec<u8>,
}

fn http_request(
    url: &str,
    max_bytes: u64,
    api_headers: bool,
    connect_timeout: Duration,
    total_timeout: Duration,
    progress: Option<&dyn Fn(u64, u64)>,
) -> Result<HttpResponse, UpdateError> {
    let mut easy = curl::easy::Easy::new();
    easy.url(url)
        .map_err(|error| UpdateError::Network(error.to_string()))?;
    easy.follow_location(true)
        .map_err(|error| UpdateError::Network(error.to_string()))?;
    easy.useragent(&format!("OpenGear/{}", env!("CARGO_PKG_VERSION")))
        .map_err(|error| UpdateError::Network(error.to_string()))?;
    easy.connect_timeout(connect_timeout)
        .map_err(|error| UpdateError::Network(error.to_string()))?;
    easy.timeout(total_timeout)
        .map_err(|error| UpdateError::Network(error.to_string()))?;
    if api_headers {
        let mut headers = curl::easy::List::new();
        headers
            .append("Accept: application/vnd.github+json")
            .map_err(|error| UpdateError::Network(error.to_string()))?;
        headers
            .append("X-GitHub-Api-Version: 2022-11-28")
            .map_err(|error| UpdateError::Network(error.to_string()))?;
        easy.http_headers(headers)
            .map_err(|error| UpdateError::Network(error.to_string()))?;
    }

    let mut body: Vec<u8> = Vec::new();
    let mut overflow = false;
    {
        let mut transfer = easy.transfer();
        transfer
            .write_function(|data| {
                if body.len() as u64 + data.len() as u64 > max_bytes {
                    overflow = true;
                    return Ok(0);
                }
                body.extend_from_slice(data);
                Ok(data.len())
            })
            .map_err(|error| UpdateError::Network(error.to_string()))?;
        if let Some(progress) = progress {
            transfer
                .progress_function(move |total: f64, done: f64, _, _| {
                    progress(done.max(0.0) as u64, total.max(0.0) as u64);
                    true
                })
                .map_err(|error| UpdateError::Network(error.to_string()))?;
        }
        transfer
            .perform()
            .map_err(|error| UpdateError::Network(error.to_string()))?;
    }
    if overflow {
        return Err(UpdateError::BadSize {
            actual: max_bytes + 1,
            expected: max_bytes,
        });
    }
    let status = easy
        .response_code()
        .map_err(|error| UpdateError::Network(error.to_string()))?;
    Ok(HttpResponse {
        status: u64::from(status),
        body,
    })
}

fn github_message(body: &[u8]) -> String {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("message")
                .and_then(|message| message.as_str())
                .map(str::to_string)
        })
        .map(|message| format!(" ({message})"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release_json() -> Vec<u8> {
        br#"{
            "tag_name": "v9.9.9",
            "name": "OpenGear 9.9.9",
            "body": "Release notes",
            "published_at": "2026-11-29T00:00:00Z",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "opengear-x86_64-unknown-linux-gnu", "browser_download_url": "https://example.invalid/bin", "size": 1234, "digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"},
                {"name": "SHA256SUMS", "browser_download_url": "https://example.invalid/sums", "size": 99}
            ]
        }"#
        .to_vec()
    }

    #[test]
    fn version_parsing_and_comparison() {
        assert_eq!(parse_version("v0.1.3"), Some((0, 1, 3)));
        assert_eq!(parse_version("0.2"), None);
        assert!(is_newer("v0.1.4", "0.1.3"));
        assert!(!is_newer("0.1.3", "0.1.3"));
        assert!(!is_newer("0.1.2", "0.1.3"));
    }

    #[test]
    fn parses_available_release() {
        match parse_release_response(&release_json(), "0.1.3").unwrap() {
            CheckOutcome::Available(release) => {
                assert_eq!(release.version, "9.9.9");
                assert_eq!(release.asset_name, BINARY_ASSET);
                assert_eq!(release.asset_size, 1234);
                assert_eq!(
                    release.digest.as_deref(),
                    Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
                );
                assert_eq!(
                    release.checksums_url.as_deref(),
                    Some("https://example.invalid/sums")
                );
            }
            other => panic!("expected an available release, got {other:?}"),
        }
    }

    #[test]
    fn detects_up_to_date_release() {
        assert_eq!(
            parse_release_response(&release_json(), "9.9.9").unwrap(),
            CheckOutcome::UpToDate
        );
    }

    #[test]
    fn parses_sha256sums() {
        let text = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  opengear-x86_64-unknown-linux-gnu\n\
                    fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210  other";
        assert_eq!(
            parse_sha256sums(text, BINARY_ASSET).as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert_eq!(parse_sha256sums("garbage", BINARY_ASSET), None);
    }

    #[test]
    fn validates_elf_header() {
        let mut bytes = vec![0u8; 64];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2;
        bytes[18] = 0x3e;
        validate_binary(&bytes).unwrap();
        assert!(matches!(
            validate_binary(b"not an elf"),
            Err(UpdateError::InvalidBinary)
        ));
    }

    fn fake_elf() -> Vec<u8> {
        let mut bytes = vec![0u8; 128];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2;
        bytes[18] = 0x3e;
        bytes
    }

    #[test]
    fn installs_into_writable_directory_atomically() {
        let test_dir =
            std::env::temp_dir().join(format!("opengear-update-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&test_dir);
        fs::create_dir_all(&test_dir).unwrap();
        let target = test_dir.join("opengear");
        fs::write(&target, b"old binary").unwrap();
        let bytes = fake_elf();
        let outcome = install_verified_binary(&bytes, &target, "9.9.9").expect("install");
        assert!(matches!(outcome, InstallOutcome::Installed { .. }));
        assert_eq!(fs::read(&target).unwrap(), bytes);
        assert!(test_dir.join("opengear.old").exists());
        let _ = fs::remove_dir_all(&test_dir);
    }

    #[test]
    fn manual_install_command_is_quoted() {
        let outcome = InstallOutcome::SavedForManualInstall {
            path: PathBuf::from("/home/user/a b/opengear-1.0.0"),
            target: PathBuf::from("/usr/local/bin/opengear"),
            version: "1.0.0".into(),
        };
        assert_eq!(
            manual_install_command(&outcome).as_deref(),
            Some("sudo install -m 755 '/home/user/a b/opengear-1.0.0' '/usr/local/bin/opengear'")
        );
    }
}
