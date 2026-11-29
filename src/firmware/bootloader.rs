//! ISP/bootloader flashing state machine for the OP1 8k v2.
//!
//! # ⚠️ This code can brick the mouse ⚠️
//!
//! A faithful port of `docs/03-firmware-updater-protocol.md` (stage A–D) from
//! the official Firmware Updater 1.10. The mouse must be in bootloader mode
//! (USB PID `0x1977`) for every command except the initial enter-bootloader
//! request. Writes are followed by reads and byte-for-byte verification; a
//! failure there aborts the update rather than pretending success.
//!
//! This module deliberately contains **no hardware I/O**. It drives abstract
//! [`DeviceProvider`] / [`FlashTransport`] traits, so the complete protocol can
//! be (and is, in the unit tests below) simulated with an in-memory fake
//! device. The real provider belongs in the device layer and must not be used
//! against hardware until this protocol has been reviewed and the user has
//! explicitly approved flashing a physical mouse.
//!
//! # Protocol summary (from the official updater)
//!
//! ```text
//! working mode (0x1978)
//!   SET_FEATURE 0xA1 [A1 3A 00 00 | 00 5A A5 32 | 00 …]     enter bootloader
//!   GET_FEATURE 0xA1 (status 0x01 ack, up to 9 attempts, attempt*2 ms apart)
//! wait for PID 0x1977, settle 1000 ms
//! bootloader mode (0x1977)
//!   SET_FEATURE 0xA0 1041 B, cmd 0x03: [16]=65 blocks, [17..21]=sum32 LE  (erase)
//!   wait 3000 ms, GET_FEATURE 0xA1 until status 0x01, settle 500 ms
//!   for block_idx in 0..65:
//!     SET_FEATURE cmd 0x06: addr=0x34+idx, [4..6]=sum16(block), 1024 B at [16..]
//!     wait 50 ms, GET_FEATURE 0xA1 status
//!     SET_FEATURE cmd 0x07: [2]=addr & 0xFF
//!     wait 50 ms, GET_FEATURE 0xA0 1041 B: status/checksum/1024 B compare
//!     retry within 2000 ms, 90 ms between blocks
//!   SET_FEATURE 0xA1 [A1 08 34 74 …]   whole-image checksum query
//!   wait 100 ms, GET_FEATURE 0xA1: [16..20] == sum32
//!   SET_FEATURE 0xA1 [A1 09 …]         BLDR_COMPLETE (up to 10 retries, 50 ms)
//! wait for PID 0x1978 (up to 16000 ms), read version, factory reset (0x13)
//! ```
//!
//! Errors that can occur after the mouse entered bootloader mode carry
//! [`crate::firmware::BOOTLOADER_RECOVERY_HINT`] in their user-facing message so
//! the GUI can show concrete recovery steps instead of a generic failure.

use std::time::Duration;

use crate::protocol::constants::{
    BLDR_BLOCK_INTERVAL_MS, BLDR_BUSY_POLL_TIMEOUT_MS, CMD_BLDR_CHECKSUM, CMD_BLDR_COMPLETE,
    CMD_BLDR_READ_BLOCK, CMD_BLDR_START, CMD_BLDR_WRITE_BLOCK, CMD_ENTER_BOOTLOADER,
    LONG_HEADER_SIZE, REPORT_ID_LONG, REPORT_ID_SHORT, REPORT_SIZE_LONG, REPORT_SIZE_SHORT,
    STATUS_BUSY, STATUS_BUSY_BOOTLOADER, STATUS_OK, WAIT_BLDR_CHECKSUM_MS, WAIT_BLDR_COMPLETE_MS,
    WAIT_BLDR_READ_MS, WAIT_BLDR_START_MS, WAIT_BLDR_WRITE_MS, WAIT_FACTORY_RESET_MS,
};

use super::image::{block_checksum16, FirmwareImage, BLOCK_COUNT, BLOCK_SIZE, FIRMWARE_SIZE};
use super::FirmwareError;

/// First flash block address: block `0` is written to `0x34` (`52 KiB`), block
/// `64` to `0x74`. `BLDR_START` counts blocks, the checksum query uses the
/// inclusive address range `0x34..=0x33 + block_count`.
pub const FLASH_BLOCK_ADDR_BASE: u16 = 0x34;

/// Magic bytes `[4..8]` of the enter-bootloader command (`0x32A55A00` LE).
pub const ENTER_BOOTLOADER_MAGIC: [u8; 4] = [0x00, 0x5A, 0xA5, 0x32];

/// How long the official updater waits for PID `0x1977` to enumerate
/// (stage A: "最长等待 4500..10000 ms"; the conservative upper bound is used).
const BOOTLOADER_ENUMERATION_TIMEOUT_MS: u64 = 10_000;
/// Extra settle time after the bootloader enumerated (stage A: `+1000 ms`).
const BOOTLOADER_SETTLE_MS: u64 = 1_000;
/// Delay step for enter-bootloader acknowledgement retries (`retry * 2 ms`).
const ENTER_ACK_STEP_MS: u64 = 2;
/// Settle time after `BLDR_START` was acknowledged (stage B: `+500 ms`).
const START_SETTLE_MS: u64 = 500;
/// Retry window for a single block before giving up (stage C: `2000 ms`).
const BLOCK_RETRY_WINDOW_MS: u64 = 2_000;
/// How long the official updater waits for PID `0x1978` to come back
/// (stage D: `16000 ms`).
const WORKING_RETURN_TIMEOUT_MS: u64 = 16_000;

/// Transport abstraction used by the flashing state machine.
///
/// Mirrors the two HID feature-report operations of the official tool:
/// `HidD_SetFeature` and `HidD_GetFeature`. Implementations must be
/// synchronous; the state machine performs all timing itself.
pub trait FlashTransport {
    /// Send one feature report (`HIDIOCSFEATURE`).
    ///
    /// `report` includes the report ID as its first byte, exactly like the
    /// `HidD_SetFeature` buffer of the Windows tool.
    fn set_feature(&mut self, report: &[u8]) -> Result<(), FirmwareError>;

    /// Read one feature report (`HIDIOCGFEATURE`).
    ///
    /// `report_id` is the expected report ID (`0xA1` short / `0xA0` long);
    /// `len` is the full buffer size including the report ID byte (`64` or
    /// `1041`). Implementations return the response bytes (report ID first).
    fn get_feature(&mut self, report_id: u8, len: usize) -> Result<Vec<u8>, FirmwareError>;
}

/// Discovery/open/control abstraction for the mouse firmware update.
///
/// The device layer implements this on top of hidraw: [`open_working`] opens
/// the configuration interface of PID `0x1978`, [`open_bootloader`] opens PID
/// `0x1977`, and the wait helpers poll udev/sysfs until the new PID enumerates.
///
/// [`open_working`]: DeviceProvider::open_working
/// [`open_bootloader`]: DeviceProvider::open_bootloader
pub trait DeviceProvider {
    /// Open the mouse in application/working mode (PID `0x1978`).
    fn open_working(&mut self) -> Result<Box<dyn FlashTransport>, FirmwareError>;

    /// Open the mouse in bootloader/ISP mode (PID `0x1977`).
    fn open_bootloader(&mut self) -> Result<Box<dyn FlashTransport>, FirmwareError>;

    /// Wait until the bootloader PID `0x1977` is available, up to `timeout_ms`.
    fn wait_for_bootloader(&mut self, timeout_ms: u64) -> Result<(), FirmwareError>;

    /// Wait until the working-mode PID `0x1978` is available again.
    fn wait_for_working(&mut self, timeout_ms: u64) -> Result<(), FirmwareError>;

    /// Read the firmware version in working mode (e.g. `V1.10`).
    fn read_version(&mut self) -> Result<String, FirmwareError>;

    /// Restore factory defaults in working mode (`0xA1`/`0x13`) and wait for
    /// the acknowledgement (the provider owns the command timing).
    fn factory_reset(&mut self) -> Result<(), FirmwareError>;
}

/// Phases reported through [`FlashProgress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FlashPhase {
    /// Validating the image and getting ready (no device I/O yet).
    Preparing,
    /// Sending the enter-bootloader command to the working-mode device.
    EnteringBootloader,
    /// Waiting for the bootloader (PID `0x1977`) to enumerate.
    WaitingForBootloader,
    /// Erasing the flash (`BLDR_START`).
    Erasing,
    /// Writing one firmware block.
    Writing,
    /// Verifying one written block by reading it back.
    Verifying,
    /// Querying/checking the whole-image checksum.
    FinalChecksum,
    /// Sending `BLDR_COMPLETE` to commit and reboot.
    Committing,
    /// Waiting for the mouse to come back in working mode.
    WaitingForDevice,
    /// Reading and checking the new firmware version.
    VerifyingFirmware,
    /// Restoring factory defaults so the new firmware initialises cleanly.
    FactoryReset,
    /// Update finished successfully.
    Done,
    /// Update failed or was cancelled; see the message and error.
    Failed,
}

impl std::fmt::Display for FlashPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Preparing => "preparing",
            Self::EnteringBootloader => "entering bootloader",
            Self::WaitingForBootloader => "waiting for bootloader",
            Self::Erasing => "erasing flash",
            Self::Writing => "writing",
            Self::Verifying => "verifying",
            Self::FinalChecksum => "checking image checksum",
            Self::Committing => "committing",
            Self::WaitingForDevice => "waiting for device",
            Self::VerifyingFirmware => "verifying firmware",
            Self::FactoryReset => "factory reset",
            Self::Done => "done",
            Self::Failed => "failed",
        })
    }
}

/// One progress event for the GUI.
///
/// `percent` is monotonically non-decreasing over the lifetime of a flash and
/// reaches `100.0` on [`FlashPhase::Done`]. During the block loop it equals
/// `verified_blocks / block_count * 100`.
#[derive(Debug, Clone, PartialEq)]
pub struct FlashProgress {
    /// Current phase.
    pub phase: FlashPhase,
    /// Zero-based index of the block being processed (valid for Writing /
    /// Verifying; otherwise the current block counter).
    pub block_index: u32,
    /// Total number of blocks in the image (`65`).
    pub block_count: u32,
    /// Progress percentage in `0.0..=100.0`, never decreasing.
    pub percent: f32,
    /// Human-readable, GUI-ready status message.
    pub message: String,
}

