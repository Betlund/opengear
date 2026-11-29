//! Firmware update support for the Endgame Gear OP1 8k v2.
//!
//! # ⚠️ Safety warning — flashing is destructive and irreversible ⚠️
//!
//! Everything in this module exists to update the mouse firmware. A wrongly
//! timed or wrongly framed `SET_FEATURE` while the mouse is in ISP/bootloader
//! mode (USB product ID `0x1977`) can leave the device unusable until it is
//! recovered with the official Windows updater. There is **no automatic
//! invocation** of [`bootloader::flash_firmware`] anywhere in this crate, and
//! the GUI additionally gates it behind the `firmware-updater` Cargo feature
//! plus an explicit end-user confirmation dialog.
//!
//! This module itself does **no hardware I/O**. [`bootloader::flash_firmware`]
//! is written against the [`bootloader::DeviceProvider`] /
//! [`bootloader::FlashTransport`] traits; the real implementation lives in the
//! device layer and must not be built, let alone run, until the protocol has
//! been reviewed and real-hardware flashing has been explicitly approved.
//! All tests in this module run against an in-memory fake device.
//!
//! # Layout
//!
//! * [`image`] — validates the 65 × 1024 B firmware blob and computes the
//!   per-block / whole-image checksums used by the bootloader protocol.
//! * [`pe`] — minimal read-only PE32/PE32+ resource parser used to pull the
//!   `FWFILE` resource out of the official updater executable (and the
//!   `VS_VERSION_INFO` string table for its version number).
//! * [`release`] — talks to the official downloads page over HTTPS (via
//!   libcurl), parses the release list, downloads the updater ZIP and extracts
//!   the executable from it.
//! * [`bootloader`] — the ISP flashing state machine from the reverse
//!   engineering document `03-firmware-updater-protocol.md`.
//!
//! Protocol reference: `docs/03-firmware-updater-protocol.md` in the local
//! reverse-engineering archive. All offsets, command bytes and delays below
//! are byte-for-byte ports of the official Firmware Updater 1.10.

pub mod bootloader;
pub mod image;
pub mod pe;
pub mod release;

pub use bootloader::{
    flash_firmware, DeviceProvider, FlashOutcome, FlashPhase, FlashProgress, FlashTransport, Timing,
};
pub use image::{
    block_checksum16, parse_firmware_bytes, FirmwareImage, BLOCK_COUNT, BLOCK_SIZE, FIRMWARE_SIZE,
};
pub use pe::{PeFile, PeResource, ResourceId, FWFILE_OFFICIAL_RESOURCE_ID, FWFILE_RESOURCE_TYPE};
pub use release::{
    check_for_update, download_bytes, extract_updater_exe_from_zip, fetch_downloads_page,
    parse_downloads_page, parse_version, select_newest_update, FirmwareVersion, ReleaseInfo,
    ReleaseKind, DOWNLOADS_PAGE_URL,
};

/// Actionable recovery text returned when a flash failure may have left the
/// mouse in bootloader (ISP) mode.
///
/// This is the equivalent of step D of the official updater flow: re-enumerate,
/// verify the firmware, and fall back to the official tool if the open-source
/// updater cannot recover the device. It deliberately never suggests
/// "just try again" without first replugging: a failed ISP session must be
/// treated as an unknown device state.
pub const BOOTLOADER_RECOVERY_HINT: &str = "\
The mouse may still be in bootloader (ISP) mode (USB PID 0x1977) with an \
incomplete firmware image. Unplug it, wait about five seconds, then plug it \
back in. If it still enumerates as 0x1977, unplug it again and re-run the \
update from the beginning. If that keeps failing, recover the device with the \
official Endgame Gear Firmware Updater on Windows before using it again. Do \
not leave the mouse sitting in bootloader mode.";

