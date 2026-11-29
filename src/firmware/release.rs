//! Release discovery and download for the official firmware updater.
//!
//! Endgame Gear publishes the updater as a ZIP on their Shopify downloads page
//! (<https://endgamegear.com/pages/op1-8k-v2-downloads>). The page is plain
//! server-rendered HTML with one download button per release, like this:
//!
//! ```html
//! <h3 class="h6">Firmware Update Version: V1.10 (Windows)</h3>
//! …
//! <a href="https://img.endgamegear.com/downloads/Endgame_Gear_OP1_8k_v2_Firmware_Updater_1.10.zip">
//!   Download
//! </a>
//! ```
//!
//! [`parse_downloads_page`] is a small, dependency-free, panic-free parser for
//! exactly that shape: it collects archive links, resolves relative URLs,
//! recovers the version from the file name (falling back to the nearest
//! heading), classifies the release and lets [`select_newest_update`] decide
//! whether a newer firmware exists. It never trusts the HTML: malformed input
//! simply yields fewer (or zero) releases.
//!
//! HTTPS is performed with the system libcurl through the `curl` crate, which
//! honours the standard proxy environment variables (`https_proxy`, …) and the
//! system CA store. All network functions are synchronous; call them from a
//! worker thread in the GUI.
//!
//! Every network test is `#[ignore]`d so `cargo test` stays fully offline.

use std::io::Read;
use std::time::Duration;

use curl::easy::Easy;

use super::FirmwareError;

/// Official OP1 8k v2 downloads page.
pub const DOWNLOADS_PAGE_URL: &str = "https://endgamegear.com/pages/op1-8k-v2-downloads";
/// User agent sent with every request (some CDNs reject libcurl's default).
pub const USER_AGENT: &str = concat!(
    "OpenGear/",
    env!("CARGO_PKG_VERSION"),
    " (firmware-updater)"
);
/// Hard cap for the HTML page (the real page is ~200 KiB).
const MAX_PAGE_BYTES: u64 = 8 * 1024 * 1024;
/// Hard cap for a single executable extracted from the updater ZIP.
const MAX_UPDATER_EXE_BYTES: u64 = 64 * 1024 * 1024;

/// Kind of release linked from the downloads page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReleaseKind {
    /// The firmware updater itself (contains the embedded firmware blob).
    FirmwareUpdater,
    /// The Windows configuration tool (not needed on Linux, but listed).
    ConfigurationTool,
    /// Anything else that happened to be a downloadable archive.
    Other,
}

impl ReleaseKind {
    /// Classify a release from its (lower-cased) file name.
    pub fn from_file_name(file_name: &str) -> Self {
        let lower = file_name.to_ascii_lowercase();
        let has_firmware = lower.contains("firmware") || lower.contains("fw_");
        let has_updater = lower.contains("updater") || lower.contains("update");
        if has_firmware && has_updater {
            Self::FirmwareUpdater
        } else if lower.contains("config") {
            Self::ConfigurationTool
        } else {
            Self::Other
        }
    }

    /// Human-readable label for the GUI.
    pub fn label(self) -> &'static str {
        match self {
            Self::FirmwareUpdater => "Firmware updater",
            Self::ConfigurationTool => "Configuration tool",
            Self::Other => "Other download",
        }
    }
}

/// A firmware version parsed out of a release file name or heading.
///
/// The official naming scheme is `major.minor` (e.g. `1.10`), compared
/// numerically, so `1.10` is newer than `1.9`. An optional third component is
/// preserved for forward compatibility and compared after the minor version.
#[derive(Debug, Clone)]
pub struct FirmwareVersion {
    /// Major version number.
    pub major: u32,
    /// Minor version number.
    pub minor: u32,
    /// Patch/build number when present (defaults to `0`).
    pub patch: u32,
    /// The exact version substring as it appeared in the source text, e.g.
    /// `"1.10"` — kept so `1.07` is not displayed as `1.7`.
    pub raw: String,
}

impl FirmwareVersion {
    /// Canonical numeric form: `"1.10"`, or `"1.10.2"` when a patch is set.
    pub fn canonical(&self) -> String {
        if self.patch == 0 {
            format!("{}.{}", self.major, self.minor)
        } else {
            format!("{}.{}.{}", self.major, self.minor, self.patch)
        }
    }

    /// Canonical form with the `V` prefix used by the device, e.g. `"V1.10"`.
    pub fn display(&self) -> String {
        format!("V{}", self.canonical())
    }
}

impl std::fmt::Display for FirmwareVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.raw)
    }
}

// Equality/hash are defined on the numeric components so `1.10.0 == 1.10` and
// versions from different sources compare by value, not by their raw spelling.
impl PartialEq for FirmwareVersion {
    fn eq(&self, other: &Self) -> bool {
        (self.major, self.minor, self.patch) == (other.major, other.minor, other.patch)
    }
}

impl Eq for FirmwareVersion {}

impl std::hash::Hash for FirmwareVersion {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (self.major, self.minor, self.patch).hash(state);
    }
}

impl PartialOrd for FirmwareVersion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FirmwareVersion {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch))
    }
}