/// Summary of a successful firmware update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashOutcome {
    /// Number of blocks in the flashed image.
    pub block_count: u32,
    /// Number of block-write commands sent (including retries).
    pub blocks_written: u32,
    /// Number of blocks that passed read-back verification.
    pub blocks_verified: u32,
    /// Firmware version read before the update, when available.
    pub version_before: Option<String>,
    /// Firmware version read after the update.
    pub version_after: String,
    /// Whether the post-update factory reset was performed.
    pub factory_reset_done: bool,
}

/// All delays of the ISP protocol, in milliseconds.
///
/// The state machine takes this by reference: [`Timing::official`] mirrors the
/// official Windows updater byte-for-byte, while [`Timing::simulated`] uses the
/// exact same schedule bookkeeping but never actually sleeps — which is what
/// the unit tests (and a future "dry run" mode) use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timing {
    /// When `false`, the internal pause helper only accounts virtual time
    /// and never calls `thread::sleep`. Keep this `false` in tests and dry runs.
    pub real_delays: bool,
    /// Status reads used to acknowledge the enter-bootloader request (`9`).
    pub enter_bootloader_ack_attempts: u32,
    /// Per-attempt delay after a failed acknowledgement: `attempt * step` ms
    /// (`2 ms`, matching the official `retry * 2 ms`).
    pub enter_bootloader_ack_step_ms: u64,
    /// How long to wait for PID `0x1977` (official: 4500–10000 ms).
    pub bootloader_wait_ms: u64,
    /// Extra settle time after the bootloader enumerated (`1000 ms`).
    pub bootloader_settle_ms: u64,
    /// Flash-erase time before polling the `BLDR_START` status (`3000 ms`).
    pub start_erase_wait_ms: u64,
    /// Settle time after `BLDR_START` was acknowledged (`500 ms`).
    pub start_settle_ms: u64,
    /// Delay after a block-write command before reading its status (`50 ms`).
    pub write_block_wait_ms: u64,
    /// Delay after a block-read command before reading the response (`50 ms`).
    pub read_block_wait_ms: u64,
    /// Retry window for one block before giving up (`2000 ms`).
    pub block_retry_window_ms: u64,
    /// Minimum interval between blocks (`90 ms`).
    pub block_interval_ms: u64,
    /// Delay after the whole-image checksum query (`100 ms`).
    pub checksum_wait_ms: u64,
    /// Delay between bootloader status polls (`10 ms`).
    pub busy_poll_step_ms: u64,
    /// Maximum busy-poll time for one acknowledgement (`2000 ms`).
    pub busy_poll_timeout_ms: u64,
    /// Delay after `BLDR_COMPLETE` before reading its status (`50 ms`).
    pub complete_wait_ms: u64,
    /// Maximum number of `BLDR_COMPLETE` attempts (`10`).
    pub complete_attempts: u32,
    /// How long to wait for PID `0x1978` to come back (`16000 ms`).
    pub working_wait_ms: u64,
    /// Settle time before the post-update factory reset (`1100 ms`).
    pub factory_reset_settle_ms: u64,
}

impl Default for Timing {
    fn default() -> Self {
        Self::official()
    }
}

impl Timing {
    /// Timing of the official Firmware Updater 1.10 (real sleeps enabled).
    pub fn official() -> Self {
        Self {
            real_delays: true,
            enter_bootloader_ack_attempts: 9,
            enter_bootloader_ack_step_ms: ENTER_ACK_STEP_MS,
            bootloader_wait_ms: BOOTLOADER_ENUMERATION_TIMEOUT_MS,
            bootloader_settle_ms: BOOTLOADER_SETTLE_MS,
            start_erase_wait_ms: WAIT_BLDR_START_MS,
            start_settle_ms: START_SETTLE_MS,
            write_block_wait_ms: WAIT_BLDR_WRITE_MS,
            read_block_wait_ms: WAIT_BLDR_READ_MS,
            block_retry_window_ms: BLOCK_RETRY_WINDOW_MS,
            block_interval_ms: BLDR_BLOCK_INTERVAL_MS,
            checksum_wait_ms: WAIT_BLDR_CHECKSUM_MS,
            busy_poll_step_ms: 10,
            busy_poll_timeout_ms: BLDR_BUSY_POLL_TIMEOUT_MS,
            complete_wait_ms: WAIT_BLDR_COMPLETE_MS,
            complete_attempts: 10,
            working_wait_ms: WORKING_RETURN_TIMEOUT_MS,
            factory_reset_settle_ms: WAIT_FACTORY_RESET_MS,
        }
    }

    /// Same schedule as [`Timing::official`] but with real sleeps disabled.
    ///
    /// The retry-window logic accounts the scheduled delays as virtual time, so
    /// retries/timeouts behave exactly as with real delays — just instantly.
    pub fn simulated() -> Self {
        let mut timing = Self::official();
        timing.real_delays = false;
        timing
    }

    /// Sleep for `ms` milliseconds when real delays are enabled.
    ///
    /// Returns the number of milliseconds that were accounted, so callers can
    /// track virtual elapsed time in tests.
    fn pause(&self, ms: u64) -> u64 {
        if self.real_delays && ms > 0 {
            std::thread::sleep(Duration::from_millis(ms));
        }
        ms
    }

    /// Maximum number of write/read-back attempts for one block.
    ///
    /// Derived from the 2000 ms retry window and the per-attempt delay
    /// (`write + read + interval`); clamped to a sane range so a host with
    /// zeroed delays cannot spin forever.
    fn max_block_attempts(&self) -> u32 {
        let per_attempt = self
            .write_block_wait_ms
            .saturating_add(self.read_block_wait_ms)
            .saturating_add(self.block_interval_ms);
        if per_attempt == 0 {
            return 16;
        }
        let attempts = self.block_retry_window_ms / per_attempt + 1;
        u32::try_from(attempts).unwrap_or(u32::MAX).clamp(2, 64)
    }
}

// ---------------------------------------------------------------------------
// Feature-report builders (pure, byte-for-byte per the protocol document)
// ---------------------------------------------------------------------------

/// 64-byte enter-bootloader request `[A1 3A 00 00 | 00 5A A5 32 | 00 …]`.
pub fn build_enter_bootloader_report() -> [u8; REPORT_SIZE_SHORT] {
    let mut report = [0u8; REPORT_SIZE_SHORT];
    report[0] = REPORT_ID_SHORT;
    report[1] = CMD_ENTER_BOOTLOADER;
    // [2..4] remain 0x00, 0x00.
    report[4..8].copy_from_slice(&ENTER_BOOTLOADER_MAGIC);
    report
}

/// 1041-byte `BLDR_START` request (block count + whole-image checksum).
pub fn build_bldr_start_report(image: &FirmwareImage) -> [u8; REPORT_SIZE_LONG] {
    let mut report = [0u8; REPORT_SIZE_LONG];
    report[0] = REPORT_ID_LONG;
    report[1] = CMD_BLDR_START;
    // [2..16] are reserved zero bytes.
    report[16] = image.block_count;
    report[17..21].copy_from_slice(&image.checksum32.to_le_bytes());
    report
}

/// 1041-byte block-write request (address, block checksum, 1024 B payload).
pub fn build_bldr_write_block_report(block_addr: u16, block: &[u8]) -> [u8; REPORT_SIZE_LONG] {
    let mut report = [0u8; REPORT_SIZE_LONG];
    report[0] = REPORT_ID_LONG;
    report[1] = CMD_BLDR_WRITE_BLOCK;
    report[2..4].copy_from_slice(&block_addr.to_le_bytes());
    report[4..6].copy_from_slice(&block_checksum16(block).to_le_bytes());
    // [6..16] are reserved zero bytes.
    let payload = &mut report[LONG_HEADER_SIZE..LONG_HEADER_SIZE + BLOCK_SIZE];
    // Copy at most BLOCK_SIZE bytes: the trailing byte of the report stays 0.
    let copy_len = block.len().min(payload.len());
    payload[..copy_len].copy_from_slice(&block[..copy_len]);
    report
}

/// 1041-byte block-read request (address low byte only, rest zero).
pub fn build_bldr_read_block_report(block_addr: u16) -> [u8; REPORT_SIZE_LONG] {
    let mut report = [0u8; REPORT_SIZE_LONG];
    report[0] = REPORT_ID_LONG;
    report[1] = CMD_BLDR_READ_BLOCK;
    report[2] = (block_addr & 0xFF) as u8;
    report
}

/// 64-byte whole-image checksum query `[A1 08 34 <0x33 + block_count> …]`.
pub fn build_bldr_checksum_report(block_count: u8) -> [u8; REPORT_SIZE_SHORT] {
    let mut report = [0u8; REPORT_SIZE_SHORT];
    report[0] = REPORT_ID_SHORT;
    report[1] = CMD_BLDR_CHECKSUM;
    report[2] = FLASH_BLOCK_ADDR_BASE as u8; // 0x34
    report[3] = 0x33u8.wrapping_add(block_count); // 0x74 for 65 blocks
    report
}