/// Extract the validated firmware image embedded in an official updater
/// executable.
///
/// This is the read-only static-analysis path used by the open-source updater:
/// the official `.exe` is parsed (never executed), `FWFILE #140` (`0x8C`) is
/// copied out of its `.rsrc` section, and the blob is validated against the
/// `65 × 1024 B` size and the tool's checksum rules.
///
/// The image's [`version`](image::FirmwareImage::version) is left as `None`:
/// the PE `FileVersion` is the *updater build* version (e.g. `1.1.0.0` for
/// updater "1.10"), not the mouse firmware version. Callers that know the
/// release version (see [`release`]) should attach it with
/// [`FirmwareImage::with_version`] so the post-flash version check can verify
/// it.
pub fn firmware_image_from_updater_exe(
    exe_bytes: &[u8],
) -> Result<image::FirmwareImage, FirmwareError> {
    let pe = pe::PeFile::parse(exe_bytes)?;
    let bytes: Vec<u8> = pe.resource_bytes(FWFILE_RESOURCE_TYPE, FWFILE_OFFICIAL_RESOURCE_ID)?;
    let mut firmware = image::parse_firmware_bytes(&bytes)?;
    firmware.source =
        format!("FWFILE #{FWFILE_OFFICIAL_RESOURCE_ID} from the official updater executable");
    Ok(firmware)
}