/// Parse the last `major.minor[.patch]` version-like number in `text`.
///
/// Deliberately tolerant, because release names appear in several shapes:
/// `V1.10`, `Firmware_Updater_1.10`, `OP1 8k v2 Firmware Updater 1.10`.
/// Returns `None` when no plausible version number is present. Dates such as
/// `2026.08.01` are rejected (major versions above 99 are not plausible for
/// this device family).
pub fn parse_version(text: &str) -> Option<FirmwareVersion> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut best: Option<FirmwareVersion> = None;
    let mut index = 0usize;
    while index < len {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let major_start = index;
        while index < len && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let major_end = index;
        // Require "nn.n" (at least one fractional digit).
        if index >= len || bytes[index] != b'.' {
            continue;
        }
        index += 1;
        let minor_start = index;
        while index < len && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == minor_start {
            continue;
        }
        let minor_end = index;
        let mut patch = 0u32;
        let mut version_end = minor_end;
        if index < len && bytes[index] == b'.' {
            let patch_start = index + 1;
            let mut cursor = patch_start;
            while cursor < len && bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
            if cursor > patch_start {
                if let Ok(value) = text[patch_start..cursor].parse::<u32>() {
                    patch = value;
                    version_end = cursor;
                    index = cursor;
                }
            }
        }
        let major: u32 = match text[major_start..major_end].parse() {
            Ok(value) => value,
            Err(_) => continue,
        };
        let minor: u32 = match text[minor_start..minor_end].parse() {
            Ok(value) => value,
            Err(_) => continue,
        };
        // Plausibility filter: firmware for this device is 1.xx; allow some
        // headroom, but never mistake a year/date for a version.
        if major > 99 || minor > 9_999 || patch > 99_999 {
            continue;
        }
        best = Some(FirmwareVersion {
            major,
            minor,
            patch,
            raw: text[major_start..version_end].to_string(),
        });
    }
    best
}

/// One downloadable release found on the downloads page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// Version string as written on the page / in the file name, e.g.
    /// `"1.10"` (without the `V` prefix). `None` if no version was found.
    pub version: Option<String>,
    /// File name of the download (last URL path segment), e.g.
    /// `Endgame_Gear_OP1_8k_v2_Firmware_Updater_1.10.zip`.
    pub file_name: String,
    /// Absolute download URL (relative links are resolved against the page).
    pub download_url: String,
    /// What kind of release this is.
    pub kind: ReleaseKind,
}

impl ReleaseInfo {
    /// The parsed version, for numeric comparison.
    pub fn parsed_version(&self) -> Option<FirmwareVersion> {
        self.version.as_deref().and_then(parse_version)
    }

    /// Version formatted like the device does (`V1.10`), if known.
    pub fn display_version(&self) -> Option<String> {
        self.parsed_version().map(|version| version.display())
    }

    /// Whether this is a firmware updater release (as opposed to a tool).
    pub fn is_firmware(&self) -> bool {
        self.kind == ReleaseKind::FirmwareUpdater
    }
}

impl std::fmt::Display for ReleaseInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.version {
            Some(version) => write!(f, "{} {} ({})", self.kind.label(), version, self.file_name),
            None => write!(f, "{} ({})", self.kind.label(), self.file_name),
        }
    }
}

// ---------------------------------------------------------------------------
// Network
// ---------------------------------------------------------------------------

/// Fetch the official downloads page and return it as UTF-8 HTML.
///
/// The request goes through libcurl, so proxy environment variables and the
/// system CA store are honoured automatically.
pub fn fetch_downloads_page() -> Result<String, FirmwareError> {
    let bytes = download_bytes(DOWNLOADS_PAGE_URL, MAX_PAGE_BYTES / (1024 * 1024))?;
    String::from_utf8(bytes).map_err(|_| FirmwareError::Utf8 {
        context: "the downloads page".to_string(),
    })
}

/// Download `url` into memory, refusing anything larger than `max_mb` MiB.
///
/// Used for the HTML page and the (about 1 MiB) updater ZIP. The size limit is
/// enforced *while streaming*: once it is exceeded the transfer is aborted, so
/// a malicious/huge response cannot exhaust memory.
pub fn download_bytes(url: &str, max_mb: u64) -> Result<Vec<u8>, FirmwareError> {
    let limit = max_mb.saturating_mul(1024 * 1024);
    let mut easy = Easy::new();
    easy.url(url).map_err(|error| http_error(url, error))?;
    easy.useragent(USER_AGENT)
        .map_err(|error| http_error(url, error))?;
    easy.follow_location(true)
        .map_err(|error| http_error(url, error))?;
    easy.max_redirections(10)
        .map_err(|error| http_error(url, error))?;
    easy.connect_timeout(Duration::from_secs(30))
        .map_err(|error| http_error(url, error))?;
    easy.timeout(Duration::from_secs(180))
        .map_err(|error| http_error(url, error))?;
    // Do not download the body twice: this is a normal GET.
    easy.get(true).map_err(|error| http_error(url, error))?;

    let mut buffer: Vec<u8> = Vec::new();
    // `Cell` lets the write callback flag the aborted transfer while the
    // `Transfer` object (and its closure) is still borrowed by libcurl.
    let exceeded = std::cell::Cell::new(false);
    {
        let mut transfer = easy.transfer();
        transfer
            .write_function(|data| {
                if exceeded.get() {
                    return Ok(0);
                }
                let new_len = buffer.len().saturating_add(data.len());
                if new_len as u64 > limit {
                    exceeded.set(true);
                    return Ok(0);
                }
                buffer.extend_from_slice(data);
                Ok(data.len())
            })
            .map_err(|error| http_error(url, error))?;
        let result = transfer.perform();
        if let Err(error) = result {
            if exceeded.get() {
                return Err(FirmwareError::DownloadTooLarge {
                    url: url.to_string(),
                    limit_mb: max_mb,
                });
            }
            return Err(http_error(url, error));
        }
    }
    if exceeded.get() {
        return Err(FirmwareError::DownloadTooLarge {
            url: url.to_string(),
            limit_mb: max_mb,
        });
    }
    let status = easy
        .response_code()
        .map_err(|error| http_error(url, error))?;
    if !(200..300).contains(&status) {
        return Err(FirmwareError::HttpStatus {
            url: url.to_string(),
            status,
        });
    }
    Ok(buffer)
}

