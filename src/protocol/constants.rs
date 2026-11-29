//! Wire protocol constants for the Endgame Gear OP1 8k v2.
//!
//! Every value in this module is derived from the static reverse engineering of
//! the official Configuration Tool v1.07 / Firmware Updater v1.10 (see the
//! project `docs/` directory). Keep this file in sync with the reference
//! Python implementation at `EndGameGear鼠标驱动逆向/src/op1_8k_v2_driver/`.

/// USB vendor ID (Endgame Gear).
pub const VENDOR_ID: u16 = 0x3367;
/// USB product ID of the mouse in application (working) mode.
pub const PRODUCT_ID: u16 = 0x1978;
/// USB product ID of the mouse in bootloader (ISP) mode. Never used by the
/// default build; only the opt-in firmware updater feature knows about it.
pub const BOOTLOADER_PRODUCT_ID: u16 = 0x1977;

/// HID usage page of the vendor configuration collection (interface 1).
pub const VENDOR_USAGE_PAGE: u16 = 0xFF01;
/// HID usage of the vendor configuration collection.
pub const VENDOR_USAGE: u16 = 0x0002;
/// HID usage page of the asynchronous event collection.
pub const EVENT_USAGE_PAGE: u16 = 0xFF02;

/// Short feature report (`HIDIOCSFEATURE`/`HIDIOCGFEATURE`) size.
pub const REPORT_SIZE_SHORT: usize = 64;
/// Report ID of the short feature report.
pub const REPORT_ID_SHORT: u8 = 0xA1;
/// Long feature report size.
pub const REPORT_SIZE_LONG: usize = 1041;
/// Report ID of the long feature report.
pub const REPORT_ID_LONG: u8 = 0xA0;
/// Size of the long report's command header before the 1024-byte payload.
pub const LONG_HEADER_SIZE: usize = 16;

/// Buffer length used for the configuration read-back `GET_FEATURE`.
///
/// The firmware frames the long configuration response as report ID `0xA1`
/// (not `0xA0`): a `GET_FEATURE(0xA1)` with a large buffer returns the 16-byte
/// header plus the 1024-byte payload. This was established empirically on Linux
/// (the official Windows HID wrapper hides the report-ID difference) and
/// matches independent Linux implementations of this mouse. The request is
/// three bytes shorter than the full `0xA0` write report because that is the
/// length the firmware answers with; the last two padding bytes are reserved
/// zero bytes and are not modelled by the driver.
pub const CONFIG_READ_REPORT_SIZE: usize = REPORT_SIZE_LONG - 3;
/// Size of the configuration payload inside the long report.
pub const CONFIG_PAYLOAD_SIZE: usize = 1024;

/// Report ID of the asynchronous hardware event input report.
pub const REPORT_ID_EVENT: u8 = 0x03;
/// Size of the asynchronous hardware event input report.
pub const REPORT_SIZE_EVENT: usize = 8;

/// Report ID of the raw "read block" response used by the bootloader.
pub const REPORT_ID_BOOTLOADER_LONG: u8 = 0xA0;

/// Asynchronous event code: hardware CPI stage switch (value `0..=3`).
pub const EVENT_CPI_STAGE: u8 = 0x02;
/// Asynchronous event code: hardware polling rate switch (value is a rate code).
pub const EVENT_POLLING_RATE: u8 = 0x06;
/// Asynchronous event code: raw diagnostic numeric value.
pub const EVENT_DIAG_VALUE: u8 = 0xB4;

// ---------------------------------------------------------------------------
// Command codes (byte[1] of the feature report)
// ---------------------------------------------------------------------------

/// Working mode: read firmware version + info (`0xA1`, 64 B).
pub const CMD_GET_FW_VERSION: u8 = 0x02;
/// Working mode: write the full 1024-byte configuration (`0xA0`, 1041 B).
pub const CMD_WRITE_CONFIG: u8 = 0x11;
/// Working mode: stage a configuration readback (`0xA1` 64 B, then GET `0xA0`).
pub const CMD_READ_CONFIG: u8 = 0x12;
/// Working mode: restore factory defaults (`0xA1`, 64 B).
pub const CMD_FACTORY_RESET: u8 = 0x13;
/// Working mode: enter the bootloader (`0xA1`, 64 B) with magic `00 5A A5 32`.
pub const CMD_ENTER_BOOTLOADER: u8 = 0x3A;