/// Errors produced by the firmware update stack.
///
/// Every message is written to be shown directly to an end user: it says what
/// went wrong and, where a recovery step exists, what to do about it. Use
/// [`FirmwareError::recovery_hint`] (or
/// [`message_with_recovery`](FirmwareError::message_with_recovery)) to append
/// the device-recovery instructions for failures that may leave the mouse in
/// bootloader mode.
#[derive(Debug, thiserror::Error)]
pub enum FirmwareError {
    /// The firmware blob is empty.
    #[error(
        "the firmware image is empty; refusing to flash \
         (expected exactly {FIRMWARE_SIZE} bytes = {BLOCK_COUNT} blocks of {BLOCK_SIZE} bytes)"
    )]
    EmptyImage,

    /// The firmware blob has the wrong number of bytes.
    #[error(
        "the firmware image is {actual} bytes but the OP1 8k v2 bootloader only accepts \
         exactly {expected} bytes ({blocks} blocks of {block_size} bytes); \
         this does not look like an OP1 8k v2 firmware image"
    )]
    InvalidImageSize {
        /// Size of the supplied image.
        actual: usize,
        /// Required size ([`FIRMWARE_SIZE`]).
        expected: usize,
        /// Required number of blocks ([`BLOCK_COUNT`]).
        blocks: u8,
        /// Required block size ([`BLOCK_SIZE`]).
        block_size: usize,
    },

    /// The image metadata (block count/size) does not describe a valid image.
    #[error("invalid firmware image metadata: {0}; refusing to flash")]
    InvalidImage(String),

    /// The host-side 32-bit byte-sum of the image does not match the recorded
    /// value. The bootloader would reject it; refuse before touching the device.
    #[error(
        "firmware image checksum mismatch: recorded 0x{expected:08X} but the {actual_bytes} \
         image bytes sum to 0x{actual:08X}; the file is corrupt or was modified — re-download it"
    )]
    ImageChecksumMismatch {
        /// Checksum recorded in the [`FirmwareImage`] value.
        expected: u32,
        /// Checksum computed over the current bytes.
        actual: u32,
        /// Number of bytes that were summed.
        actual_bytes: usize,
    },

    /// The image's SHA-256 does not match its bytes.
    #[error(
        "firmware image SHA-256 mismatch: recorded {expected} but the bytes hash to {actual}; \
         the file is corrupt or was modified — re-download it"
    )]
    ImageSha256Mismatch {
        /// SHA-256 recorded in the [`FirmwareImage`] value.
        expected: String,
        /// SHA-256 computed over the current bytes.
        actual: String,
    },

    /// A local file could not be read.
    #[error("I/O error while {context}: {source}")]
    Io {
        /// What was being attempted, e.g. `reading firmware file /tmp/fw.bin`.
        context: String,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The HTTPS request failed (network, TLS, timeout, …).
    #[error("HTTP request for {url} failed: {message}")]
    Http {
        /// Requested URL.
        url: String,
        /// libcurl error description.
        message: String,
    },

    /// The server answered with a non-success status code.
    #[error("unexpected HTTP status {status} while downloading {url}")]
    HttpStatus {
        /// Requested URL.
        url: String,
        /// HTTP status code returned by the server.
        status: u32,
    },

    /// The download exceeded the configured safety limit.
    #[error(
        "the download from {url} is larger than the {limit_mb} MiB safety limit; \
         refusing to buffer it in memory"
    )]
    DownloadTooLarge {
        /// Requested URL.
        url: String,
        /// Limit in MiB that was exceeded.
        limit_mb: u64,
    },

    /// The downloads page did not contain any firmware updater release.
    #[error(
        "no firmware updater download was found on {url}; the page may have changed — \
         open it in a browser to check for a manual download"
    )]
    NoFirmwareRelease {
        /// Page URL that was parsed.
        url: String,
    },

    /// A network response was not valid UTF-8 where text was expected.
    #[error("expected UTF-8 text for {context} but the response contained invalid bytes")]
    Utf8 {
        /// What was being decoded, e.g. `the downloads page`.
        context: String,
    },

    /// The ZIP archive could not be parsed.
    #[error(
        "the downloaded archive is not a readable ZIP file ({reason}); \
         the download may be incomplete or the page may link to another format — \
         download it manually from {archive}"
    )]
    Zip {
        /// What was being read, usually a URL or a file name.
        archive: String,
        /// Underlying ZIP error description.
        reason: String,
    },

    /// A file inside the downloaded ZIP is implausibly large.
    #[error(
        "the ZIP entry {entry} is larger than the {limit_mb} MiB safety limit; \
         refusing to extract it"
    )]
    ExtractedFileTooLarge {
        /// Entry name inside the archive.
        entry: String,
        /// Limit in MiB that was exceeded.
        limit_mb: u64,
    },

    /// The downloaded ZIP does not contain the updater executable.
    #[error(
        "the ZIP archive does not contain a firmware updater .exe; \
         download the current updater manually from the official downloads page"
    )]
    UpdaterExeMissing,

    /// The PE file is malformed or uses an unsupported layout.
    #[error("invalid PE file: {0}")]
    InvalidPe(String),

    /// The requested PE resource does not exist.
    #[error("the PE file has no {kind} resource with numeric ID {id}")]
    ResourceNotFound {
        /// Resource type name, e.g. `FWFILE`.
        kind: String,
        /// Numeric resource ID, e.g. 140.
        id: u32,
    },

    /// A device/provider failure reported by the hardware layer.
    #[error("device error: {0}")]
    Device(String),

    /// The bootloader (PID 0x1977) never enumerated.
    #[error(
        "the mouse did not enter bootloader mode within {timeout_ms} ms; \
         unplug it, plug it back in, and try again"
    )]
    BootloaderTimeout {
        /// How long the updater waited, in milliseconds.
        timeout_ms: u64,
    },

    /// The enter-bootloader command was sent but the mouse never acknowledged
    /// it within the retry budget.
    #[error(
        "the mouse did not acknowledge the enter-bootloader request ({attempts} status reads, \
         last status 0x{last_status:02X}); unplug it, plug it back in and try again"
    )]
    EnterBootloaderRejected {
        /// Number of status reads that were made.
        attempts: u32,
        /// Status byte of the last status response.
        last_status: u8,
    },

    /// The device returned a byte sequence that does not match the protocol.
    #[error("the mouse returned an unexpected response while {context}: {detail}")]
    MalformedResponse {
        /// What the updater was doing, e.g. `reading the block write status`.
        context: String,
        /// What was wrong with the response.
        detail: String,
    },

    /// The device did not report a firmware version after flashing.
    #[error(
        "the mouse came back after flashing but did not report a firmware version, so the \
         update cannot be confirmed; replug it and check the version in the main window"
    )]
    MissingDeviceVersion,

    /// The mouse never came back in working mode (PID 0x1978).
    #[error(
        "the mouse did not return to working mode within {timeout_ms} ms after the firmware was \
         committed; it may still be in bootloader mode"
    )]
    WorkingModeTimeout {
        /// How long the updater waited, in milliseconds.
        timeout_ms: u64,
    },

    /// The device answered a command with an unexpected status byte.
    #[error(
        "the mouse rejected the {operation} command with status 0x{status:02X} \
         (expected 0x{expected:02X})"
    )]
    DeviceStatus {
        /// Human-readable operation name.
        operation: &'static str,
        /// Status byte returned by the device.
        status: u8,
        /// Expected status byte ([`crate::protocol::constants::STATUS_OK`]).
        expected: u8,
    },

    /// `BLDR_START` (erase) was never acknowledged.
    #[error(
        "the bootloader did not acknowledge the erase/start command within {timeout_ms} ms; \
         the mouse may have reset — unplug it and start over"
    )]
    StartNotAcknowledged {
        /// Busy-poll timeout in milliseconds.
        timeout_ms: u64,
    },

    /// A block written to the device failed read-back verification for the
    /// whole retry window.
    #[error(
        "firmware block {block} of {block_count} (flash address 0x{addr:04X}) failed \
         verification {attempts} times in {window_ms} ms ({detail}); \
         the flash did not accept the data — replug the mouse and retry the whole update"
    )]
    BlockVerifyFailed {
        /// Zero-based block index.
        block: u32,
        /// Total number of blocks in the image ([`BLOCK_COUNT`]).
        block_count: u32,
        /// Device flash address of that block (`0x34 + index`).
        addr: u16,
        /// Number of write/read-back attempts.
        attempts: u32,
        /// Retry window in milliseconds.
        window_ms: u64,
        /// Which part of the read-back differed.
        detail: String,
    },

    /// The device-reported whole-image checksum does not match the host value.
    #[error(
        "the firmware image checksum reported back by the bootloader is 0x{actual:08X} \
         but the host sent 0x{expected:08X}; the image in flash is incomplete — \
         replug the mouse and retry the whole update"
    )]
    FinalChecksumMismatch {
        /// Host-side total checksum.
        expected: u32,
        /// Device-reported total checksum.
        actual: u32,
    },

    /// `BLDR_COMPLETE` was never acknowledged.
    #[error(
        "the bootloader did not acknowledge the final commit command after {attempts} attempts \
         (last status 0x{last_status:02X}); the mouse may have rebooted already — unplug it and \
         check whether it is still in bootloader mode"
    )]
    CompleteNotAcknowledged {
        /// Number of attempts that were made.
        attempts: u32,
        /// Status byte of the last response.
        last_status: u8,
    },

    /// The firmware version reported after flashing does not match the image.
    #[error(
        "the mouse reports firmware version {actual:?} after flashing but the image expects \
         {expected:?}; the update may not have been applied"
    )]
    VersionMismatch {
        /// Version expected from the image.
        expected: String,
        /// Version reported by the device.
        actual: String,
    },

    /// The user cancelled the update.
    #[error(
        "the firmware update was cancelled; if it was cancelled after the erase started, \
         the mouse may need to be re-flashed"
    )]
    Cancelled,

    /// A generic flashing failure with a pre-formatted, user-facing message.
    #[error("{message}")]
    Flash {
        /// Complete user-facing description.
        message: String,
    },
}