fn http_error(url: &str, error: curl::Error) -> FirmwareError {
    FirmwareError::Http {
        url: url.to_string(),
        message: error.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Downloads page parsing
// ---------------------------------------------------------------------------

/// Extract downloadable releases from the downloads page HTML.
///
/// Robustness rules:
/// * only anchors whose target is an archive (`.zip`, `.exe`) are considered —
///   navigation links, images and PDFs are ignored;
/// * links inside `<script>`, `<style>` and HTML comments are ignored;
/// * relative URLs (`/x/y.zip`, `//cdn/x.zip`, `files/x.zip`) are resolved
///   against `page_url`;
/// * the version is taken from the file name, then from the nearest preceding
///   heading (`Firmware Update Version: V1.10`), then from the link text;
/// * identical URLs are de-duplicated; malformed HTML yields an empty list.
pub fn parse_downloads_page(html: &str, page_url: &str) -> Vec<ReleaseInfo> {
    let ignored = ignored_ranges(html);
    let mut releases: Vec<ReleaseInfo> = Vec::new();
    let mut cursor = 0usize;
    let mut recent_heading: Option<String> = None;

    while let Some(relative_index) = find_ci(html, cursor, "<a") {
        let index = relative_index;
        let Some(tag_end) = find_tag_end(html, index) else {
            break;
        };
        // A heading that appears between the previous anchor and this one is
        // the most likely decorative label for this link.
        let segment = &html[cursor..index];
        if let Some(heading) = last_heading_text(segment) {
            recent_heading = Some(heading);
        }
        cursor = tag_end.saturating_add(1);
        if is_ignored(index, &ignored) {
            continue;
        }
        let tag = &html[index..=tag_end];
        let Some(href) = extract_attribute(tag, "href") else {
            continue;
        };
        let href = unescape_html(href.trim());
        if href.is_empty() || href.starts_with('#') || href.starts_with("javascript:") {
            continue;
        }
        let Some(file_name) = archive_file_name(&href) else {
            continue;
        };
        let Some(download_url) = resolve_url(page_url, &href) else {
            continue;
        };
        if releases
            .iter()
            .any(|release| release.download_url == download_url)
        {
            continue;
        }
        let anchor_text = anchor_inner_text(html, tag_end.saturating_add(1));
        let version = parse_version(&file_name)
            .or_else(|| recent_heading.as_deref().and_then(parse_version))
            .or_else(|| anchor_text.as_deref().and_then(parse_version));
        // The file name is the primary signal; when it does not mention the
        // product, fall back to the heading/link text (e.g. "Firmware Update
        // Version: V3.2" next to a generic "updater-latest.zip").
        let mut kind = ReleaseKind::from_file_name(&file_name);
        if kind == ReleaseKind::Other {
            let label = recent_heading.as_deref().or(anchor_text.as_deref());
            if let Some(label) = label {
                let from_label = ReleaseKind::from_file_name(label);
                if from_label != ReleaseKind::Other {
                    kind = from_label;
                }
            }
        }
        releases.push(ReleaseInfo {
            version: version.map(|version| version.raw),
            file_name,
            download_url,
            kind,
        });
    }
    releases
}

/// Choose the newest firmware updater release newer than `current_fw_version`.
///
/// Pure and offline-testable. `current_fw_version` accepts the device format
/// (`V1.10`), a bare version (`1.10`) or free text containing one. Returns
/// `None` when the page has no firmware updater, when the newest release is not
/// newer, or when no release carries a version. When the current version cannot
/// be parsed at all, the newest release is returned so the GUI can let the user
/// decide rather than silently claiming "up to date".
pub fn select_newest_update(
    current_fw_version: &str,
    releases: &[ReleaseInfo],
) -> Option<ReleaseInfo> {
    let newest = releases
        .iter()
        .filter(|release| release.is_firmware())
        .filter_map(|release| release.parsed_version().map(|version| (version, release)))
        .max_by(|(left, _), (right, _)| left.cmp(right))?
        .1
        .clone();
    match parse_version(current_fw_version) {
        Some(current) => match newest.parsed_version() {
            Some(newest_version) if newest_version > current => Some(newest),
            _ => None,
        },
        None => Some(newest),
    }
}

/// Check the official downloads page for a firmware update.
///
/// Returns `Ok(Some(release))` when a newer firmware updater is published,
/// `Ok(None)` when the device is up to date, and an error when the page cannot
/// be fetched/parsed or no firmware updater link exists at all.
pub fn check_for_update(current_fw_version: &str) -> Result<Option<ReleaseInfo>, FirmwareError> {
    let html = fetch_downloads_page()?;
    let releases = parse_downloads_page(&html, DOWNLOADS_PAGE_URL);
    if !releases.iter().any(ReleaseInfo::is_firmware) {
        return Err(FirmwareError::NoFirmwareRelease {
            url: DOWNLOADS_PAGE_URL.to_string(),
        });
    }
    Ok(select_newest_update(current_fw_version, &releases))
}

// ---------------------------------------------------------------------------
// ZIP extraction
// ---------------------------------------------------------------------------

/// Extract the firmware updater executable from the official updater ZIP.
///
/// Returns `(file_name, bytes)`. The official archive contains exactly one
/// `.exe` plus a changelog; if several executables are present the one whose
/// name mentions the updater wins. This never executes the binary — it is only
/// parsed by [`crate::firmware::pe`] to pull out the firmware resource.
pub fn extract_updater_exe_from_zip(zip_bytes: &[u8]) -> Result<(String, Vec<u8>), FirmwareError> {
    let cursor = std::io::Cursor::new(zip_bytes);
    let mut archive = zip::ZipArchive::new(cursor).map_err(|error| FirmwareError::Zip {
        archive: "downloaded updater archive".to_string(),
        reason: error.to_string(),
    })?;

    let mut candidates: Vec<(usize, String)> = Vec::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(zip_error)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        if name.to_ascii_lowercase().ends_with(".exe") {
            candidates.push((index, name));
        }
    }
    if candidates.is_empty() {
        return Err(FirmwareError::UpdaterExeMissing);
    }
    // Prefer the updater itself over e.g. a bundled helper.
    let chosen_index = candidates
        .iter()
        .position(|(_, name)| {
            let lower = name.to_ascii_lowercase();
            lower.contains("updater")
        })
        .unwrap_or(0);
    let (index, name) = candidates.swap_remove(chosen_index);

    let entry = archive.by_index(index).map_err(zip_error)?;
    if entry.size() > MAX_UPDATER_EXE_BYTES {
        return Err(FirmwareError::ExtractedFileTooLarge {
            entry: name,
            limit_mb: MAX_UPDATER_EXE_BYTES / (1024 * 1024),
        });
    }
    let capacity = usize::try_from(entry.size())
        .unwrap_or(0)
        .min(8 * 1024 * 1024);
    let mut bytes = Vec::with_capacity(capacity);
    // `Read::take` enforces the limit even if the ZIP header lies about the
    // uncompressed size (the pre-check above only reads the declared size).
    let mut limited = entry.take(MAX_UPDATER_EXE_BYTES + 1);
    limited
        .read_to_end(&mut bytes)
        .map_err(|source| FirmwareError::Io {
            context: format!("extracting {name} from the updater archive"),
            source,
        })?;
    if bytes.len() as u64 > MAX_UPDATER_EXE_BYTES {
        return Err(FirmwareError::ExtractedFileTooLarge {
            entry: name,
            limit_mb: MAX_UPDATER_EXE_BYTES / (1024 * 1024),
        });
    }
    Ok((name, bytes))
}

fn zip_error(error: zip::result::ZipError) -> FirmwareError {
    FirmwareError::Zip {
        archive: "downloaded updater archive".to_string(),
        reason: error.to_string(),
    }
}

// ---------------------------------------------------------------------------
// HTML helpers (no regex dependency, no panics)
// ---------------------------------------------------------------------------

/// ASCII case-insensitive `str::find`.
fn find_ci(haystack: &str, from: usize, needle: &str) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() {
        return None;
    }
    let hay = haystack.as_bytes();
    let needle = needle.as_bytes();
    let last_start = hay.len().checked_sub(needle.len())?;
    let mut index = from;
    while index <= last_start {
        if hay[index].eq_ignore_ascii_case(&needle[0])
            && hay[index..index + needle.len()]
                .iter()
                .zip(needle)
                .all(|(left, right)| left.eq_ignore_ascii_case(right))
        {
            return Some(index);
        }
        index += 1;
    }
    None
}

