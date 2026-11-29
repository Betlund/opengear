//! Hardware and simulator device providers for the opt-in firmware updater.
//!
//! This module is only compiled into the binary when the `firmware-updater`
//! Cargo feature is enabled. The actual flashing state machine lives in
//! [`crate::firmware::bootloader`]; this file merely adapts the Linux hidraw
//! device layer (and an in-process simulator) to the [`DeviceProvider`] trait.
//!
//! Nothing here runs automatically: the only caller is the explicit
//! [`crate::app::worker::DeviceCommand::FlashFirmware`] command, which the UI
//! sends only after the user confirms the update in the dedicated dialog.

use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::device::{
    find_bootloader_interface, find_vendor_interface, DeviceController, FeatureTransport,
    HidrawTransport,
};
use crate::firmware::bootloader::{
    DeviceProvider, FlashOutcome, FlashProgress, FlashTransport, Timing,
};
use crate::firmware::{FirmwareError, FirmwareImage};
use crate::protocol::{REPORT_ID_LONG, REPORT_ID_SHORT};

/// Firmware version reported by the simulator after a successful fake update.
/// The worker reads this when it re-creates the simulated device.
static SIMULATED_VERSION_BCD: AtomicU16 = AtomicU16::new(0x0110);

/// Set by the development failure test: makes the simulated bootloader report a
/// wrong whole-image checksum so the state machine's failure path can be
/// exercised without any hardware.
static SIMULATED_FAILURE_CHECKSUM: AtomicBool = AtomicBool::new(false);

/// Enable/disable the simulated final-checksum failure.
pub fn set_simulated_checksum_failure(enabled: bool) {
    SIMULATED_FAILURE_CHECKSUM.store(enabled, Ordering::SeqCst);
}

fn simulated_checksum_failure() -> bool {
    SIMULATED_FAILURE_CHECKSUM.load(Ordering::SeqCst)
}

/// Simulated firmware version (BCD) installed by the last simulated update.
pub fn simulated_version_bcd() -> u16 {
    SIMULATED_VERSION_BCD.load(Ordering::Relaxed)
}

/// Execute the flashing state machine against either real hardware or the
/// in-process simulator. Blocking; call from the device worker thread only.
pub fn run_flash(
    simulate: bool,
    image: &FirmwareImage,
    on_progress: &mut dyn FnMut(FlashProgress),
) -> Result<FlashOutcome, FirmwareError> {
    let cancel = || false;
    if simulate {
        let mut provider =
            SimulatedDeviceProvider::new(image.version.clone(), simulated_checksum_failure());
        let timing = simulated_timing();
        let outcome = crate::firmware::bootloader::flash_firmware_with_timing(
            &mut provider,
            image,
            &timing,
            on_progress,
            &cancel,
        )?;
        SIMULATED_VERSION_BCD.store(provider.version_bcd_after(), Ordering::Relaxed);
        Ok(outcome)
    } else {
        let mut provider = RealDeviceProvider;
        crate::firmware::bootloader::flash_firmware(&mut provider, image, on_progress, &cancel)
    }
}

// ---------------------------------------------------------------------------
// Real hardware provider
// ---------------------------------------------------------------------------

/// Adapter from the hidraw feature transport to the updater's trait.
struct HidrawFlashTransport {
    inner: HidrawTransport,
}

impl FlashTransport for HidrawFlashTransport {
    fn set_feature(&mut self, report: &[u8]) -> Result<(), FirmwareError> {
        self.inner
            .set_feature(report)
            .map_err(|error| FirmwareError::Device(error.to_string()))
    }

    fn get_feature(&mut self, report_id: u8, len: usize) -> Result<Vec<u8>, FirmwareError> {
        self.inner
            .get_feature(report_id, len)
            .map_err(|error| FirmwareError::Device(error.to_string()))
    }
}

struct RealDeviceProvider;

impl RealDeviceProvider {
    fn open_working_transport() -> Result<HidrawTransport, FirmwareError> {
        HidrawTransport::open_vendor().map_err(|error| FirmwareError::Device(error.to_string()))
    }
}