// Bootloader (ISP) commands. `0xA0` carries 1024-byte blocks, `0xA1` status.
/// `BLDR_START`: block count + full image checksum; triggers flash erase.
pub const CMD_BLDR_START: u8 = 0x03;
/// Write one 1024-byte firmware block.
pub const CMD_BLDR_WRITE_BLOCK: u8 = 0x06;
/// Read back one 1024-byte firmware block for verification.
pub const CMD_BLDR_READ_BLOCK: u8 = 0x07;
/// Query the checksum of a block range.
pub const CMD_BLDR_CHECKSUM: u8 = 0x08;
/// `BLDR_COMPLETE`: commit and reboot into application mode.
pub const CMD_BLDR_COMPLETE: u8 = 0x09;

/// Status byte value meaning "operation finished successfully".
pub const STATUS_OK: u8 = 0x01;
/// Working-mode status byte meaning "device busy, poll again".
pub const STATUS_BUSY: u8 = 0x03;
/// Bootloader-mode status byte meaning "device busy, poll again".
pub const STATUS_BUSY_BOOTLOADER: u8 = 0x04;

// ---------------------------------------------------------------------------
// Timing (mirrors the official Windows tools, in milliseconds)
// ---------------------------------------------------------------------------

pub const WAIT_VERSION_MS: u64 = 50;
pub const WAIT_READ_CONFIG_MS: u64 = 80;
pub const WAIT_WRITE_CONFIG_MS: u64 = 300;
pub const WAIT_WRITE_RETRY_STEP_MS: u64 = 50;
pub const WAIT_FACTORY_RESET_MS: u64 = 1100;
pub const BUSY_POLL_INITIAL_MS: u64 = 100;
pub const BUSY_POLL_TIMEOUT_MS: u64 = 1000;
pub const MAX_TRANSFER_RETRIES: usize = 3;
pub const TRANSFER_RETRY_DELAY_MS: u64 = 50;

// Bootloader timings.
pub const WAIT_ENTER_BOOTLOADER_MS: u64 = 3000;
pub const WAIT_BLDR_START_MS: u64 = 3000;
pub const WAIT_BLDR_WRITE_MS: u64 = 50;
pub const WAIT_BLDR_READ_MS: u64 = 50;
pub const WAIT_BLDR_CHECKSUM_MS: u64 = 100;
pub const WAIT_BLDR_COMPLETE_MS: u64 = 50;
pub const BLDR_BUSY_POLL_TIMEOUT_MS: u64 = 2000;
pub const BLDR_BLOCK_INTERVAL_MS: u64 = 90;

// ---------------------------------------------------------------------------
// Configuration payload offsets (inside the 1024-byte payload)
// ---------------------------------------------------------------------------

pub const OFF_PROFILE_HEADER: usize = 0x00;
pub const OFF_RESERVED_01_04: usize = 0x01;
pub const OFF_POLLING_RATE: usize = 0x05;
pub const OFF_SENSOR_FLAGS: usize = 0x06;
pub const OFF_RESERVED_07: usize = 0x07;
pub const OFF_LED_ON_LIFTOFF: usize = 0x08;
pub const OFF_LOD: usize = 0x09;
pub const OFF_ANGLE_SNAPPING: usize = 0x0A;
pub const OFF_TUNING_BITS: usize = 0x0B;
pub const OFF_MOTION_SYNC: usize = 0x0C;
pub const OFF_ACTIVE_CPI_STAGE: usize = 0x0D;
pub const OFF_CPI_STAGE_COUNT: usize = 0x0E;
pub const OFF_RESERVED_0F_22: usize = 0x0F;
pub const OFF_CPI_STAGES: usize = 0x23;
pub const OFF_BUTTONS: usize = 0x37;
pub const OFF_GLASS_MODE: usize = 0x6F;
pub const OFF_SENSOR_ANGLE: usize = 0x70;
pub const OFF_MOTION_JITTER: usize = 0x71;
pub const OFF_MCF_UNLOCK: usize = 0x72;
pub const OFF_PADDING_TAIL: usize = 0x73;

/// Number of CPI stages supported by the firmware.
pub const CPI_STAGE_COUNT: usize = 4;
/// Wire stride of one CPI stage entry.
pub const CPI_STAGE_STRIDE: usize = 5;
/// Number of remappable button slots.
pub const BUTTON_SLOT_COUNT: usize = 8;
/// Wire stride of one button binding entry.
pub const BUTTON_SLOT_STRIDE: usize = 7;

// ---------------------------------------------------------------------------
// Sensor flags (wire[0x06])
// ---------------------------------------------------------------------------

pub const FLAG_SLAMCLICK_FILTER: u8 = 0x01;
pub const FLAG_FORCE_MAX_FPS: u8 = 0x10;