/// Find the `>` that closes the tag starting at `start`, respecting quotes.
fn find_tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote: Option<u8> = None;
    let mut index = start;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(active) => {
                if byte == active {
                    quote = None;
                }
            }
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'>' => return Some(index),
                _ => {}
            },
        }
        index += 1;
    }
    None
}

/// Ranges of `<script>`, `<style>` and comment contents that must not be
/// interpreted as markup (e.g. JSON strings that contain `<a href=…>`).
fn ignored_ranges(html: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    for (open, close) in [
        ("<script", "</script>"),
        ("<style", "</style>"),
        ("<!--", "-->"),
    ] {
        let mut from = 0usize;
        while let Some(start) = find_ci(html, from, open) {
            match find_ci(html, start + open.len(), close) {
                Some(end) => {
                    ranges.push((start, end + close.len()));
                    from = end + close.len();
                }
                None => {
                    ranges.push((start, html.len()));
                    break;
                }
            }
        }
    }
    ranges.sort_unstable();
    ranges
}

fn is_ignored(index: usize, ranges: &[(usize, usize)]) -> bool {
    ranges
        .binary_search_by(|(start, end)| {
            if index < *start {
                std::cmp::Ordering::Greater
            } else if index >= *end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Extract an attribute value from a start tag, case-insensitively.
fn extract_attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let name_bytes = name.as_bytes();
    if name_bytes.is_empty() || bytes.len() < name_bytes.len() {
        return None;
    }
    let mut index = 0usize;
    while index + name_bytes.len() <= bytes.len() {
        let matches = bytes[index..index + name_bytes.len()]
            .iter()
            .zip(name_bytes)
            .all(|(left, right)| left.eq_ignore_ascii_case(right));
        let boundary_before = index == 0 || !is_attribute_name_byte(bytes[index - 1]);
        let boundary_after = index + name_bytes.len() == bytes.len()
            || !is_attribute_name_byte(bytes[index + name_bytes.len()]);
        if matches && boundary_before && boundary_after {
            let mut cursor = index + name_bytes.len();
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if cursor < bytes.len() && bytes[cursor] == b'=' {
                cursor += 1;
                while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                    cursor += 1;
                }
                if cursor >= bytes.len() {
                    return None;
                }
                let value_start;
                if bytes[cursor] == b'"' || bytes[cursor] == b'\'' {
                    let quote = bytes[cursor];
                    value_start = cursor + 1;
                    let relative_end = bytes[value_start..]
                        .iter()
                        .position(|byte| *byte == quote)?;
                    return tag.get(value_start..value_start + relative_end);
                }
                value_start = cursor;
                let mut value_end = cursor;
                while value_end < bytes.len()
                    && !bytes[value_end].is_ascii_whitespace()
                    && bytes[value_end] != b'>'
                {
                    value_end += 1;
                }
                return tag.get(value_start..value_end);
            }
        }
        index += 1;
    }
    None
}

fn is_attribute_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
}