impl FirmwareError {
    /// Recovery instructions for failures that may leave the mouse in
    /// bootloader mode, or `None` for errors that are purely host-side.
    ///
    /// The GUI should show this text together with the error message when it is
    /// `Some`, and keep the update dialog open so the user can retry.
    pub fn recovery_hint(&self) -> Option<&'static str> {
        match self {
            // Purely host-side: the mouse was never touched.
            Self::EmptyImage
            | Self::InvalidImageSize { .. }
            | Self::InvalidImage(_)
            | Self::ImageChecksumMismatch { .. }
            | Self::ImageSha256Mismatch { .. }
            | Self::Io { .. }
            | Self::Http { .. }
            | Self::HttpStatus { .. }
            | Self::DownloadTooLarge { .. }
            | Self::NoFirmwareRelease { .. }
            | Self::Utf8 { .. }
            | Self::Zip { .. }
            | Self::ExtractedFileTooLarge { .. }
            | Self::UpdaterExeMissing
            | Self::InvalidPe(_)
            | Self::ResourceNotFound { .. }
            | Self::MissingDeviceVersion => None,
            // The device was (or may still be) in bootloader mode.
            Self::Device(_)
            | Self::MalformedResponse { .. }
            | Self::EnterBootloaderRejected { .. }
            | Self::BootloaderTimeout { .. }
            | Self::WorkingModeTimeout { .. }
            | Self::DeviceStatus { .. }
            | Self::StartNotAcknowledged { .. }
            | Self::BlockVerifyFailed { .. }
            | Self::FinalChecksumMismatch { .. }
            | Self::CompleteNotAcknowledged { .. }
            | Self::VersionMismatch { .. }
            | Self::Cancelled
            | Self::Flash { .. } => Some(BOOTLOADER_RECOVERY_HINT),
        }
    }

    /// The user-facing error message, with the recovery instructions appended
    /// when this failure may leave the device in bootloader mode.
    pub fn message_with_recovery(&self) -> String {
        match self.recovery_hint() {
            Some(hint) => format!("{self}\n\nRecovery: {hint}"),
            None => self.to_string(),
        }
    }
}