/// 64-byte `BLDR_COMPLETE` request (commit + reboot into application mode).
pub fn build_bldr_complete_report() -> [u8; REPORT_SIZE_SHORT] {
    let mut report = [0u8; REPORT_SIZE_SHORT];
    report[0] = REPORT_ID_SHORT;
    report[1] = CMD_BLDR_COMPLETE;
    report
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Flash `image` into the mouse, using the official updater's timing.
///
/// Returns a [`FlashOutcome`] on success. Progress is reported through
/// `progress`; `cancel` is polled between protocol steps and should return
/// `true` when the user pressed "Cancel". Cancelling is only safe (i.e. leaves
/// a bootable device) before [`FlashPhase::Erasing`]; afterwards the error
/// carries recovery instructions.
///
/// The image is validated before the device is touched at all — an invalid
/// image can never put the mouse into bootloader mode.
pub fn flash_firmware(
    provider: &mut dyn DeviceProvider,
    image: &FirmwareImage,
    progress: &mut dyn FnMut(FlashProgress),
    cancel: &dyn Fn() -> bool,
) -> Result<FlashOutcome, FirmwareError> {
    flash_firmware_with_timing(provider, image, &Timing::official(), progress, cancel)
}

/// Like [`flash_firmware`], but with injectable [`Timing`].
///
/// Tests use [`Timing::simulated`] to run the whole state machine instantly;
/// a future "dry run" preview can use the same mechanism.
pub fn flash_firmware_with_timing(
    provider: &mut dyn DeviceProvider,
    image: &FirmwareImage,
    timing: &Timing,
    progress: &mut dyn FnMut(FlashProgress),
    cancel: &dyn Fn() -> bool,
) -> Result<FlashOutcome, FirmwareError> {
    let mut flasher = Flasher {
        provider,
        timing,
        cancel,
        progress,
        block_count: u32::from(BLOCK_COUNT),
        verified: 0,
        written: 0,
        last_percent: 0.0,
    };
    match flasher.run(image) {
        Ok(outcome) => {
            let message = format!(
                "Firmware {} installed successfully ({} blocks verified)",
                outcome.version_after, outcome.blocks_verified
            );
            let block_count = outcome.block_count;
            flasher.emit(FlashPhase::Done, block_count, 100.0, message);
            Ok(outcome)
        }
        Err(error) => {
            let message = error.message_with_recovery();
            log::warn!("firmware update failed: {error}");
            let block_count = flasher.block_count;
            flasher.emit(
                FlashPhase::Failed,
                block_count,
                flasher.last_percent,
                message,
            );
            Err(error)
        }
    }
}

struct Flasher<'a> {
    provider: &'a mut dyn DeviceProvider,
    timing: &'a Timing,
    cancel: &'a dyn Fn() -> bool,
    progress: &'a mut dyn FnMut(FlashProgress),
    block_count: u32,
    verified: u32,
    written: u32,
    last_percent: f32,
}