/// Poll the sysfs hunts for a device until it appears or the timeout elapses.
fn wait_for_interface(timeout_ms: u64, find: fn() -> Option<crate::device::DeviceInfo>) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
    loop {
        if find().is_some() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

impl DeviceProvider for RealDeviceProvider {
    fn open_working(&mut self) -> Result<Box<dyn FlashTransport>, FirmwareError> {
        Ok(Box::new(HidrawFlashTransport {
            inner: Self::open_working_transport()?,
        }))
    }

    fn open_bootloader(&mut self) -> Result<Box<dyn FlashTransport>, FirmwareError> {
        let transport = HidrawTransport::open_bootloader()
            .map_err(|error| FirmwareError::Device(error.to_string()))?;
        Ok(Box::new(HidrawFlashTransport { inner: transport }))
    }

    fn wait_for_bootloader(&mut self, timeout_ms: u64) -> Result<(), FirmwareError> {
        if wait_for_interface(timeout_ms, find_bootloader_interface) {
            Ok(())
        } else {
            Err(FirmwareError::BootloaderTimeout { timeout_ms })
        }
    }

    fn wait_for_working(&mut self, timeout_ms: u64) -> Result<(), FirmwareError> {
        if wait_for_interface(timeout_ms, find_vendor_interface) {
            Ok(())
        } else {
            Err(FirmwareError::WorkingModeTimeout { timeout_ms })
        }
    }

    fn read_version(&mut self) -> Result<String, FirmwareError> {
        let mut controller = DeviceController::new(Self::open_working_transport()?);
        controller
            .get_version()
            .map(|version| version.version)
            .map_err(|error| FirmwareError::Device(error.to_string()))
    }

    fn factory_reset(&mut self) -> Result<(), FirmwareError> {
        let mut controller = DeviceController::new(Self::open_working_transport()?);
        controller
            .factory_reset()
            .map_err(|error| FirmwareError::Device(error.to_string()))
    }
}

// ---------------------------------------------------------------------------
// Simulator provider (development / UI verification only)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct SimFlashState {
    blocks: Vec<Vec<u8>>,
    block_count: u8,
    total_checksum: u32,
    last_short_cmd: u8,
    read_addr: u16,
    query_start: u8,
    query_end: u8,
    completed: bool,
    fail_final_checksum: bool,
}

struct SimulatedDeviceProvider {
    state: Arc<Mutex<SimFlashState>>,
    version_before: String,
    target_version: Option<String>,
    version_bcd_after: u16,
}

impl SimulatedDeviceProvider {
    fn new(target_version: Option<String>, fail_final_checksum: bool) -> Self {
        let version_before = format!("V{}", format_bcd_version_plain(simulated_version_bcd()));
        let version_bcd_after = target_version
            .as_deref()
            .and_then(version_to_bcd)
            .unwrap_or(0x0111);
        Self {
            state: Arc::new(Mutex::new(SimFlashState {
                blocks: Vec::new(),
                block_count: 0,
                total_checksum: 0,
                last_short_cmd: 0,
                read_addr: 0,
                query_start: 0,
                query_end: 0,
                completed: false,
                fail_final_checksum,
            })),
            version_before,
            target_version,
            version_bcd_after,
        }
    }

    fn version_bcd_after(&self) -> u16 {
        self.version_bcd_after
    }
}

impl DeviceProvider for SimulatedDeviceProvider {
    fn open_working(&mut self) -> Result<Box<dyn FlashTransport>, FirmwareError> {
        Ok(Box::new(SimFlashTransport {
            state: Arc::clone(&self.state),
        }))
    }

    fn open_bootloader(&mut self) -> Result<Box<dyn FlashTransport>, FirmwareError> {
        Ok(Box::new(SimFlashTransport {
            state: Arc::clone(&self.state),
        }))
    }

    fn wait_for_bootloader(&mut self, _timeout_ms: u64) -> Result<(), FirmwareError> {
        Ok(())
    }

    fn wait_for_working(&mut self, _timeout_ms: u64) -> Result<(), FirmwareError> {
        Ok(())
    }

    fn read_version(&mut self) -> Result<String, FirmwareError> {
        let completed = self
            .state
            .lock()
            .map(|state| state.completed)
            .unwrap_or(false);
        if completed {
            Ok(self
                .target_version
                .clone()
                .map(|version| normalize_display_version(&version))
                .unwrap_or_else(|| {
                    format!("V{}", format_bcd_version_plain(self.version_bcd_after))
                }))
        } else {
            Ok(self.version_before.clone())
        }
    }

    fn factory_reset(&mut self) -> Result<(), FirmwareError> {
        Ok(())
    }
}

struct SimFlashTransport {
    state: Arc<Mutex<SimFlashState>>,
}