/// The inner text of the first `</a…>` after `content_start`, tags stripped.
fn anchor_inner_text(html: &str, content_start: usize) -> Option<String> {
    let end = find_ci(html, content_start, "</a")?;
    if content_start > end || end > html.len() {
        return None;
    }
    Some(strip_tags(&html[content_start..end]))
}

/// Text of the last `<hN>…</hN>` heading in `segment`.
fn last_heading_text(segment: &str) -> Option<String> {
    let mut cursor = 0usize;
    let mut found: Option<String> = None;
    while let Some(start) = find_ci(segment, cursor, "<h") {
        let bytes = segment.as_bytes();
        let level_offset = start + 2;
        let level = *bytes.get(level_offset)?;
        if !level.is_ascii_digit() {
            cursor = start + 2;
            continue;
        }
        let Some(content_start) = find_tag_end(segment, start).map(|end| end + 1) else {
            break;
        };
        let closing = format!("</h{}", level as char);
        let Some(content_end) = find_ci(segment, content_start, &closing) else {
            cursor = content_start;
            continue;
        };
        let text = strip_tags(&segment[content_start..content_end]);
        if !text.is_empty() {
            found = Some(text);
        }
        cursor = content_end + closing.len();
    }
    found
}

/// Remove `<…>` tags and unescape HTML entities, collapsing whitespace.
fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for character in html.chars() {
        match character {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(character),
            _ => {}
        }
    }
    let unescaped = unescape_html(&out);
    unescaped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Decode the handful of HTML entities that can appear in hrefs/text.