impl Flasher<'_> {
    fn run(&mut self, image: &FirmwareImage) -> Result<FlashOutcome, FirmwareError> {
        // ---- Validation: never touch the device with an invalid image. ----
        image.validate()?;
        if image.bytes.len() != FIRMWARE_SIZE
            || image.block_size != BLOCK_SIZE
            || u32::from(image.block_count) != self.block_count
        {
            return Err(FirmwareError::InvalidImage(format!(
                "expected {} bytes in {} blocks of {}, got {} bytes in {} blocks of {}",
                FIRMWARE_SIZE,
                BLOCK_COUNT,
                BLOCK_SIZE,
                image.bytes.len(),
                image.block_count,
                image.block_size
            )));
        }
        self.emit(
            FlashPhase::Preparing,
            0,
            0.0,
            format!(
                "Validated {} byte firmware image (sha256 {}, source: {})",
                image.bytes.len(),
                image.sha256,
                image.source
            ),
        );
        self.check_cancel()?;

        // Best effort: read the currently installed version for the summary.
        let version_before = match self.provider.read_version() {
            Ok(version) if !version.trim().is_empty() => Some(version),
            Ok(_) => None,
            Err(error) => {
                log::debug!("could not read the current firmware version: {error}");
                None
            }
        };
        self.check_cancel()?;

        // ---- Stage A: enter bootloader. ----
        self.emit(
            FlashPhase::EnteringBootloader,
            0,
            self.percent(),
            "Sending the enter-bootloader request to the mouse…".to_string(),
        );
        self.enter_bootloader()?;
        self.check_cancel()?;
        self.emit(
            FlashPhase::WaitingForBootloader,
            0,
            self.percent(),
            format!(
                "Waiting up to {} ms for the mouse to enumerate in bootloader mode (PID 0x1977)…",
                self.timing.bootloader_wait_ms
            ),
        );
        self.check_cancel()?;
        self.provider
            .wait_for_bootloader(self.timing.bootloader_wait_ms)
            .map_err(|error| {
                log::debug!("wait_for_bootloader failed: {error}");
                FirmwareError::BootloaderTimeout {
                    timeout_ms: self.timing.bootloader_wait_ms,
                }
            })?;
        self.pause(self.timing.bootloader_settle_ms);
        self.check_cancel()?;
        let mut transport = self.provider.open_bootloader().map_err(|error| {
            FirmwareError::Device(format!(
                "the mouse is in bootloader mode but its device node could not be opened: {error}"
            ))
        })?;

        // ---- Stage B: erase (BLDR_START). ----
        self.erase(&mut *transport, image)?;

        // ---- Stage C: write + read-back verify every block. ----
        for block_index in 0..self.block_count {
            self.check_cancel()?;
            self.emit(
                FlashPhase::Writing,
                block_index,
                self.percent(),
                format!(
                    "Writing firmware block {}/{} (flash address 0x{:04X})…",
                    block_index + 1,
                    self.block_count,
                    FLASH_BLOCK_ADDR_BASE + u16::try_from(block_index).unwrap_or(0)
                ),
            );
            self.write_and_verify_block(&mut *transport, image, block_index)?;
            self.verified += 1;
            self.emit(
                FlashPhase::Verifying,
                self.verified,
                self.percent(),
                format!(
                    "Verified firmware block {}/{} ({}%)",
                    self.verified,
                    self.block_count,
                    self.percent().round() as u32
                ),
            );
            // Inter-block pacing (official: Sleep(90) after each block).
            self.pause(self.timing.block_interval_ms);
        }

        // ---- Stage D: whole-image checksum. ----
        self.emit(
            FlashPhase::FinalChecksum,
            self.block_count,
            self.percent(),
            "Querying the whole-image checksum from the bootloader…",
        );
        self.check_cancel()?;
        self.final_checksum(&mut *transport, image)?;

        // ---- Stage D: commit (BLDR_COMPLETE). ----
        self.emit(
            FlashPhase::Committing,
            self.block_count,
            self.percent(),
            "Committing the firmware and rebooting the mouse…",
        );
        self.check_cancel()?;
        self.commit(&mut *transport)?;
        drop(transport);

        // ---- Stage D: wait for the application, verify, factory reset. ----
        self.emit(
            FlashPhase::WaitingForDevice,
            self.block_count,
            self.percent(),
            format!(
                "Waiting up to {} ms for the mouse to restart in working mode (PID 0x1978)…",
                self.timing.working_wait_ms
            ),
        );
        self.provider
            .wait_for_working(self.timing.working_wait_ms)
            .map_err(|error| {
                log::debug!("wait_for_working failed: {error}");
                FirmwareError::WorkingModeTimeout {
                    timeout_ms: self.timing.working_wait_ms,
                }
            })?;
        self.emit(
            FlashPhase::VerifyingFirmware,
            self.block_count,
            self.percent(),
            "Reading the firmware version from the restarted mouse…",
        );
        let version_after = self.provider.read_version().map_err(|error| {
            FirmwareError::Device(format!(
                "the mouse restarted but its firmware version could not be read: {error}"
            ))
        })?;
        if version_after.trim().is_empty() {
            return Err(FirmwareError::MissingDeviceVersion);
        }
        if let Some(expected) = image.version.as_deref() {
            if !versions_equal(expected, &version_after) {
                return Err(FirmwareError::VersionMismatch {
                    expected: expected.to_string(),
                    actual: version_after,
                });
            }
        }

        self.emit(
            FlashPhase::FactoryReset,
            self.block_count,
            self.percent(),
            "Restoring factory defaults so the new firmware initialises its configuration…",
        );
        self.check_cancel()?;
        self.pause(self.timing.factory_reset_settle_ms);
        self.provider.factory_reset().map_err(|error| {
            FirmwareError::Device(format!(
                "the firmware was installed but the post-update factory reset failed: {error}. \
                 Open the mouse configuration once it is idle and press \"Restore defaults\"."
            ))
        })?;

        Ok(FlashOutcome {
            block_count: self.block_count,
            blocks_written: self.written,
            blocks_verified: self.verified,
            version_before,
            version_after,
            factory_reset_done: true,
        })
    }

    fn emit(
        &mut self,
        phase: FlashPhase,
        block_index: u32,
        percent: f32,
        message: impl Into<String>,
    ) {
        // Progress must never go backwards, whatever the phase order.
        let percent = if percent.is_finite() { percent } else { 0.0 };
        let percent = percent.clamp(0.0, 100.0).max(self.last_percent);
        self.last_percent = percent;
        let progress = FlashProgress {
            phase,
            block_index,
            block_count: self.block_count,
            percent,
            message: message.into(),
        };
        log::debug!(
            "firmware update: {} ({:.1}%): {}",
            progress.phase,
            progress.percent,
            progress.message
        );
        (self.progress)(progress);
    }

    fn percent(&self) -> f32 {
        if self.block_count == 0 {
            return 0.0;
        }
        (self.verified as f32) * 100.0 / (self.block_count as f32)
    }

    fn pause(&self, ms: u64) -> u64 {
        self.timing.pause(ms)
    }

    fn check_cancel(&self) -> Result<(), FirmwareError> {
        if (self.cancel)() {
            Err(FirmwareError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn device_error(context: &str, error: FirmwareError) -> FirmwareError {
        FirmwareError::Device(format!("{context}: {error}"))
    }

    fn enter_bootloader(&mut self) -> Result<(), FirmwareError> {
        let mut working = self.provider.open_working().map_err(|error| {
            FirmwareError::Device(format!(
                "the mouse could not be opened in working mode (PID 0x1978); \
                 is it plugged in and is the configuration interface available? ({error})"
            ))
        })?;
        working
            .set_feature(&build_enter_bootloader_report())
            .map_err(|error| Self::device_error("sending the enter-bootloader command", error))?;

        // Wait for the status acknowledgement. A transport error here usually
        // means the mouse already rebooted into the bootloader, so it is not
        // fatal by itself; a *valid* response with the wrong status is.
        let mut acknowledged = false;
        let mut responded = false;
        let mut last_status = 0u8;
        for attempt in 0..self.timing.enter_bootloader_ack_attempts {
            if attempt > 0 {
                let delay = u64::from(attempt) * self.timing.enter_bootloader_ack_step_ms;
                self.pause(delay);
            }
            match working.get_feature(REPORT_ID_SHORT, REPORT_SIZE_SHORT) {
                Ok(response) => {
                    match short_status(&response, "reading the enter-bootloader acknowledgement") {
                        Ok(status) => {
                            responded = true;
                            last_status = status;
                            if status == STATUS_OK {
                                acknowledged = true;
                                break;
                            }
                        }
                        Err(error) => {
                            log::debug!("enter-bootloader status read: {error}");
                        }
                    }
                }
                Err(error) => {
                    // Most likely the device is already rebooting; the
                    // wait_for_bootloader step below is the real check.
                    log::debug!("enter-bootloader acknowledgement transport error: {error}");
                }
            }
        }
        drop(working);
        if !acknowledged && responded {
            return Err(FirmwareError::EnterBootloaderRejected {
                attempts: self.timing.enter_bootloader_ack_attempts,
                last_status,
            });
        }
        Ok(())
    }

    fn erase(
        &mut self,
        transport: &mut dyn FlashTransport,
        image: &FirmwareImage,
    ) -> Result<(), FirmwareError> {
        self.emit(
            FlashPhase::Erasing,
            0,
            self.percent(),
            format!(
                "Erasing device flash ({} blocks, total checksum 0x{:08X}); this takes about {} ms…",
                image.block_count, image.checksum32, self.timing.start_erase_wait_ms
            ),
        );
        self.check_cancel()?;
        transport
            .set_feature(&build_bldr_start_report(image))
            .map_err(|error| Self::device_error("sending BLDR_START (flash erase)", error))?;
        self.pause(self.timing.start_erase_wait_ms);
        // Cancelling after the erase started leaves the device without a valid
        // image, which the recovery hint must communicate.
        self.check_cancel()?;
        self.wait_for_ok_status(transport, "BLDR_START (flash erase)")?;
        self.pause(self.timing.start_settle_ms);
        Ok(())
    }

    /// Poll the short report until status `0x01`, tolerating the bootloader's
    /// `0x04` "busy" flag (the official tool's busy-wait wrapper).
    fn wait_for_ok_status(
        &self,
        transport: &mut dyn FlashTransport,
        operation: &'static str,
    ) -> Result<(), FirmwareError> {
        let mut elapsed = 0u64;
        loop {
            let response = transport
                .get_feature(REPORT_ID_SHORT, REPORT_SIZE_SHORT)
                .map_err(|error| Self::device_error("reading a status response", error))?;
            let status = short_status(&response, "reading a status response")?;
            if status == STATUS_OK {
                return Ok(());
            }
            if status == STATUS_BUSY_BOOTLOADER || status == STATUS_BUSY {
                if elapsed >= self.timing.busy_poll_timeout_ms {
                    return Err(FirmwareError::StartNotAcknowledged {
                        timeout_ms: self.timing.busy_poll_timeout_ms,
                    });
                }
                elapsed += self.pause(self.timing.busy_poll_step_ms);
                continue;
            }
            return Err(FirmwareError::DeviceStatus {
                operation,
                status,
                expected: STATUS_OK,
            });
        }
    }

    fn write_and_verify_block(
        &mut self,
        transport: &mut dyn FlashTransport,
        image: &FirmwareImage,
        block_index: u32,
    ) -> Result<(), FirmwareError> {
        let index = usize::try_from(block_index)
            .map_err(|_| FirmwareError::InvalidImage("block index overflow".to_string()))?;
        let block = image.block(index).ok_or_else(|| {
            FirmwareError::InvalidImage(format!(
                "image has no block {block_index} (block_count {})",
                image.block_count
            ))
        })?;
        let block_addr = FLASH_BLOCK_ADDR_BASE + block_index as u16;
        let max_attempts = self.timing.max_block_attempts();
        let mut elapsed = 0u64;
        let mut attempts = 0u32;
        loop {
            self.check_cancel()?;
            attempts += 1;
            self.written += 1;

            transport
                .set_feature(&build_bldr_write_block_report(block_addr, block))
                .map_err(|error| {
                    Self::device_error(
                        &format!(
                            "writing firmware block {block_index} (address 0x{block_addr:04X})"
                        ),
                        error,
                    )
                })?;
            elapsed += self.pause(self.timing.write_block_wait_ms);
            let status_response = transport
                .get_feature(REPORT_ID_SHORT, REPORT_SIZE_SHORT)
                .map_err(|error| {
                    Self::device_error(
                        &format!("reading the write status of block {block_index}"),
                        error,
                    )
                })?;
            let write_status = short_status(&status_response, "reading a block write status")?;
            let detail = if write_status == STATUS_OK {
                transport
                    .set_feature(&build_bldr_read_block_report(block_addr))
                    .map_err(|error| {
                        Self::device_error(
                            &format!(
                                "requesting read-back of block {block_index} (address 0x{block_addr:04X})"
                            ),
                            error,
                        )
                    })?;
                elapsed += self.pause(self.timing.read_block_wait_ms);
                let read_response = transport
                    .get_feature(REPORT_ID_LONG, REPORT_SIZE_LONG)
                    .map_err(|error| {
                        Self::device_error(
                            &format!("reading back firmware block {block_index}"),
                            error,
                        )
                    })?;
                match verify_block_readback(&read_response, block_addr, block) {
                    Ok(()) => return Ok(()),
                    Err(mut detail) => {
                        // Linux hidraw can surface the long bootloader read-back
                        // framed as report 0xA1 instead of 0xA0 (the same
                        // report-ID normalisation that affects the working-mode
                        // configuration read). Retry the read with the A1
                        // report ID before treating the block as corrupt.
                        if read_response.first() == Some(&REPORT_ID_SHORT) {
                            match transport.get_feature(REPORT_ID_SHORT, REPORT_SIZE_LONG) {
                                Ok(alternative)
                                    if verify_block_readback(&alternative, block_addr, block)
                                        .is_ok() =>
                                {
                                    return Ok(());
                                }
                                Ok(_) => {
                                    detail.push_str(
                                        "; retried with report ID 0xA1: still mismatched",
                                    );
                                }
                                Err(error) => {
                                    detail.push_str(&format!(
                                        "; retried with report ID 0xA1: transport error: {error}"
                                    ));
                                }
                            }
                        }
                        detail
                    }
                }
            } else {
                format!("device status 0x{write_status:02X} for the block write (expected 0x01)")
            };
            log::warn!(
                "block {block_index} failed verification (attempt {attempts}/{max_attempts}): {detail}"
            );

            if attempts >= max_attempts || elapsed >= self.timing.block_retry_window_ms {
                return Err(FirmwareError::BlockVerifyFailed {
                    block: block_index,
                    block_count: self.block_count,
                    addr: block_addr,
                    attempts,
                    window_ms: self.timing.block_retry_window_ms,
                    detail,
                });
            }
            elapsed += self.pause(self.timing.block_interval_ms);
        }
    }

    fn final_checksum(
        &mut self,
        transport: &mut dyn FlashTransport,
        image: &FirmwareImage,
    ) -> Result<(), FirmwareError> {
        transport
            .set_feature(&build_bldr_checksum_report(image.block_count))
            .map_err(|error| Self::device_error("sending the whole-image checksum query", error))?;
        self.pause(self.timing.checksum_wait_ms);
        let response = transport
            .get_feature(REPORT_ID_SHORT, REPORT_SIZE_SHORT)
            .map_err(|error| Self::device_error("reading the whole-image checksum", error))?;
        let status = short_status(&response, "reading the whole-image checksum status")?;
        if status != STATUS_OK {
            return Err(FirmwareError::DeviceStatus {
                operation: "final image checksum query",
                status,
                expected: STATUS_OK,
            });
        }
        let actual = u32::from_le_bytes([response[16], response[17], response[18], response[19]]);
        if actual != image.checksum32 {
            return Err(FirmwareError::FinalChecksumMismatch {
                expected: image.checksum32,
                actual,
            });
        }
        Ok(())
    }

    fn commit(&mut self, transport: &mut dyn FlashTransport) -> Result<(), FirmwareError> {
        let mut last_status = STATUS_OK;
        for attempt in 1..=self.timing.complete_attempts {
            transport
                .set_feature(&build_bldr_complete_report())
                .map_err(|error| Self::device_error("sending BLDR_COMPLETE", error))?;
            self.pause(self.timing.complete_wait_ms);
            let response = transport
                .get_feature(REPORT_ID_SHORT, REPORT_SIZE_SHORT)
                .map_err(|error| Self::device_error("reading the BLDR_COMPLETE status", error))?;
            let status = short_status(&response, "reading the BLDR_COMPLETE status")?;
            if status == STATUS_OK {
                return Ok(());
            }
            last_status = status;
            log::warn!(
                "BLDR_COMPLETE attempt {attempt}/{} returned status 0x{status:02X}",
                self.timing.complete_attempts
            );
            if attempt < self.timing.complete_attempts {
                self.pause(self.timing.busy_poll_step_ms);
            }
        }
        Err(FirmwareError::CompleteNotAcknowledged {
            attempts: self.timing.complete_attempts,
            last_status,
        })
    }
}

// ---------------------------------------------------------------------------
// Response validation helpers
// ---------------------------------------------------------------------------

/// Validate a 64-byte `0xA1` response frame and return its status byte.
fn short_status(response: &[u8], context: &str) -> Result<u8, FirmwareError> {
    if response.len() != REPORT_SIZE_SHORT {
        return Err(FirmwareError::MalformedResponse {
            context: context.to_string(),
            detail: format!(
                "expected a {REPORT_SIZE_SHORT}-byte 0x{REPORT_ID_SHORT:02X} report, got {} bytes",
                response.len()
            ),
        });
    }
    if response[0] != REPORT_ID_SHORT {
        return Err(FirmwareError::MalformedResponse {
            context: context.to_string(),
            detail: format!(
                "expected report ID 0x{REPORT_ID_SHORT:02X}, got 0x{:02X}",
                response[0]
            ),
        });
    }
    Ok(response[1])
}

/// Compare a 1041-byte block read-back against the expected block.
///
/// The official updater checks the status byte `[1]`, the 16-bit block checksum
/// at `[6..8]` and all 1024 payload bytes at `[16..1040]`; this helper checks
/// exactly those and returns a human-readable reason for a mismatch (used as
/// the retry diagnostic).
fn verify_block_readback(response: &[u8], block_addr: u16, expected: &[u8]) -> Result<(), String> {
    if response.len() != REPORT_SIZE_LONG {
        return Err(format!(
            "expected a {REPORT_SIZE_LONG}-byte long read-back (0x{REPORT_ID_LONG:02X}/0x{REPORT_ID_SHORT:02X}), got {} bytes",
            response.len()
        ));
    }
    if response[0] != REPORT_ID_LONG && response[0] != REPORT_ID_SHORT {
        return Err(format!(
            "read-back report ID is 0x{:02X}, expected 0x{REPORT_ID_LONG:02X} or 0x{REPORT_ID_SHORT:02X}",
            response[0]
        ));
    }
    if response[1] != STATUS_OK {
        return Err(format!(
            "read-back status is 0x{:02X}, expected 0x{STATUS_OK:02X}",
            response[1]
        ));
    }
    let reported_checksum = u16::from_le_bytes([response[6], response[7]]);
    let expected_checksum = block_checksum16(expected);
    if reported_checksum != expected_checksum {
        return Err(format!(
            "read-back checksum 0x{reported_checksum:04X} != expected 0x{expected_checksum:04X} \
             at address 0x{block_addr:04X}"
        ));
    }
    let payload = &response[LONG_HEADER_SIZE..LONG_HEADER_SIZE + BLOCK_SIZE];
    for (offset, expected_byte) in expected.iter().enumerate() {
        let actual = payload.get(offset).copied().unwrap_or(0);
        if actual != *expected_byte {
            return Err(format!(
                "read-back data mismatch at block offset 0x{offset:03X} for address \
                 0x{block_addr:04X}: read 0x{actual:02X}, expected 0x{expected_byte:02X}"
            ));
        }
    }
    Ok(())
}

/// Compare firmware version strings tolerantly (`V1.10` == `1.10` == `v 1.10`).
fn versions_equal(left: &str, right: &str) -> bool {
    let left = left.trim();
    let right = right.trim();
    if left.eq_ignore_ascii_case(right) {
        return true;
    }
    match (
        super::release::parse_version(left),
        super::release::parse_version(right),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => normalize_version_text(left) == normalize_version_text(right),
    }
}

fn normalize_version_text(version: &str) -> String {
    version
        .trim()
        .trim_start_matches(['v', 'V'])
        .trim()
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use super::*;

    // ------------------------------------------------------------------
    // Deterministic test image
    // ------------------------------------------------------------------

    fn test_image_bytes() -> Vec<u8> {
        (0..FIRMWARE_SIZE)
            .map(|index| ((index * 7 + 13) & 0xFF) as u8)
            .collect()
    }

    fn test_image() -> FirmwareImage {
        FirmwareImage::from_bytes(test_image_bytes())
            .expect("test image")
            .with_version("V1.10")
    }

    // ------------------------------------------------------------------
    // Fake device
    // ------------------------------------------------------------------

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum FakeCall {
        SetFeature(Vec<u8>),
        GetFeature { report_id: u8, len: usize },
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum FakeMode {
        Working,
        Bootloader,
    }

    struct FakeDeviceState {
        calls: Vec<FakeCall>,
        blocks: HashMap<u32, Vec<u8>>,
        last_command: u8,
        pending_read_addr: Option<u16>,
        version_before: String,
        version_after: String,
        complete_seen: bool,
        factory_reset_calls: u32,
        open_working_calls: u32,
        open_bootloader_calls: u32,
        wait_bootloader_calls: u32,
        wait_working_calls: u32,
        read_version_calls: u32,
        enter_ack_status: u8,
        enter_ack_transport_error: bool,
        start_status: u8,
        start_busy_polls: u32,
        write_status: u8,
        checksum_status: u8,
        complete_status: u8,
        readback_corruptions: HashMap<u32, u32>,
        final_checksum_override: Option<u32>,
        header_checksum_errors: Vec<String>,
        data_errors: Vec<String>,
    }

    impl FakeDeviceState {
        fn new() -> Self {
            Self {
                calls: Vec::new(),
                blocks: HashMap::new(),
                last_command: 0,
                pending_read_addr: None,
                version_before: "V1.07".to_string(),
                version_after: "V1.10".to_string(),
                complete_seen: false,
                factory_reset_calls: 0,
                open_working_calls: 0,
                open_bootloader_calls: 0,
                wait_bootloader_calls: 0,
                wait_working_calls: 0,
                read_version_calls: 0,
                enter_ack_status: STATUS_OK,
                enter_ack_transport_error: false,
                start_status: STATUS_OK,
                start_busy_polls: 0,
                write_status: STATUS_OK,
                checksum_status: STATUS_OK,
                complete_status: STATUS_OK,
                readback_corruptions: HashMap::new(),
                final_checksum_override: None,
                header_checksum_errors: Vec::new(),
                data_errors: Vec::new(),
            }
        }

        fn computed_checksum32(&self) -> u32 {
            let mut checksum = 0u32;
            for index in 0..65u32 {
                if let Some(block) = self.blocks.get(&index) {
                    checksum = checksum.wrapping_add(
                        block
                            .iter()
                            .fold(0u32, |acc, byte| acc.wrapping_add(u32::from(*byte))),
                    );
                }
            }
            checksum
        }
    }

    struct FakeTransport {
        state: Rc<RefCell<FakeDeviceState>>,
        mode: FakeMode,
    }

    impl FlashTransport for FakeTransport {
        fn set_feature(&mut self, report: &[u8]) -> Result<(), FirmwareError> {
            let mut state = self.state.borrow_mut();
            state.calls.push(FakeCall::SetFeature(report.to_vec()));
            if report.is_empty() {
                return Err(FirmwareError::Device("empty feature report".to_string()));
            }
            let report_id = report[0];
            let command = report.get(1).copied().unwrap_or(0);
            state.last_command = command;
            if self.mode == FakeMode::Working {
                return Ok(());
            }
            match (report_id, command) {
                (REPORT_ID_SHORT, CMD_ENTER_BOOTLOADER) => {
                    // Not a bootloader command; only for completeness.
                }
                (REPORT_ID_LONG, CMD_BLDR_START) => {
                    if report.len() != REPORT_SIZE_LONG {
                        state.data_errors.push(format!(
                            "BLDR_START report length {}, expected {}",
                            report.len(),
                            REPORT_SIZE_LONG
                        ));
                    }
                }
                (REPORT_ID_LONG, CMD_BLDR_WRITE_BLOCK) => {
                    if report.len() != REPORT_SIZE_LONG {
                        state.data_errors.push(format!(
                            "write block report length {}, expected {}",
                            report.len(),
                            REPORT_SIZE_LONG
                        ));
                        return Ok(());
                    }
                    let addr = u16::from_le_bytes([report[2], report[3]]);
                    let header_checksum = u16::from_le_bytes([report[4], report[5]]);
                    let payload = report[LONG_HEADER_SIZE..LONG_HEADER_SIZE + BLOCK_SIZE].to_vec();
                    let expected_checksum = block_checksum16(&payload);
                    if header_checksum != expected_checksum {
                        state.header_checksum_errors.push(format!(
                            "block address 0x{addr:04X}: header checksum 0x{header_checksum:04X} \
                             != sum16 0x{expected_checksum:04X}",
                        ));
                    }
                    if report[1040] != 0 {
                        state.data_errors.push(format!(
                            "write block report trailer byte is 0x{:02X}, expected 0x00",
                            report[1040]
                        ));
                    }
                    let index = u32::from(addr.wrapping_sub(FLASH_BLOCK_ADDR_BASE));
                    state.blocks.insert(index, payload);
                }
                (REPORT_ID_LONG, CMD_BLDR_READ_BLOCK) => {
                    state.pending_read_addr = Some(u16::from(report[2]));
                }
                _ => {}
            }
            Ok(())
        }

        fn get_feature(&mut self, report_id: u8, len: usize) -> Result<Vec<u8>, FirmwareError> {
            let mut state = self.state.borrow_mut();
            state.calls.push(FakeCall::GetFeature { report_id, len });
            if self.mode == FakeMode::Working {
                if state.enter_ack_transport_error {
                    return Err(FirmwareError::Device(
                        "simulated USB disconnect while entering bootloader".to_string(),
                    ));
                }
                let mut response = vec![0u8; REPORT_SIZE_SHORT];
                response[0] = REPORT_ID_SHORT;
                response[1] = state.enter_ack_status;
                return Ok(response);
            }
            match (report_id, len) {
                (REPORT_ID_SHORT, REPORT_SIZE_SHORT) => {
                    let mut response = vec![0u8; REPORT_SIZE_SHORT];
                    response[0] = REPORT_ID_SHORT;
                    let status = match state.last_command {
                        CMD_BLDR_START => {
                            if state.start_busy_polls > 0 {
                                state.start_busy_polls -= 1;
                                STATUS_BUSY_BOOTLOADER
                            } else {
                                state.start_status
                            }
                        }
                        CMD_BLDR_WRITE_BLOCK => state.write_status,
                        CMD_BLDR_CHECKSUM => {
                            let checksum = state
                                .final_checksum_override
                                .unwrap_or_else(|| state.computed_checksum32());
                            response[16..20].copy_from_slice(&checksum.to_le_bytes());
                            state.checksum_status
                        }
                        CMD_BLDR_COMPLETE => {
                            if state.complete_status == STATUS_OK {
                                state.complete_seen = true;
                            }
                            state.complete_status
                        }
                        _ => STATUS_OK,
                    };
                    response[1] = status;
                    Ok(response)
                }
                (REPORT_ID_LONG, REPORT_SIZE_LONG) => {
                    if state.last_command != CMD_BLDR_READ_BLOCK {
                        return Err(FirmwareError::Device(
                            "simulated read-back without a read request".to_string(),
                        ));
                    }
                    let addr = state
                        .pending_read_addr
                        .ok_or_else(|| FirmwareError::Device("no pending read address".into()))?;
                    // The protocol only transmits the low address byte; all
                    // addresses are < 0x100, so this is lossless.
                    let index = u32::from(addr.wrapping_sub(FLASH_BLOCK_ADDR_BASE));
                    let mut block = state
                        .blocks
                        .get(&index)
                        .cloned()
                        .unwrap_or_else(|| vec![0u8; BLOCK_SIZE]);
                    if let Some(remaining) = state.readback_corruptions.get_mut(&index) {
                        if *remaining > 0 {
                            *remaining -= 1;
                            if let Some(byte) = block.get_mut(0) {
                                *byte = byte.wrapping_add(0x5A);
                            }
                        }
                    }
                    let mut response = vec![0u8; REPORT_SIZE_LONG];
                    response[0] = REPORT_ID_LONG;
                    response[1] = STATUS_OK;
                    response[6..8].copy_from_slice(&block_checksum16(&block).to_le_bytes());
                    response[LONG_HEADER_SIZE..LONG_HEADER_SIZE + BLOCK_SIZE]
                        .copy_from_slice(&block);
                    Ok(response)
                }
                _ => Err(FirmwareError::Device(format!(
                    "simulated device: unexpected GET_FEATURE(0x{report_id:02X}, {len})"
                ))),
            }
        }
    }

    struct FakeProvider {
        state: Rc<RefCell<FakeDeviceState>>,
        fail_wait_bootloader: bool,
        fail_wait_working: bool,
        fail_open_bootloader: bool,
    }

    impl FakeProvider {
        fn new(state: Rc<RefCell<FakeDeviceState>>) -> Self {
            Self {
                state,
                fail_wait_bootloader: false,
                fail_wait_working: false,
                fail_open_bootloader: false,
            }
        }

        fn transport(&self, mode: FakeMode) -> Box<dyn FlashTransport> {
            Box::new(FakeTransport {
                state: Rc::clone(&self.state),
                mode,
            }) as Box<dyn FlashTransport>
        }
    }

    impl DeviceProvider for FakeProvider {
        fn open_working(&mut self) -> Result<Box<dyn FlashTransport>, FirmwareError> {
            self.state.borrow_mut().open_working_calls += 1;
            Ok(self.transport(FakeMode::Working))
        }

        fn open_bootloader(&mut self) -> Result<Box<dyn FlashTransport>, FirmwareError> {
            self.state.borrow_mut().open_bootloader_calls += 1;
            if self.fail_open_bootloader {
                return Err(FirmwareError::Device("simulated open failure".to_string()));
            }
            Ok(self.transport(FakeMode::Bootloader))
        }

        fn wait_for_bootloader(&mut self, _timeout_ms: u64) -> Result<(), FirmwareError> {
            self.state.borrow_mut().wait_bootloader_calls += 1;
            if self.fail_wait_bootloader {
                return Err(FirmwareError::Device("simulated timeout".to_string()));
            }
            Ok(())
        }

        fn wait_for_working(&mut self, _timeout_ms: u64) -> Result<(), FirmwareError> {
            self.state.borrow_mut().wait_working_calls += 1;
            if self.fail_wait_working {
                return Err(FirmwareError::Device("simulated timeout".to_string()));
            }
            Ok(())
        }

        fn read_version(&mut self) -> Result<String, FirmwareError> {
            let mut state = self.state.borrow_mut();
            state.read_version_calls += 1;
            Ok(if state.complete_seen {
                state.version_after.clone()
            } else {
                state.version_before.clone()
            })
        }

        fn factory_reset(&mut self) -> Result<(), FirmwareError> {
            self.state.borrow_mut().factory_reset_calls += 1;
            Ok(())
        }
    }

    struct Harness {
        state: Rc<RefCell<FakeDeviceState>>,
        provider: FakeProvider,
        progress: Vec<FlashProgress>,
    }

    impl Harness {
        fn new() -> Self {
            let state = Rc::new(RefCell::new(FakeDeviceState::new()));
            Self {
                provider: FakeProvider::new(Rc::clone(&state)),
                state,
                progress: Vec::new(),
            }
        }

        fn run_with_cancel(
            &mut self,
            image: &FirmwareImage,
            cancel: &dyn Fn() -> bool,
        ) -> Result<FlashOutcome, FirmwareError> {
            let progress = &mut self.progress;
            let mut emit = |event: FlashProgress| progress.push(event);
            flash_firmware_with_timing(
                &mut self.provider,
                image,
                &Timing::simulated(),
                &mut emit,
                cancel,
            )
        }

        fn run(&mut self, image: &FirmwareImage) -> Result<FlashOutcome, FirmwareError> {
            self.run_with_cancel(image, &never_cancel)
        }

        fn calls(&self) -> Vec<FakeCall> {
            self.state.borrow().calls.clone()
        }
    }

    fn never_cancel() -> bool {
        false
    }

    // ------------------------------------------------------------------
    // Expected command sequence
    // ------------------------------------------------------------------

    fn expected_success_calls(image: &FirmwareImage) -> Vec<FakeCall> {
        let mut expected = vec![
            FakeCall::SetFeature(build_enter_bootloader_report().to_vec()),
            FakeCall::GetFeature {
                report_id: REPORT_ID_SHORT,
                len: REPORT_SIZE_SHORT,
            },
            FakeCall::SetFeature(build_bldr_start_report(image).to_vec()),
            FakeCall::GetFeature {
                report_id: REPORT_ID_SHORT,
                len: REPORT_SIZE_SHORT,
            },
        ];
        for index in 0..u32::from(BLOCK_COUNT) {
            let block = image.block(index as usize).unwrap();
            let addr = FLASH_BLOCK_ADDR_BASE + index as u16;
            expected.push(FakeCall::SetFeature(
                build_bldr_write_block_report(addr, block).to_vec(),
            ));
            expected.push(FakeCall::GetFeature {
                report_id: REPORT_ID_SHORT,
                len: REPORT_SIZE_SHORT,
            });
            expected.push(FakeCall::SetFeature(
                build_bldr_read_block_report(addr).to_vec(),
            ));
            expected.push(FakeCall::GetFeature {
                report_id: REPORT_ID_LONG,
                len: REPORT_SIZE_LONG,
            });
        }
        expected.push(FakeCall::SetFeature(
            build_bldr_checksum_report(image.block_count).to_vec(),
        ));
        expected.push(FakeCall::GetFeature {
            report_id: REPORT_ID_SHORT,
            len: REPORT_SIZE_SHORT,
        });
        expected.push(FakeCall::SetFeature(build_bldr_complete_report().to_vec()));
        expected.push(FakeCall::GetFeature {
            report_id: REPORT_ID_SHORT,
            len: REPORT_SIZE_SHORT,
        });
        expected
    }

    /// Extract the write-command payloads from the recorded calls.
    fn write_commands(calls: &[FakeCall]) -> Vec<(u16, u16, Vec<u8>)> {
        calls
            .iter()
            .filter_map(|call| match call {
                FakeCall::SetFeature(report)
                    if report.len() == REPORT_SIZE_LONG && report[1] == CMD_BLDR_WRITE_BLOCK =>
                {
                    Some((
                        u16::from_le_bytes([report[2], report[3]]),
                        u16::from_le_bytes([report[4], report[5]]),
                        report[LONG_HEADER_SIZE..LONG_HEADER_SIZE + BLOCK_SIZE].to_vec(),
                    ))
                }
                _ => None,
            })
            .collect()
    }

    fn read_commands(calls: &[FakeCall]) -> Vec<u8> {
        calls
            .iter()
            .filter_map(|call| match call {
                FakeCall::SetFeature(report)
                    if report.len() == REPORT_SIZE_LONG && report[1] == CMD_BLDR_READ_BLOCK =>
                {
                    Some(report[2])
                }
                _ => None,
            })
            .collect()
    }

    // ------------------------------------------------------------------
    // Protocol byte layouts (independently asserted against the doc)
    // ------------------------------------------------------------------

    #[test]
    fn report_layouts_match_protocol_documentation() {
        let image = test_image();

        let enter = build_enter_bootloader_report();
        assert_eq!(enter.len(), 64);
        assert_eq!(
            &enter[..8],
            &[0xA1, 0x3A, 0x00, 0x00, 0x00, 0x5A, 0xA5, 0x32]
        );
        assert!(enter[8..].iter().all(|byte| *byte == 0));

        let start = build_bldr_start_report(&image);
        assert_eq!(start.len(), 1041);
        assert_eq!(&start[..2], &[0xA0, 0x03]);
        assert!(start[2..16].iter().all(|byte| *byte == 0));
        assert_eq!(start[16], 65);
        assert_eq!(
            &start[17..21],
            &image.checksum32.to_le_bytes(),
            "checksum32 must be little-endian at [17..21]"
        );
        assert!(start[21..].iter().all(|byte| *byte == 0));

        let block = image.block(0).unwrap();
        let write = build_bldr_write_block_report(0x34, block);
        assert_eq!(write.len(), 1041);
        assert_eq!(&write[..2], &[0xA0, 0x06]);
        assert_eq!(&write[2..4], &0x0034u16.to_le_bytes());
        assert_eq!(&write[4..6], &block_checksum16(block).to_le_bytes());
        assert_eq!(block_checksum16(block), 0xFE00);
        assert!(write[6..16].iter().all(|byte| *byte == 0));
        assert_eq!(&write[16..1040], block);
        assert_eq!(write[1040], 0);

        let read = build_bldr_read_block_report(0x7A);
        assert_eq!(read.len(), 1041);
        assert_eq!(&read[..3], &[0xA0, 0x07, 0x7A]);
        assert!(read[3..].iter().all(|byte| *byte == 0));

        let checksum = build_bldr_checksum_report(65);
        assert_eq!(checksum.len(), 64);
        assert_eq!(&checksum[..4], &[0xA1, 0x08, 0x34, 0x74]);
        assert!(checksum[4..].iter().all(|byte| *byte == 0));

        let complete = build_bldr_complete_report();
        assert_eq!(complete.len(), 64);
        assert_eq!(&complete[..2], &[0xA1, 0x09]);
        assert!(complete[2..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn block_addresses_span_0x34_to_0x74() {
        assert_eq!(
            u32::from(FLASH_BLOCK_ADDR_BASE) + u32::from(BLOCK_COUNT) - 1,
            0x74
        );
        assert_eq!(0x33u8 + BLOCK_COUNT, 0x74);
    }

    // ------------------------------------------------------------------
    // Success path
    // ------------------------------------------------------------------

    #[test]
    fn success_path_sends_exact_command_sequence() {
        let image = test_image();
        let mut harness = Harness::new();
        let outcome = harness.run(&image).expect("flash should succeed");
        let state = harness.state.borrow();

        assert_eq!(state.calls, expected_success_calls(&image));
        assert_eq!(outcome.block_count, 65);
        assert_eq!(outcome.blocks_verified, 65);
        assert_eq!(outcome.blocks_written, 65);
        assert_eq!(outcome.version_before.as_deref(), Some("V1.07"));
        assert_eq!(outcome.version_after, "V1.10");
        assert!(outcome.factory_reset_done);
        assert_eq!(state.factory_reset_calls, 1);
        assert_eq!(state.open_working_calls, 1);
        assert_eq!(state.open_bootloader_calls, 1);
        assert_eq!(state.wait_bootloader_calls, 1);
        assert_eq!(state.wait_working_calls, 1);
        assert!(
            state.header_checksum_errors.is_empty(),
            "{:?}",
            state.header_checksum_errors
        );
        assert!(state.data_errors.is_empty(), "{:?}", state.data_errors);

        // Independently check addresses, checksums and payloads.
        let writes = write_commands(&state.calls);
        assert_eq!(writes.len(), 65);
        for (index, (addr, checksum, data)) in writes.iter().enumerate() {
            assert_eq!(*addr, 0x34 + index as u16);
            let expected = image.block(index).unwrap();
            assert_eq!(data, expected, "block {index} payload");
            assert_eq!(
                *checksum,
                block_checksum16(expected),
                "block {index} checksum"
            );
        }
        let reads = read_commands(&state.calls);
        assert_eq!(reads.len(), 65);
        assert_eq!(reads[0], 0x34);
        assert_eq!(reads[64], 0x74);
        // The last byte of the write report must stay zero.
        for call in &state.calls {
            if let FakeCall::SetFeature(report) = call {
                if report.len() == REPORT_SIZE_LONG && report[1] == CMD_BLDR_WRITE_BLOCK {
                    assert_eq!(report[1040], 0);
                }
            }
        }
    }

    #[test]
    fn progress_is_monotonic_and_ends_at_100() {
        let image = test_image();
        let mut harness = Harness::new();
        harness.run(&image).unwrap();
        let progress = harness.progress.clone();
        assert!(progress.len() > 100, "expected many progress events");
        assert_eq!(progress.first().unwrap().phase, FlashPhase::Preparing);
        assert_eq!(progress.first().unwrap().percent, 0.0);
        let last = progress.last().unwrap();
        assert_eq!(last.phase, FlashPhase::Done);
        assert_eq!(last.percent, 100.0);
        assert_eq!(last.block_count, 65);

        let mut previous = 0.0f32;
        for event in &progress {
            assert!(
                event.percent >= previous,
                "progress went backwards: {previous} -> {} in {event:?}",
                event.percent
            );
            assert!(
                (0.0..=100.0).contains(&event.percent),
                "percent out of range: {event:?}"
            );
            assert!(
                !event.message.is_empty(),
                "every progress event must carry a message"
            );
            previous = event.percent;
        }
        let phases: Vec<FlashPhase> = progress.iter().map(|event| event.phase).collect();
        for phase in [
            FlashPhase::Preparing,
            FlashPhase::EnteringBootloader,
            FlashPhase::WaitingForBootloader,
            FlashPhase::Erasing,
            FlashPhase::Writing,
            FlashPhase::Verifying,
            FlashPhase::FinalChecksum,
            FlashPhase::Committing,
            FlashPhase::WaitingForDevice,
            FlashPhase::VerifyingFirmware,
            FlashPhase::FactoryReset,
            FlashPhase::Done,
        ] {
            assert!(
                phases.contains(&phase),
                "missing phase {phase:?} in {phases:?}"
            );
        }
        // The block loop reports blocks verified, per the protocol requirement.
        let writing = progress
            .iter()
            .filter(|event| event.phase == FlashPhase::Writing)
            .count();
        assert_eq!(writing, 65);
        let verified = progress
            .iter()
            .filter(|event| event.phase == FlashPhase::Verifying)
            .count();
        assert_eq!(verified, 65);
        let last_verify = progress
            .iter()
            .rfind(|event| event.phase == FlashPhase::Verifying)
            .unwrap();
        assert_eq!(last_verify.block_index, 65);
        assert_eq!(last_verify.percent, 100.0);
    }

    #[test]
    fn retries_transient_start_busy_status() {
        let image = test_image();
        let mut harness = Harness::new();
        harness.state.borrow_mut().start_busy_polls = 3;
        let outcome = harness.run(&image).expect("busy status must be retried");
        assert_eq!(outcome.blocks_verified, 65);
        let state = harness.state.borrow();
        let status_reads = state
            .calls
            .iter()
            .filter(|call| {
                matches!(
                    call,
                    FakeCall::GetFeature {
                        report_id: REPORT_ID_SHORT,
                        ..
                    }
                )
            })
            .count();
        // Baseline short (0xA1) reads: enter ack + start status + 65 block
        // write statuses + final checksum + BLDR_COMPLETE = 69; the three busy
        // start responses must add exactly three more polls.
        assert_eq!(
            status_reads,
            69 + 3,
            "expected three extra start status polls, got {status_reads} short reads"
        );
    }

    // ------------------------------------------------------------------
    // Failure paths
    // ------------------------------------------------------------------

    #[test]
    fn block_readback_mismatch_is_retried_then_succeeds() {
        let image = test_image();
        let mut harness = Harness::new();
        harness.state.borrow_mut().readback_corruptions.insert(3, 2); // first two read-backs of block 3 are corrupt
        let outcome = harness.run(&image).expect("retry must recover");
        assert_eq!(outcome.blocks_verified, 65);
        assert_eq!(outcome.blocks_written, 67, "two extra write attempts");
        let state = harness.state.borrow();
        let writes = write_commands(&state.calls);
        assert_eq!(
            writes.iter().filter(|(addr, _, _)| *addr == 0x37).count(),
            3,
            "block 3 (address 0x37) must be written three times"
        );
        let reads = read_commands(&state.calls);
        assert_eq!(reads.iter().filter(|addr| **addr == 0x37).count(), 3);
        assert!(state
            .readback_corruptions
            .values()
            .all(|remaining| *remaining == 0));
        assert_eq!(harness.progress.last().unwrap().phase, FlashPhase::Done);
    }

    #[test]
    fn persistent_block_mismatch_fails_with_actionable_error() {
        let image = test_image();
        let mut harness = Harness::new();
        harness
            .state
            .borrow_mut()
            .readback_corruptions
            .insert(7, u32::MAX); // block 7 never verifies
        let error = harness.run(&image).unwrap_err();
        match &error {
            FirmwareError::BlockVerifyFailed {
                block,
                block_count,
                addr,
                attempts,
                window_ms,
                detail,
            } => {
                assert_eq!(*block, 7);
                assert_eq!(*block_count, 65);
                assert_eq!(*addr, 0x3B);
                assert!(*attempts > 1, "expected retries, got {attempts}");
                assert!(*attempts <= 64);
                assert_eq!(*window_ms, 2_000);
                assert!(
                    detail.contains("0x003B") || detail.contains("checksum"),
                    "{detail}"
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(error.to_string().contains("replug"));
        assert!(error.recovery_hint().is_some());
        assert!(error.message_with_recovery().contains("bootloader"));
        let calls = harness.calls();
        assert!(!calls
            .iter()
            .any(|call| matches!(call, FakeCall::SetFeature(report)
                if report.len() == REPORT_SIZE_SHORT && report[1] == CMD_BLDR_CHECKSUM)));
        assert!(!calls
            .iter()
            .any(|call| matches!(call, FakeCall::SetFeature(report)
                if report.len() == REPORT_SIZE_SHORT && report[1] == CMD_BLDR_COMPLETE)));
        let failed = harness
            .progress
            .iter()
            .find(|event| event.phase == FlashPhase::Failed)
            .expect("Failed progress event");
        assert!(failed.message.contains("block 7"));
        assert!(failed.message.contains("Recovery"));
        assert_eq!(harness.progress.last().unwrap().phase, FlashPhase::Failed);
    }

    #[test]
    fn final_checksum_mismatch_fails_before_commit() {
        let image = test_image();
        let mut harness = Harness::new();
        harness.state.borrow_mut().final_checksum_override = Some(image.checksum32 ^ 0x0000_0001);
        let error = harness.run(&image).unwrap_err();
        match &error {
            FirmwareError::FinalChecksumMismatch { expected, actual } => {
                assert_eq!(*expected, image.checksum32);
                assert_eq!(*actual, image.checksum32 ^ 1);
            }
            other => panic!("unexpected error: {other:?}"),
        }
        let calls = harness.calls();
        assert!(
            !calls
                .iter()
                .any(|call| matches!(call, FakeCall::SetFeature(report)
                if report.len() == REPORT_SIZE_SHORT && report[1] == CMD_BLDR_COMPLETE)),
            "BLDR_COMPLETE must not be sent after a checksum mismatch"
        );
        assert_eq!(harness.state.borrow().factory_reset_calls, 0);
        assert_eq!(harness.progress.last().unwrap().phase, FlashPhase::Failed);
    }

    #[test]
    fn device_checksum_ignored_when_status_is_busy() {
        let image = test_image();
        let mut harness = Harness::new();
        harness.state.borrow_mut().checksum_status = STATUS_BUSY_BOOTLOADER;
        let error = harness.run(&image).unwrap_err();
        assert!(matches!(
            error,
            FirmwareError::DeviceStatus {
                operation: "final image checksum query",
                status: STATUS_BUSY_BOOTLOADER,
                expected: STATUS_OK,
            }
        ));
    }

    #[test]
    fn enter_bootloader_status_failure_fails_fast() {
        let image = test_image();
        let mut harness = Harness::new();
        harness.state.borrow_mut().enter_ack_status = 0x00;
        let error = harness.run(&image).unwrap_err();
        match &error {
            FirmwareError::EnterBootloaderRejected {
                attempts,
                last_status,
            } => {
                assert_eq!(*attempts, 9);
                assert_eq!(*last_status, 0x00);
            }
            other => panic!("unexpected error: {other:?}"),
        }
        let state = harness.state.borrow();
        assert_eq!(state.open_bootloader_calls, 0, "must not proceed to ISP");
        assert_eq!(state.wait_bootloader_calls, 0);
        assert!(state
            .calls
            .iter()
            .all(|call| matches!(call, FakeCall::SetFeature(_) | FakeCall::GetFeature { .. })));
        assert_eq!(harness.progress.last().unwrap().phase, FlashPhase::Failed);
        assert!(error.recovery_hint().is_some());
    }

    #[test]
    fn enter_bootloader_transport_errors_are_tolerated_until_wait_fails() {
        let image = test_image();
        let mut harness = Harness::new();
        harness.state.borrow_mut().enter_ack_transport_error = true;
        harness.provider.fail_wait_bootloader = true;
        let error = harness.run(&image).unwrap_err();
        assert!(matches!(error, FirmwareError::BootloaderTimeout { .. }));
        assert_eq!(harness.state.borrow().open_bootloader_calls, 0);
    }

    #[test]
    fn bootloader_never_enumerating_times_out() {
        let image = test_image();
        let mut harness = Harness::new();
        harness.provider.fail_wait_bootloader = true;
        let error = harness.run(&image).unwrap_err();
        match error {
            FirmwareError::BootloaderTimeout { timeout_ms } => assert_eq!(timeout_ms, 10_000),
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(harness.progress.last().unwrap().phase, FlashPhase::Failed);
    }

    #[test]
    fn working_mode_never_returning_times_out() {
        let image = test_image();
        let mut harness = Harness::new();
        harness.provider.fail_wait_working = true;
        let error = harness.run(&image).unwrap_err();
        match error {
            FirmwareError::WorkingModeTimeout { timeout_ms } => assert_eq!(timeout_ms, 16_000),
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(harness.calls().iter().any(|call| matches!(
            call,
            FakeCall::SetFeature(report)
                if report.len() == REPORT_SIZE_SHORT && report[1] == CMD_BLDR_COMPLETE
        )));
    }

    #[test]
    fn complete_retries_ten_times_then_fails() {
        let image = test_image();
        let mut harness = Harness::new();
        harness.state.borrow_mut().complete_status = 0x00;
        let error = harness.run(&image).unwrap_err();
        match error {
            FirmwareError::CompleteNotAcknowledged { attempts, .. } => assert_eq!(attempts, 10),
            other => panic!("unexpected error: {other:?}"),
        }
        let complete_sets = harness
            .calls()
            .iter()
            .filter(|call| {
                matches!(call, FakeCall::SetFeature(report)
                    if report.len() == REPORT_SIZE_SHORT && report[1] == CMD_BLDR_COMPLETE)
            })
            .count();
        assert_eq!(complete_sets, 10);
        assert_eq!(harness.progress.last().unwrap().phase, FlashPhase::Failed);
    }

    #[test]
    fn version_mismatch_after_flash_is_reported() {
        let image = test_image();
        let mut harness = Harness::new();
        harness.state.borrow_mut().version_after = "V1.09".to_string();
        let error = harness.run(&image).unwrap_err();
        match error {
            FirmwareError::VersionMismatch { expected, actual } => {
                assert_eq!(expected, "V1.10");
                assert_eq!(actual, "V1.09");
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(
            harness.state.borrow().factory_reset_calls,
            0,
            "factory reset must not run when the version check failed"
        );
    }

    #[test]
    fn block_readback_accepts_a1_framing() {
        let block: Vec<u8> = (0..crate::firmware::image::BLOCK_SIZE)
            .map(|index| (index % 251) as u8)
            .collect();
        let mut response = vec![0u8; REPORT_SIZE_LONG];
        response[0] = REPORT_ID_SHORT;
        response[1] = STATUS_OK;
        let checksum = crate::firmware::image::block_checksum16(&block);
        response[6..8].copy_from_slice(&checksum.to_le_bytes());
        response[LONG_HEADER_SIZE..LONG_HEADER_SIZE + block.len()].copy_from_slice(&block);
        verify_block_readback(&response, 0x34, &block)
            .expect("0xA1-framed read-back must be accepted");
    }

    #[test]
    fn version_is_checked_tolerantly() {
        let image = test_image(); // expects V1.10
        for reported in ["V1.10", "v1.10", "1.10", " V1.10 "] {
            let mut harness = Harness::new();
            harness.state.borrow_mut().version_after = reported.to_string();
            let outcome = harness.run(&image).unwrap_or_else(|error| {
                panic!("reported version {reported:?} should match: {error}")
            });
            assert_eq!(outcome.version_after, reported);
        }
        assert!(versions_equal("V1.10", "1.10"));
        assert!(versions_equal("V1.10", "v1.10"));
        assert!(!versions_equal("V1.10", "V1.9"));
        assert!(!versions_equal("V1.10", "V1.07"));
    }

    #[test]
    fn unknown_image_version_requires_a_non_empty_device_version() {
        let image = test_image();
        let mut image_without_version = image.clone();
        image_without_version.version = None;
        let mut harness = Harness::new();
        let outcome = harness.run(&image_without_version).unwrap();
        assert_eq!(outcome.version_after, "V1.10");

        let mut harness = Harness::new();
        harness.state.borrow_mut().version_after = String::new();
        let error = harness.run(&image_without_version).unwrap_err();
        assert!(matches!(error, FirmwareError::MissingDeviceVersion));
        assert_eq!(harness.progress.last().unwrap().phase, FlashPhase::Failed);
    }

    #[test]
    fn invalid_image_is_refused_before_touching_the_device() {
        let mut image = test_image();
        image.checksum32 ^= 0xFF;
        let mut harness = Harness::new();
        let error = harness.run(&image).unwrap_err();
        assert!(matches!(error, FirmwareError::ImageChecksumMismatch { .. }));
        let state = harness.state.borrow();
        assert!(state.calls.is_empty(), "no feature report may be sent");
        assert_eq!(state.open_working_calls, 0);
        assert_eq!(state.open_bootloader_calls, 0);
        assert_eq!(state.read_version_calls, 0);
        assert!(error.recovery_hint().is_none());
        assert_eq!(harness.progress.last().unwrap().phase, FlashPhase::Failed);
        assert_eq!(harness.progress.last().unwrap().percent, 0.0);
    }

    #[test]
    fn empty_and_wrong_size_images_are_refused() {
        for bytes in [
            vec![],
            vec![0u8; FIRMWARE_SIZE - 1],
            vec![0u8; FIRMWARE_SIZE + 1],
        ] {
            let error = FirmwareImage::from_bytes(bytes).unwrap_err();
            assert!(matches!(
                error,
                FirmwareError::EmptyImage | FirmwareError::InvalidImageSize { .. }
            ));
        }
        // A structurally invalid (but correctly sized) image passed directly to
        // the flasher must also be refused before the device is opened.
        let image = FirmwareImage {
            bytes: vec![0u8; FIRMWARE_SIZE],
            checksum32: 0,
            block_count: 64, // wrong
            block_size: BLOCK_SIZE,
            sha256: {
                use sha2::{Digest, Sha256};
                let digest = Sha256::digest([0u8; FIRMWARE_SIZE]);
                digest.iter().map(|b| format!("{b:02x}")).collect()
            },
            source: "test".to_string(),
            version: None,
        };
        let mut harness = Harness::new(); // all-zero bytes sum to 0
        assert!(matches!(
            harness.run(&image).unwrap_err(),
            FirmwareError::InvalidImage(_)
        ));
        assert!(harness.calls().is_empty());
    }

    // ------------------------------------------------------------------
    // Cancellation
    // ------------------------------------------------------------------

    #[test]
    fn cancel_before_start_sends_nothing() {
        let image = test_image();
        let mut harness = Harness::new();
        let error = harness.run_with_cancel(&image, &|| true).unwrap_err();
        assert!(matches!(error, FirmwareError::Cancelled));
        assert!(harness.calls().is_empty());
        assert_eq!(harness.state.borrow().open_working_calls, 0);
        assert_eq!(harness.progress.last().unwrap().phase, FlashPhase::Failed);
        assert!(harness
            .progress
            .last()
            .unwrap()
            .message
            .contains("cancelled"));
    }

    #[test]
    fn cancel_mid_flash_reports_cancelled_and_stops_writing() {
        let image = test_image();
        let mut harness = Harness::new();
        let state = Rc::clone(&harness.state);
        let cancel = move || {
            state.borrow().blocks.len() >= 5 // cancel after five blocks have been written
        };
        let error = harness.run_with_cancel(&image, &cancel).unwrap_err();
        assert!(matches!(error, FirmwareError::Cancelled));
        let state = harness.state.borrow();
        assert!(
            state.blocks.len() < 65,
            "must stop early, wrote {} blocks",
            state.blocks.len()
        );
        assert!(state.blocks.len() >= 5);
        // No whole-image checksum query / commit after cancellation.
        assert!(!state
            .calls
            .iter()
            .any(|call| matches!(call, FakeCall::SetFeature(report)
            if report.len() == REPORT_SIZE_SHORT
                && (report[1] == CMD_BLDR_CHECKSUM || report[1] == CMD_BLDR_COMPLETE))));
        assert_eq!(state.factory_reset_calls, 0);
        let failed = harness.progress.last().unwrap();
        assert_eq!(failed.phase, FlashPhase::Failed);
        assert!(failed.message.contains("cancelled"));
        assert!(failed.message.contains("Recovery"));
        assert!(error.recovery_hint().is_some());
    }

    // ------------------------------------------------------------------
    // Timing
    // ------------------------------------------------------------------

    #[test]
    fn simulated_timing_matches_official_schedule_without_sleeping() {
        let official = Timing::official();
        let simulated = Timing::simulated();
        assert!(official.real_delays);
        assert!(!simulated.real_delays);
        assert_eq!(simulated.enter_bootloader_ack_attempts, 9);
        assert_eq!(simulated.start_erase_wait_ms, 3_000);
        assert_eq!(simulated.block_retry_window_ms, 2_000);
        assert_eq!(simulated.block_interval_ms, 90);
        assert_eq!(simulated.factory_reset_settle_ms, 1_100);
        let started = std::time::Instant::now();
        simulated.pause(10_000);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "simulated timing must not sleep"
        );
        assert_eq!(simulated.max_block_attempts(), 11);
    }

    #[test]
    fn zeroed_timing_does_not_spin_forever() {
        let image = test_image();
        let mut harness = Harness::new();
        harness
            .state
            .borrow_mut()
            .readback_corruptions
            .insert(0, u32::MAX);
        let mut timing = Timing::simulated();
        timing.write_block_wait_ms = 0;
        timing.read_block_wait_ms = 0;
        timing.block_interval_ms = 0;
        timing.block_retry_window_ms = 0;
        let mut progress = Vec::new();
        let mut emit = |event: FlashProgress| progress.push(event);
        let result = flash_firmware_with_timing(
            &mut harness.provider,
            &image,
            &timing,
            &mut emit,
            &never_cancel,
        );
        assert!(matches!(
            result,
            Err(FirmwareError::BlockVerifyFailed { .. })
        ));
    }
}