impl FlashTransport for SimFlashTransport {
    fn set_feature(&mut self, report: &[u8]) -> Result<(), FirmwareError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| FirmwareError::Device("simulator state poisoned".into()))?;
        match report.first().copied() {
            Some(REPORT_ID_SHORT) => {
                let command = report.get(1).copied().unwrap_or(0);
                state.last_short_cmd = command;
                match command {
                    0x08 => {
                        state.query_start = report.get(2).copied().unwrap_or(0);
                        state.query_end = report.get(3).copied().unwrap_or(0);
                    }
                    0x09 => state.completed = true,
                    _ => {}
                }
                Ok(())
            }
            Some(REPORT_ID_LONG) => {
                let command = report.get(1).copied().unwrap_or(0);
                match command {
                    0x03 => {
                        state.block_count = report.get(16).copied().unwrap_or(65);
                        state.total_checksum = u32::from_le_bytes([
                            report.get(17).copied().unwrap_or(0),
                            report.get(18).copied().unwrap_or(0),
                            report.get(19).copied().unwrap_or(0),
                            report.get(20).copied().unwrap_or(0),
                        ]);
                        state.blocks = vec![vec![0u8; 1024]; usize::from(state.block_count.max(1))];
                    }
                    0x06 => {
                        let address = u16::from_le_bytes([report[2], report[3]]) as usize;
                        let index = address.saturating_sub(0x34);
                        if index < state.blocks.len() {
                            state.blocks[index].copy_from_slice(&report[16..1040]);
                        }
                    }
                    0x07 => {
                        state.read_addr = report.get(2).copied().unwrap_or(0) as u16;
                    }
                    _ => {}
                }
                Ok(())
            }
            _ => Err(FirmwareError::MalformedResponse {
                context: "simulated flash".into(),
                detail: format!("unexpected report length {}", report.len()),
            }),
        }
    }

    fn get_feature(&mut self, report_id: u8, len: usize) -> Result<Vec<u8>, FirmwareError> {
        let state = self
            .state
            .lock()
            .map_err(|_| FirmwareError::Device("simulator state poisoned".into()))?;
        let mut response = vec![0u8; len];
        if let Some(first) = response.first_mut() {
            *first = report_id;
        }
        if response.len() > 1 {
            response[1] = crate::protocol::STATUS_OK;
        }
        if report_id == REPORT_ID_SHORT {
            if state.last_short_cmd == 0x08 {
                let start = usize::from(state.query_start.saturating_sub(0x34));
                let end = usize::from(state.query_end.saturating_sub(0x33)).min(state.blocks.len());
                let total: u32 = state
                    .blocks
                    .iter()
                    .take(end)
                    .skip(start)
                    .flat_map(|block| block.iter())
                    .fold(0u32, |acc, byte| acc.wrapping_add(u32::from(*byte)));
                if response.len() >= 20 {
                    let reported = if state.fail_final_checksum {
                        !total
                    } else {
                        total
                    };
                    response[16..20].copy_from_slice(&reported.to_le_bytes());
                }
            }
        } else {
            let index = usize::from(state.read_addr.saturating_sub(0x34));
            if let Some(block) = state.blocks.get(index) {
                let checksum = crate::firmware::image::block_checksum16(block);
                if response.len() >= 8 {
                    response[6..8].copy_from_slice(&checksum.to_le_bytes());
                }
                if response.len() >= 1040 {
                    response[16..1040].copy_from_slice(block);
                }
            }
        }
        Ok(response)
    }
}

// ---------------------------------------------------------------------------
// Version helpers
// ---------------------------------------------------------------------------

fn format_bcd_version_plain(bcd: u16) -> String {
    let text = crate::protocol::format_bcd_version(bcd);
    text.trim_start_matches(['v', 'V']).to_string()
}

fn normalize_display_version(version: &str) -> String {
    let trimmed = version.trim();
    if trimmed.starts_with(['v', 'V']) {
        trimmed.to_string()
    } else {
        format!("V{trimmed}")
    }
}

/// Convert a firmware version string (`"1.10"`, `"V1.11"`) to the BCD-ish value
/// the device reports (e.g. `"1.10"` -> `0x0110`).
fn version_to_bcd(version: &str) -> Option<u16> {
    let parsed = crate::firmware::release::parse_version(version)?;
    let digits = format!("{:02}{:02}", parsed.major, parsed.minor);
    u16::from_str_radix(&digits, 16).ok()
}

/// Timing used by the simulated updater.
///
/// By default the simulated flash runs instantly (zero delays) so the UI tests
/// stay fast. Setting `OPGEAR_SLOW_FLASH=1` keeps the same protocol schedule but
/// sleeps briefly at each step, which lets the screenshot pipeline capture the
/// in-progress dialog and lets developers observe the progress bar.
fn simulated_timing() -> Timing {
    let mut timing = Timing::simulated();
    if std::env::var_os("OPGEAR_SLOW_FLASH").is_some() {
        timing.real_delays = true;
        timing.bootloader_settle_ms = 150;
        timing.start_erase_wait_ms = 250;
        timing.start_settle_ms = 100;
        timing.write_block_wait_ms = 15;
        timing.read_block_wait_ms = 15;
        timing.block_interval_ms = 25;
        timing.checksum_wait_ms = 60;
        timing.complete_wait_ms = 60;
        timing.working_wait_ms = 300;
        timing.factory_reset_settle_ms = 120;
    }
    timing
}