fn unescape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semicolon) = rest.find(';') else {
            out.push_str(rest);
            return out;
        };
        let entity = &rest[1..semicolon];
        let decoded = match entity.to_ascii_lowercase().as_str() {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ => {
                if let Some(hex) = entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                } else if let Some(decimal) = entity.strip_prefix('#') {
                    decimal.parse::<u32>().ok().and_then(char::from_u32)
                } else {
                    None
                }
            }
        };
        match decoded {
            Some(character) => {
                out.push(character);
                rest = &rest[semicolon + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// If `href` points at an archive we can use (`.zip` / `.exe`), return its
/// percent-decoded file name.
fn archive_file_name(href: &str) -> Option<String> {
    let path = url_path(href);
    let file_name = path.rsplit('/').next().unwrap_or(path);
    if file_name.is_empty() {
        return None;
    }
    let decoded = percent_decode(file_name);
    let lower = decoded.to_ascii_lowercase();
    if lower.ends_with(".zip") || lower.ends_with(".exe") {
        Some(decoded)
    } else {
        None
    }
}

/// Path component of a URL (after the authority), with query/fragment removed.
fn url_path(url: &str) -> &str {
    let without_fragment = match url.find('#') {
        Some(index) => &url[..index],
        None => url,
    };
    let after_scheme = match without_fragment.find("://") {
        Some(index) => &without_fragment[index + 3..],
        None => without_fragment,
    };
    let path = match after_scheme.find('/') {
        Some(index) => &after_scheme[index..],
        None => "",
    };
    match path.find('?') {
        Some(index) => &path[..index],
        None => path,
    }
}

/// Minimal percent-decoding for file names (`%20`, `%E2%80%A6`, …).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = &text[index + 1..index + 3];
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Resolve `href` against `page_url` without pulling in a full URL crate.
///
/// Supports absolute URLs, scheme-relative (`//host/…`), root-relative
/// (`/path/…`) and path-relative (`file.zip`, `dir/file.zip`) references.
fn resolve_url(page_url: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    let lower = href.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(href.to_string());
    }
    let scheme_end = page_url.find("://")?;
    let scheme = &page_url[..scheme_end];
    let after_scheme = &page_url[scheme_end + 3..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if authority.is_empty() {
        return None;
    }
    if let Some(rest) = href.strip_prefix("//") {
        return Some(format!("{scheme}://{rest}"));
    }
    if href.starts_with('/') {
        return Some(format!("{scheme}://{authority}{href}"));
    }
    if lower.starts_with("data:") || lower.starts_with("mailto:") || lower.starts_with("#") {
        return None;
    }
    let base_path = url_path(page_url);
    let base_directory = match base_path.rfind('/') {
        Some(index) => &base_path[..=index],
        None => "/",
    };
    Some(format!("{scheme}://{authority}{base_directory}{href}"))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    /// Real page saved with `curl -sSL https://endgamegear.com/pages/op1-8k-v2-downloads`.
    const REAL_PAGE: &str = include_str!("testdata/op1-8k-v2-downloads.html");
    /// The official updater ZIP linked by that page, for manifests/docs.
    const OFFICIAL_UPDATER_ZIP_URL: &str =
        "https://img.endgamegear.com/downloads/Endgame_Gear_OP1_8k_v2_Firmware_Updater_1.10.zip";

    // -------------------------- version parsing --------------------------

    #[test]
    fn parses_tolerant_version_forms() {
        for (text, raw, major, minor) in [
            ("V1.10", "1.10", 1, 10),
            ("1.10", "1.10", 1, 10),
            ("v1.07", "1.07", 1, 7),
            ("OP1 8k v2 Firmware Updater 1.10", "1.10", 1, 10),
            (
                "Endgame_Gear_OP1_8k_v2_Firmware_Updater_1.10.zip",
                "1.10",
                1,
                10,
            ),
            (
                "Endgame_Gear_OP1_8k_v2_Configuration_Tool_v1.07.zip",
                "1.07",
                1,
                7,
            ),
            ("Firmware Update Version: V2.05 (Windows)", "2.05", 2, 5),
        ] {
            let version = parse_version(text).unwrap_or_else(|| panic!("no version in {text:?}"));
            assert_eq!(version.raw, raw, "{text:?}");
            assert_eq!(version.major, major, "{text:?}");
            assert_eq!(version.minor, minor, "{text:?}");
        }
        assert_eq!(parse_version("V1.10").unwrap().to_string(), "1.10");
        assert_eq!(parse_version("V1.10").unwrap().display(), "V1.10");
        assert_eq!(parse_version("V1.10").unwrap().canonical(), "1.10");
        let patch = parse_version("V1.10.3").unwrap();
        assert_eq!((patch.major, patch.minor, patch.patch), (1, 10, 3));
        assert_eq!(patch.canonical(), "1.10.3");
        assert_eq!(parse_version("V1.10.0").unwrap().canonical(), "1.10");
    }

    #[test]
    fn rejects_non_versions_and_dates() {
        for text in [
            "",
            "Download",
            "Windows",
            "OP1 8k v2",
            "8k",
            "2026.08.01 release notes",
            "Firmware Updater",
            "1.",
            ".10",
        ] {
            assert_eq!(parse_version(text), None, "unexpected version in {text:?}");
        }
    }

    #[test]
    fn versions_compare_numerically() {
        let v = |text: &str| parse_version(text).unwrap();
        assert!(v("1.10") > v("1.9"));
        assert!(v("1.10") > v("1.07"));
        assert!(v("2.0") > v("1.99"));
        assert_eq!(v("1.10"), v("V1.10"));
        assert_eq!(v("1.10.0"), v("1.10"));
        assert!(v("1.10.3") > v("1.10.2"));
        assert!(v("V1.10") == v("1.10"));
    }

    // -------------------------- page parsing --------------------------

    #[test]
    fn parses_real_downloads_page_fixture() {
        let releases = parse_downloads_page(REAL_PAGE, DOWNLOADS_PAGE_URL);
        eprintln!("parsed releases: {releases:#?}");
        assert_eq!(releases.len(), 2, "releases: {releases:#?}");
        assert_eq!(
            releases[0].file_name,
            "Endgame_Gear_OP1_8k_v2_Firmware_Updater_1.10.zip"
        );
        assert_eq!(releases[0].kind, ReleaseKind::FirmwareUpdater);
        assert_eq!(releases[0].version.as_deref(), Some("1.10"));
        assert_eq!(releases[0].display_version().as_deref(), Some("V1.10"));
        assert_eq!(releases[0].download_url, OFFICIAL_UPDATER_ZIP_URL);
        assert!(releases[0].download_url.starts_with("https://"));
        assert_eq!(
            releases[1].file_name,
            "Endgame_Gear_OP1_8k_v2_Configuration_Tool_v1.07.zip"
        );
        assert_eq!(releases[1].kind, ReleaseKind::ConfigurationTool);
        assert_eq!(releases[1].version.as_deref(), Some("1.07"));
        // The Quick Start Guide (PDF) and EULA (PDF) must not be picked up.
        assert!(releases
            .iter()
            .all(|release| release.kind != ReleaseKind::Other));
    }

    #[test]
    fn selects_newest_update_from_real_page() {
        let releases = parse_downloads_page(REAL_PAGE, DOWNLOADS_PAGE_URL);
        assert_eq!(select_newest_update("V1.10", &releases), None);
        assert_eq!(select_newest_update("V1.11", &releases), None);
        let newer = select_newest_update("V1.09", &releases).expect("1.10 is newer than 1.09");
        assert_eq!(newer.version.as_deref(), Some("1.10"));
        let update = select_newest_update("V1.07", &releases).expect("1.10 is newer than 1.07");
        assert_eq!(update.version.as_deref(), Some("1.10"));
        assert_eq!(update.kind, ReleaseKind::FirmwareUpdater);
        assert_eq!(select_newest_update("garbage", &releases), Some(update));
        assert_eq!(
            select_newest_update("", &releases).map(|release| release.file_name),
            Some("Endgame_Gear_OP1_8k_v2_Firmware_Updater_1.10.zip".to_string())
        );
    }

    #[test]
    fn resolves_relative_urls_and_reads_heading_versions() {
        let html = r#"
            <html><body>
            <h2>Downloads</h2>
            <h3 class="h6">Firmware Update Version: V3.2 (Windows)</h3>
            <a href="/downloads/Firmware_Updater_3.2.zip">Download</a>
            <a href='files/Firmware_Updater_3.1.zip'>Older</a>
            <a href=//cdn.example.com/downloads/Endgame_Firmware_Updater_3.0.zip?x=1&amp;y=2>Mirror</a>
            <a href="/downloads/updater-latest.zip">Download</a>
            </body></html>
        "#;
        let releases = parse_downloads_page(html, DOWNLOADS_PAGE_URL);
        assert_eq!(releases.len(), 4, "releases: {releases:#?}");
        assert_eq!(
            releases[0].download_url,
            "https://endgamegear.com/downloads/Firmware_Updater_3.2.zip"
        );
        assert_eq!(releases[0].version.as_deref(), Some("3.2"));
        assert_eq!(
            releases[1].download_url,
            "https://endgamegear.com/pages/files/Firmware_Updater_3.1.zip"
        );
        assert_eq!(releases[1].version.as_deref(), Some("3.1"));
        // Scheme-relative URL keeps the page scheme and unescapes &amp;.
        assert_eq!(
            releases[2].download_url,
            "https://cdn.example.com/downloads/Endgame_Firmware_Updater_3.0.zip?x=1&y=2"
        );
        assert_eq!(releases[2].file_name, "Endgame_Firmware_Updater_3.0.zip");
        // Version may come from the nearest heading when the file name has none.
        assert_eq!(releases[3].file_name, "updater-latest.zip");
        assert_eq!(releases[3].version.as_deref(), Some("3.2"));
        assert_eq!(releases[3].kind, ReleaseKind::FirmwareUpdater);
    }

    #[test]
    fn ignores_scripts_comments_and_unrelated_links() {
        let html = r##"
            <script>var fake = '<a href="https://evil.example/Firmware_Updater_9.9.zip">x</a>';</script>
            <!-- <a href="/downloads/Firmware_Updater_8.8.zip">comment</a> -->
            <a href="/pages/support">Support</a>
            <a href="/downloads/quick-start.pdf">Quick Start Guide</a>
            <a href="#top">Top</a>
            <a href="javascript:void(0)">Nope</a>
            <a href="/downloads/Firmware_Updater_1.1.zip">Real</a>
        "##;
        let releases = parse_downloads_page(html, DOWNLOADS_PAGE_URL);
        assert_eq!(releases.len(), 1, "releases: {releases:#?}");
        assert_eq!(releases[0].file_name, "Firmware_Updater_1.1.zip");
        assert_eq!(
            releases[0].download_url,
            "https://endgamegear.com/downloads/Firmware_Updater_1.1.zip"
        );
    }

    #[test]
    fn empty_and_malformed_html_yield_no_releases_without_panicking() {
        for html in [
            "",
            "plain text without any anchors",
            "<a href=",
            "<a href='/x/Firmware_Updater_1.1.zip",
            "<h3>Firmware Update Version: V1.10",
            "<script>never closed <a href='/x/Firmware_Updater_1.1.zip'>",
            "<a>no href</a>",
            "<a href=''>empty</a>",
            "<a href='/x/no-extension'>no extension</a>",
        ] {
            let releases = parse_downloads_page(html, DOWNLOADS_PAGE_URL);
            assert!(
                releases.is_empty(),
                "expected no releases for {html:?}, got {releases:?}"
            );
        }
        // A broken page URL cannot resolve relative links; no panic.
        assert!(
            parse_downloads_page("<a href='/x/Firmware_Updater_1.1.zip'>x</a>", "not a url")
                .is_empty()
        );
    }

    #[test]
    fn deduplicates_repeated_links_and_handles_entities() {
        let html = r#"
            <a href="https://example.com/a/Firmware_Updater_1.10.zip">one</a>
            <a href="https://example.com/a/Firmware_Updater_1.10.zip">duplicate</a>
            <a href="https://example.com/a/Firmware&#95;Updater_1.09.zip">entity in name</a>
            <a href="https://example.com/a/My%20Firmware_Updater_2.00.zip">encoded space</a>
        "#;
        let releases = parse_downloads_page(html, DOWNLOADS_PAGE_URL);
        assert_eq!(releases.len(), 3, "releases: {releases:#?}");
        assert_eq!(releases[0].file_name, "Firmware_Updater_1.10.zip");
        assert_eq!(releases[1].file_name, "Firmware_Updater_1.09.zip");
        assert_eq!(releases[2].file_name, "My Firmware_Updater_2.00.zip");
        assert_eq!(releases[2].version.as_deref(), Some("2.00"));
    }

    #[test]
    fn classifies_release_kinds() {
        assert_eq!(
            ReleaseKind::from_file_name("Endgame_Gear_OP1_8k_v2_Firmware_Updater_1.10.zip"),
            ReleaseKind::FirmwareUpdater
        );
        assert_eq!(
            ReleaseKind::from_file_name("Endgame Firmware Update 1.10.zip"),
            ReleaseKind::FirmwareUpdater
        );
        assert_eq!(
            ReleaseKind::from_file_name("Endgame_Gear_OP1_8k_v2_Configuration_Tool_v1.07.zip"),
            ReleaseKind::ConfigurationTool
        );
        assert_eq!(
            ReleaseKind::from_file_name("random-tools.zip"),
            ReleaseKind::Other
        );
        assert_eq!(ReleaseKind::FirmwareUpdater.label(), "Firmware updater");
    }

    #[test]
    fn no_firmware_release_is_not_an_update() {
        let releases = vec![ReleaseInfo {
            version: Some("1.07".to_string()),
            file_name: "Endgame_Gear_OP1_8k_v2_Configuration_Tool_v1.07.zip".to_string(),
            download_url: "https://example.com/tool.zip".to_string(),
            kind: ReleaseKind::ConfigurationTool,
        }];
        assert_eq!(select_newest_update("V1.00", &releases), None);
        assert_eq!(select_newest_update("V1.00", &[]), None);
    }

    // -------------------------- HTML helpers --------------------------

    #[test]
    fn html_helpers_are_robust() {
        assert_eq!(unescape_html("a&amp;b"), "a&b");
        assert_eq!(unescape_html("&lt;tag&gt;"), "<tag>");
        assert_eq!(unescape_html("&#65;&#x42;"), "AB");
        assert_eq!(unescape_html("100% & more"), "100% & more");
        assert_eq!(unescape_html("&unknown;"), "&unknown;");
        assert_eq!(unescape_html("no entities"), "no entities");
        assert_eq!(
            resolve_url(DOWNLOADS_PAGE_URL, "//cdn.example.com/x.zip").unwrap(),
            "https://cdn.example.com/x.zip"
        );
        assert_eq!(
            resolve_url(DOWNLOADS_PAGE_URL, "https://a.example/x.zip").unwrap(),
            "https://a.example/x.zip"
        );
        assert_eq!(
            resolve_url(DOWNLOADS_PAGE_URL, "/x.zip").unwrap(),
            "https://endgamegear.com/x.zip"
        );
        assert_eq!(
            resolve_url(DOWNLOADS_PAGE_URL, "x.zip").unwrap(),
            "https://endgamegear.com/pages/x.zip"
        );
        assert_eq!(resolve_url("not a url", "x.zip"), None);
        assert_eq!(resolve_url(DOWNLOADS_PAGE_URL, "data:text/plain,x"), None);
        assert_eq!(percent_decode("My%20File%2Ezip"), "My File.zip");
        assert_eq!(percent_decode("no-encoding"), "no-encoding");
        assert_eq!(percent_decode("broken%zz"), "broken%zz");
        assert_eq!(
            url_path("https://a.example/path/x.zip?q=1#frag"),
            "/path/x.zip"
        );
        assert_eq!(url_path("https://a.example"), "");
        assert_eq!(strip_tags("<b> Fancy</b>\n<link> title "), "Fancy title");
        assert_eq!(
            last_heading_text("<h3>Firmware V1.10</h3>").unwrap(),
            "Firmware V1.10"
        );
        assert_eq!(
            last_heading_text("<h3>one</h3><h2>two</h2>").unwrap(),
            "two"
        );
        assert_eq!(last_heading_text("no heading"), None);
    }

    // -------------------------- ZIP extraction --------------------------

    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let cursor = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, contents) in entries {
            writer.start_file(*name, options).expect("start zip entry");
            writer.write_all(contents).expect("write zip entry");
        }
        writer.finish().expect("finish zip").into_inner()
    }

    #[test]
    fn extracts_exe_from_official_style_zip() {
        let exe_bytes = b"MZ fake updater binary for tests";
        let zip = build_zip(&[
            ("changelog_readme.txt", b"Version 1.10"),
            (
                "Endgame Gear OP1 8k v2 Firmware Updater 1.10.exe",
                exe_bytes,
            ),
        ]);
        let (name, bytes) = extract_updater_exe_from_zip(&zip).expect("extract exe");
        assert_eq!(name, "Endgame Gear OP1 8k v2 Firmware Updater 1.10.exe");
        assert_eq!(bytes, exe_bytes);
    }

    #[test]
    fn zip_without_exe_is_rejected() {
        let zip = build_zip(&[("readme.txt", b"nothing here")]);
        assert!(matches!(
            extract_updater_exe_from_zip(&zip).unwrap_err(),
            FirmwareError::UpdaterExeMissing
        ));
        let nested = build_zip(&[("sub/dir/tool.exe", b"MZ")]);
        assert_eq!(
            extract_updater_exe_from_zip(&nested).unwrap().0,
            "sub/dir/tool.exe"
        );
    }

    #[test]
    fn malformed_zip_is_rejected_without_panicking() {
        for bytes in [&b""[..], b"not a zip", &[0x50, 0x4B, 0x03, 0x04, 0x00][..]] {
            assert!(matches!(
                extract_updater_exe_from_zip(bytes).unwrap_err(),
                FirmwareError::Zip { .. }
            ));
        }
        // Truncated valid archive.
        let zip = build_zip(&[("updater.exe", b"MZ payload")]);
        let truncated = &zip[..zip.len() / 2];
        assert!(extract_updater_exe_from_zip(truncated).is_err());
    }

    // -------------------------- network (ignored offline) --------------------------

    #[test]
    #[ignore = "requires network access to endgamegear.com"]
    fn live_downloads_page_contains_firmware_updater() {
        let html = fetch_downloads_page().expect("fetch downloads page");
        assert!(
            html.len() > 10_000,
            "page looks too small: {} bytes",
            html.len()
        );
        let releases = parse_downloads_page(&html, DOWNLOADS_PAGE_URL);
        eprintln!("live releases: {releases:#?}");
        let firmware = releases
            .iter()
            .find(|release| release.is_firmware())
            .expect("a firmware updater release");
        assert!(firmware.download_url.starts_with("https://"));
        assert!(firmware.version.is_some());
        // The published updater is at least 1.10 (the reverse-engineered one).
        let version = firmware.parsed_version().expect("parsed version");
        assert!(
            version >= parse_version("1.10").unwrap(),
            "published version unexpectedly old: {version}"
        );
        // Checking for an update must never panic on the live page.
        let _ = check_for_update("V1.00").expect("update check");
    }

    #[test]
    #[ignore = "requires network access and downloads the official updater ZIP (~1 MiB)"]
    fn live_updater_zip_contains_extractable_fwfile() {
        let html = fetch_downloads_page().expect("fetch downloads page");
        let releases = parse_downloads_page(&html, DOWNLOADS_PAGE_URL);
        let firmware = releases
            .into_iter()
            .find(ReleaseInfo::is_firmware)
            .expect("firmware release");
        let zip_bytes =
            download_bytes(&firmware.download_url, 16).expect("download updater archive");
        eprintln!(
            "downloaded {} bytes from {}",
            zip_bytes.len(),
            firmware.download_url
        );
        assert!(zip_bytes.len() > 100_000);
        let (exe_name, exe_bytes) =
            extract_updater_exe_from_zip(&zip_bytes).expect("extract updater exe");
        eprintln!("extracted {exe_name}: {} bytes", exe_bytes.len());
        assert!(
            exe_bytes.len() > 1_000_000,
            "updater exe suspiciously small"
        );
        assert_eq!(&exe_bytes[..2], b"MZ");

        let pe = crate::firmware::pe::PeFile::parse(&exe_bytes).expect("PE parse");
        let firmware_blob = pe
            .resource_bytes(
                crate::firmware::pe::FWFILE_RESOURCE_TYPE,
                crate::firmware::pe::FWFILE_OFFICIAL_RESOURCE_ID,
            )
            .expect("FWFILE resource");
        assert_eq!(firmware_blob.len(), crate::firmware::image::FIRMWARE_SIZE);
        eprintln!("live FWFILE #140: {} bytes", firmware_blob.len());
    }
}