// ---------------------------------------------------------------------------
// CPI limits and quantization
// ---------------------------------------------------------------------------

pub const CPI_MIN: u16 = 10;
pub const CPI_MAX: u16 = 30000;
pub const CPI_STEP_LOW: u16 = 10;
pub const CPI_STEP_HIGH: u16 = 50;
pub const CPI_HIGH_THRESHOLD: u16 = 10000;

// ---------------------------------------------------------------------------
// Multiclick filter / SPDT
// ---------------------------------------------------------------------------

pub const MCF_MIN_MS: u8 = 0;
pub const MCF_MAX_MS: u8 = 25;
pub const SPDT_GX_SAFE: u8 = 0xF0;
pub const SPDT_GX_SPEED: u8 = 0xF1;

/// Sensor angle tuning range (signed degrees).
pub const SENSOR_ANGLE_MIN: i8 = -127;
pub const SENSOR_ANGLE_MAX: i8 = 127;

// ---------------------------------------------------------------------------
// Polling rate table
// ---------------------------------------------------------------------------

/// All supported polling rates as `(hz, wire_code)`.
pub const POLLING_RATES: [(u32, u8); 7] = [
    (125, 0x40),
    (250, 0x20),
    (500, 0x10),
    (1000, 0x08),
    (2000, 0x04),
    (4000, 0x02),
    (8000, 0x01),
];

/// Convert a nominal polling rate in Hz to its wire code.
pub fn polling_hz_to_code(hz: u32) -> Option<u8> {
    POLLING_RATES
        .iter()
        .find(|(rate, _)| *rate == hz)
        .map(|(_, code)| *code)
}

/// Convert a wire code to its nominal polling rate in Hz.
pub fn polling_code_to_hz(code: u8) -> Option<u32> {
    POLLING_RATES
        .iter()
        .find(|(_, c)| *c == code)
        .map(|(hz, _)| *hz)
}

/// Convert the asynchronous hardware event polling byte (`0x01/0x02/0x04/0x08/0x10/0x20/0x40`)
/// to Hz. This byte uses the same encoding as [`POLLING_RATES`].
pub fn polling_event_to_hz(byte: u8) -> Option<u32> {
    polling_code_to_hz(byte)
}

// ---------------------------------------------------------------------------
// LOD table
// ---------------------------------------------------------------------------

/// Normal-mode LOD codes `0..=10` map to 0.7 mm .. 1.7 mm in 0.1 mm steps.
pub fn lod_normal_mm(code: u8) -> Option<f32> {
    if code <= 10 {
        Some((7 + code as u32) as f32 / 10.0)
    } else {
        None
    }
}

/// Normal-mode LOD: millimetres to wire code (`round(mm * 10) - 7`).
pub fn lod_normal_code(mm: f32) -> Option<u8> {
    let code = (mm * 10.0).round() as i32 - 7;
    if (0..=10).contains(&code) {
        Some(code as u8)
    } else {
        None
    }
}

/// Glass-mode LOD codes: 1 = 1.0 mm, 2 = 2.0 mm.
pub fn lod_glass_mm(code: u8) -> Option<f32> {
    match code {
        1 => Some(1.0),
        2 => Some(2.0),
        _ => None,
    }
}

/// Glass-mode LOD: millimetres to wire code.
pub fn lod_glass_code(mm: f32) -> Option<u8> {
    if (mm - 1.0).abs() < 0.05 {
        Some(1)
    } else if (mm - 2.0).abs() < 0.05 {
        Some(2)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Sensor report descriptors observed on real hardware (used by tests and by the
// discovery layer's self-check).
// ---------------------------------------------------------------------------

/// 69-byte Boot Mouse report descriptor (interface 0).
pub const BOOT_MOUSE_REPORT_DESC_HEX: &str = concat!(
    "05010902a10185010901a10005091901290815002501950875018102050109300931",
    "16008026ff7f75109502810609381581257f950175088106050c0a380295018106c0c0"
);

/// 156-byte composite report descriptor (interface 1).
pub const COMPOSITE_REPORT_DESC_HEX: &str = concat!(
    "05010906a1018502050719e029e71500250175019508810295017508810195057508",
    "150125650507190129658100c00601ff0902a10185a17508953f150025010921b103",
    "85a075809541150025010922b103c0050c0901a101850619012a3c021501263c0295",
    "0175108100c00602ff0901a1018503190129ff15002500950775088101c00602ff09",
    "02a1018508190129ff15002500953f75088101c0"
);
