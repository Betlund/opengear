//! Hardware-free in-memory firmware simulator.
//!
//! [`SimulatedTransport`] implements [`FeatureTransport`] with the working-mode
//! behaviour of the OP1 8k v2 firmware (v1.10):
//!
//! * `GET_FW_VERSION` returns BCD `0x0110` (`V1.10`),
//! * `READ_CONFIG` returns the current 1024-byte payload,
//! * `WRITE_CONFIG` stores the payload,
//! * `FACTORY_RESET` restores [`crate::protocol::default_payload`],
//! * input reports can be queued as asynchronous hardware events.
//!
//! It also supports fault injection (busy responses, transient transfer errors,
//! failed write acknowledgements) and an optional artificial latency, so the
//! whole UI / worker / protocol stack can be exercised without a device. Use
//! [`DeviceController::with_timing`](super::transport::DeviceController::with_timing)
//! with [`Timing::instant`](super::transport::Timing::instant) to make it fast.

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use super::discovery::DeviceInfo;
use super::transport::{FeatureTransport, TransportError};
use crate::protocol::{
    decode_config_payload, default_payload, patch_payload, polling_hz_to_code, DeviceEvent,
    MouseConfig, ProtocolError, CMD_FACTORY_RESET, CMD_GET_FW_VERSION, CMD_READ_CONFIG,
    CMD_WRITE_CONFIG, COMPOSITE_REPORT_DESC_HEX, CONFIG_PAYLOAD_SIZE, EVENT_CPI_STAGE,
    EVENT_DIAG_VALUE, EVENT_POLLING_RATE, LONG_HEADER_SIZE, PRODUCT_ID, REPORT_ID_EVENT,
    REPORT_ID_LONG, REPORT_ID_SHORT, REPORT_SIZE_LONG, REPORT_SIZE_SHORT, STATUS_BUSY, STATUS_OK,
    VENDOR_ID,
};

/// Status byte the simulator reports for a failed write acknowledgement.
///
/// `0x01` is OK and `0x03` is busy (which would trigger busy polling); the
/// official tool's write retry ladder is entered for any other status, so the
/// simulator uses `0x02` as a generic firmware error.
const STATUS_SYNTHETIC_ERROR: u8 = 0x02;

/// Firmware version reported by the simulator (`0x0110` = `V1.10`).
pub const SIMULATED_FW_VERSION_BCD: u16 = 0x0110;

/// Counters describing what the simulated firmware has seen.
///
/// Useful in tests to assert retry / busy-poll behaviour without inspecting
/// private state.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SimStats {
    /// Number of `SET_FEATURE` calls received.
    pub set_feature_calls: u64,
    /// Number of `GET_FEATURE` calls received.
    pub get_feature_calls: u64,
    /// Number of input-report reads received.
    pub read_input_calls: u64,
    /// Number of `WRITE_CONFIG` payloads committed.
    pub writes_applied: u64,
    /// Number of `FACTORY_RESET` commands executed.
    pub factory_resets: u64,
    /// Number of `GET_FEATURE` calls answered with status `0x03` (busy).
    pub busy_responses: u64,
    /// Number of injected transient errors / failed acknowledgements returned.
    pub injected_errors: u64,
}

/// In-memory OP1 8k v2 firmware simulator.
///
/// # Example
///
/// ```no_run
/// use opengear::device::{DeviceController, SimulatedTransport, Timing};
/// use opengear::protocol::{default_payload, MouseConfig};
///
/// let mut controller = DeviceController::with_timing(SimulatedTransport::new(), Timing::instant());
/// let version = controller.get_version().expect("simulated version");
/// assert_eq!(version.version, "V1.10");
/// assert_eq!(controller.read_config().expect("simulated config").config, MouseConfig::default());
/// controller.write_config(&default_payload()).expect("simulated write");
/// ```
#[derive(Debug)]
pub struct SimulatedTransport {
    payload: [u8; CONFIG_PAYLOAD_SIZE],
    version_bcd: u16,
    last_command: Option<u8>,
    busy_reads_remaining: u32,
    set_errors_remaining: u32,
    get_errors_remaining: u32,
    write_ack_failures_remaining: u32,
    input_reports: VecDeque<Vec<u8>>,
    latency: Duration,
    stats: SimStats,
}

impl SimulatedTransport {
    /// Create a simulator holding the factory-default configuration.
    pub fn new() -> Self {
        Self {
            payload: default_payload(),
            version_bcd: SIMULATED_FW_VERSION_BCD,
            last_command: None,
            busy_reads_remaining: 0,
            set_errors_remaining: 0,
            get_errors_remaining: 0,
            write_ack_failures_remaining: 0,
            input_reports: VecDeque::new(),
            latency: Duration::ZERO,
            stats: SimStats::default(),
        }
    }

    /// Create a simulator that sleeps `latency` on every simulated transfer.
    pub fn with_latency(latency: Duration) -> Self {
        let mut simulator = Self::new();
        simulator.latency = latency;
        simulator
    }

    /// [`DeviceInfo`] describing the simulated device, for hardware-free UI
    /// testing (never present in real sysfs).
    pub fn device_info() -> DeviceInfo {
        DeviceInfo {
            devnode: PathBuf::from("/dev/simulated-op1-8k-v2"),
            sysfs_path: PathBuf::from("/sys/simulated/op1-8k-v2"),
            vid: VENDOR_ID,
            pid: PRODUCT_ID,
            product_name: "Endgame Gear OP1 8k v2 (simulated)".to_string(),
            report_descriptor_len: COMPOSITE_REPORT_DESC_HEX.len() / 2,
            is_vendor_config: true,
            is_bootloader: false,
        }
    }

    /// Pending fault-injection and traffic counters.
    pub fn stats(&self) -> SimStats {
        self.stats
    }

    /// Current 1024-byte configuration payload.
    pub fn payload(&self) -> &[u8; CONFIG_PAYLOAD_SIZE] {
        &self.payload
    }

    /// Replace the configuration payload directly (as if another tool had
    /// written it). Use [`SimulatedTransport::set_config`] to patch a decoded
    /// [`MouseConfig`] instead.
    pub fn set_payload(&mut self, payload: [u8; CONFIG_PAYLOAD_SIZE]) {
        self.payload = payload;
    }

    /// Mutable access to the payload, for tests that corrupt reserved bytes.
    pub fn payload_mut(&mut self) -> &mut [u8; CONFIG_PAYLOAD_SIZE] {
        &mut self.payload
    }

    /// Decode the current payload into the user-facing configuration model.
    pub fn config(&self) -> Result<MouseConfig, ProtocolError> {
        decode_config_payload(&self.payload)
    }

    /// Patch the current payload with `config`, keeping reserved bytes intact.
    pub fn set_config(&mut self, config: &MouseConfig) -> Result<(), ProtocolError> {
        self.payload = patch_payload(&self.payload, config)?;
        Ok(())
    }

    /// Firmware version BCD value the simulator reports.
    pub fn version_bcd(&self) -> u16 {
        self.version_bcd
    }

    /// Override the firmware version BCD value (e.g. to test an update prompt).
    pub fn set_version_bcd(&mut self, version_bcd: u16) {
        self.version_bcd = version_bcd;
    }

    /// Artificial latency applied to every simulated transfer.
    pub fn latency(&self) -> Duration {
        self.latency
    }

    /// Set or clear the artificial per-transfer latency.
    pub fn set_latency(&mut self, latency: Duration) {
        self.latency = latency;
    }

    /// Make the next `count` `GET_FEATURE` calls report status `0x03` (busy).
    pub fn inject_busy_reads(&mut self, count: u32) {
        self.busy_reads_remaining = self.busy_reads_remaining.saturating_add(count);
    }

    /// Make the next `count` `SET_FEATURE` calls fail with a transient `EAGAIN`.
    pub fn inject_set_errors(&mut self, count: u32) {
        self.set_errors_remaining = self.set_errors_remaining.saturating_add(count);
    }

    /// Make the next `count` `GET_FEATURE` calls fail with a transient `EIO`.
    pub fn inject_get_errors(&mut self, count: u32) {
        self.get_errors_remaining = self.get_errors_remaining.saturating_add(count);
    }

    /// Make the next `count` write acknowledgements report a firmware error
    /// (`0x02`) instead of `0x01`, exercising the write retry ladder.
    pub fn inject_write_ack_failures(&mut self, count: u32) {
        self.write_ack_failures_remaining = self.write_ack_failures_remaining.saturating_add(count);
    }

    /// Clear all pending fault injections (queued input reports are kept).
    pub fn clear_injections(&mut self) {
        self.busy_reads_remaining = 0;
        self.set_errors_remaining = 0;
        self.get_errors_remaining = 0;
        self.write_ack_failures_remaining = 0;
    }

    /// Queue an asynchronous hardware event (an 8-byte input report `0x03`).
    ///
    /// Unsupported polling rates are encoded as value `0` and decoded back as
    /// [`DeviceEvent::Unknown`].
    pub fn inject_event(&mut self, event: DeviceEvent) {
        let (code, value) = match event {
            DeviceEvent::CpiStage(stage) => (EVENT_CPI_STAGE, stage),
            DeviceEvent::PollingRate(hz) => {
                (EVENT_POLLING_RATE, polling_hz_to_code(hz).unwrap_or(0))
            }
            DeviceEvent::Diagnostic(value) => (EVENT_DIAG_VALUE, value),
            DeviceEvent::Unknown { code, value } => (code, value),
        };
        self.input_reports
            .push_back(vec![REPORT_ID_EVENT, code, value, 0, 0, 0, 0, 0]);
    }

    /// Queue a raw input report (used to test that non-event reports are
    /// skipped by the controller).
    pub fn push_input_report(&mut self, report: impl Into<Vec<u8>>) {
        self.input_reports.push_back(report.into());
    }

    /// Number of queued input reports not yet consumed.
    pub fn pending_input_reports(&self) -> usize {
        self.input_reports.len()
    }

    fn sleep_latency(&self) {
        if !self.latency.is_zero() {
            thread::sleep(self.latency);
        }
    }

    fn transient_error(errno: libc::c_int) -> TransportError {
        TransportError::Io(io::Error::from_raw_os_error(errno))
    }
}

impl Default for SimulatedTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl FeatureTransport for SimulatedTransport {
    fn set_feature(&mut self, report: &[u8]) -> Result<(), TransportError> {
        self.stats.set_feature_calls += 1;
        self.sleep_latency();

        if self.set_errors_remaining > 0 {
            self.set_errors_remaining -= 1;
            self.stats.injected_errors += 1;
            return Err(Self::transient_error(libc::EAGAIN));
        }

        let report_id = report
            .first()
            .copied()
            .ok_or_else(|| TransportError::InvalidReport("empty Feature Report".to_string()))?;
        match report_id {
            REPORT_ID_SHORT => {
                if report.len() != REPORT_SIZE_SHORT {
                    return Err(TransportError::InvalidReport(format!(
                        "0x{REPORT_ID_SHORT:02X} Feature Report must be {REPORT_SIZE_SHORT} bytes, got {}",
                        report.len()
                    )));
                }
                let command = report[1];
                self.last_command = Some(command);
                if command == CMD_FACTORY_RESET {
                    self.payload = default_payload();
                    self.stats.factory_resets += 1;
                }
                Ok(())
            }
            REPORT_ID_LONG => {
                if report.len() != REPORT_SIZE_LONG {
                    return Err(TransportError::InvalidReport(format!(
                        "0x{REPORT_ID_LONG:02X} Feature Report must be {REPORT_SIZE_LONG} bytes, got {}",
                        report.len()
                    )));
                }
                let command = report[1];
                self.last_command = Some(command);
                if command == CMD_WRITE_CONFIG {
                    self.payload.copy_from_slice(
                        &report[LONG_HEADER_SIZE..LONG_HEADER_SIZE + CONFIG_PAYLOAD_SIZE],
                    );
                    self.stats.writes_applied += 1;
                }
                Ok(())
            }
            other => Err(TransportError::InvalidReport(format!(
                "unexpected Feature Report ID 0x{other:02X}"
            ))),
        }
    }

    #[allow(clippy::collapsible_match)]
    fn get_feature(&mut self, report_id: u8, len: usize) -> Result<Vec<u8>, TransportError> {
        self.stats.get_feature_calls += 1;
        self.sleep_latency();

        if self.get_errors_remaining > 0 {
            self.get_errors_remaining -= 1;
            self.stats.injected_errors += 1;
            return Err(Self::transient_error(libc::EIO));
        }

        if self.busy_reads_remaining > 0 {
            self.busy_reads_remaining -= 1;
            self.stats.busy_responses += 1;
            let mut response = vec![0u8; len];
            if len > 0 {
                response[0] = report_id;
            }
            if len > 1 {
                response[1] = STATUS_BUSY;
            }
            return Ok(response);
        }

        match report_id {
            REPORT_ID_SHORT if len > REPORT_SIZE_SHORT => {
                // Long configuration read-back: on real Linux hardware the
                // firmware frames it as report ID 0xA1 (the RE document's
                // "0xA0" response is normalised by the Windows HID wrapper).
                if self.last_command.take() != Some(CMD_READ_CONFIG) {
                    return Err(TransportError::InvalidReport(
                        "long 0xA1 Feature Report requested without a staged READ_CONFIG command"
                            .to_string(),
                    ));
                }
                let mut response = vec![0u8; len];
                response[0] = REPORT_ID_SHORT;
                response[1] = STATUS_OK;
                let payload_start = LONG_HEADER_SIZE;
                let payload_end = (payload_start + CONFIG_PAYLOAD_SIZE).min(response.len());
                if payload_end > payload_start {
                    response[payload_start..payload_end]
                        .copy_from_slice(&self.payload[..payload_end - payload_start]);
                }
                Ok(response)
            }
            REPORT_ID_SHORT => {
                if len != REPORT_SIZE_SHORT {
                    return Err(TransportError::InvalidReport(format!(
                        "0x{REPORT_ID_SHORT:02X} Feature Report must be {REPORT_SIZE_SHORT} bytes, got {len}"
                    )));
                }
                let mut response = vec![0u8; REPORT_SIZE_SHORT];
                response[0] = REPORT_ID_SHORT;
                response[1] = STATUS_OK;

                // A GET after a command is that command's acknowledgement; the
                // staged command is consumed so duplicate reads do not replay
                // a stale response.
                match self.last_command.take() {
                    Some(CMD_GET_FW_VERSION) => {
                        response[17..19].copy_from_slice(&self.version_bcd.to_le_bytes());
                    }
                    Some(CMD_WRITE_CONFIG) => {
                        if self.write_ack_failures_remaining > 0 {
                            self.write_ack_failures_remaining -= 1;
                            self.stats.injected_errors += 1;
                            response[1] = STATUS_SYNTHETIC_ERROR;
                        }
                    }
                    _ => {}
                }
                Ok(response)
            }
            REPORT_ID_LONG => {
                if len != REPORT_SIZE_LONG {
                    return Err(TransportError::InvalidReport(format!(
                        "0x{REPORT_ID_LONG:02X} Feature Report must be {REPORT_SIZE_LONG} bytes, got {len}"
                    )));
                }
                self.last_command = None;
                let mut response = vec![0u8; REPORT_SIZE_LONG];
                response[0] = REPORT_ID_LONG;
                response[1] = STATUS_OK;
                response[LONG_HEADER_SIZE..LONG_HEADER_SIZE + CONFIG_PAYLOAD_SIZE]
                    .copy_from_slice(&self.payload);
                Ok(response)
            }
            other => Err(TransportError::InvalidReport(format!(
                "unexpected Feature Report ID 0x{other:02X}"
            ))),
        }
    }

    fn read_input_report(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, TransportError> {
        self.stats.read_input_calls += 1;
        if let Some(report) = self.input_reports.pop_front() {
            return Ok(Some(report));
        }
        // Model a realistic timeout: wait up to the requested budget.
        if !self.latency.is_zero() && timeout_ms > 0 {
            thread::sleep(
                self.latency
                    .min(Duration::from_millis(u64::from(timeout_ms))),
            );
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::transport::{DeviceController, DeviceError, Timing};
    use crate::protocol::{default_payload, patch_payload, DeviceEvent, MouseConfig};

    fn instant_controller() -> DeviceController<SimulatedTransport> {
        DeviceController::with_timing(SimulatedTransport::new(), Timing::instant())
    }

    fn pollable_timing() -> Timing {
        Timing {
            busy_poll_timeout: Duration::from_millis(250),
            busy_poll_min_interval: Duration::from_millis(1),
            busy_poll_max_interval: Duration::from_millis(2),
            ..Timing::instant()
        }
    }

    #[test]
    fn simulator_starts_with_factory_defaults() {
        let simulator = SimulatedTransport::new();
        assert_eq!(simulator.payload(), &default_payload());
        assert_eq!(
            simulator.config().expect("factory config"),
            MouseConfig::default()
        );
        assert_eq!(simulator.version_bcd(), 0x0110);
        assert_eq!(simulator.stats(), SimStats::default());
        assert_eq!(simulator.pending_input_reports(), 0);
    }

    #[test]
    fn simulated_device_info_looks_like_the_real_interface() {
        let info = SimulatedTransport::device_info();
        assert_eq!(info.vid, VENDOR_ID);
        assert_eq!(info.pid, PRODUCT_ID);
        assert!(info.is_vendor_config);
        assert!(!info.is_bootloader);
        assert_eq!(info.report_descriptor_len, 156);
        assert!(info.display_name().contains("simulated"));
    }

    #[test]
    fn controller_round_trip_against_simulator() {
        let mut controller = instant_controller();

        let version = controller.get_version().expect("version");
        assert_eq!(version.raw_bcd, 0x0110);
        assert_eq!(version.version, "V1.10");

        let readback = controller.read_config().expect("read config");
        assert_eq!(readback.config, MouseConfig::default());
        assert_eq!(readback.payload, default_payload());

        let mut config = readback.config;
        config.polling_hz = 4000;
        config.lod = 5;
        config.angle_snapping = true;
        let payload = patch_payload(&readback.payload, &config).expect("patch payload");
        controller.write_config(&payload).expect("write config");

        let readback = controller.read_config().expect("read back");
        assert_eq!(readback.config.polling_hz, 4000);
        assert_eq!(readback.config.lod, 5);
        assert!(readback.config.angle_snapping);
        assert_eq!(controller.transport().stats().writes_applied, 1);

        controller.factory_reset().expect("factory reset");
        let readback = controller.read_config().expect("read factory config");
        assert_eq!(readback.config, MouseConfig::default());
        assert_eq!(readback.payload, default_payload());
        assert_eq!(controller.transport().stats().factory_resets, 1);
    }

    #[test]
    fn busy_injection_is_polled_away() {
        let mut simulator = SimulatedTransport::new();
        simulator.inject_busy_reads(2);
        let mut controller = DeviceController::with_timing(simulator, pollable_timing());

        let readback = controller.read_config().expect("busy polling must recover");
        assert_eq!(readback.config, MouseConfig::default());
        assert_eq!(controller.transport().stats().busy_responses, 2);
        assert_eq!(controller.transport().stats().get_feature_calls, 3);
    }

    #[test]
    fn transient_set_errors_are_retried() {
        let mut simulator = SimulatedTransport::new();
        simulator.inject_set_errors(2);
        let mut controller = DeviceController::with_timing(simulator, Timing::instant());

        let version = controller.get_version().expect("retry must recover");
        assert_eq!(version.version, "V1.10");
        assert_eq!(controller.transport().stats().set_feature_calls, 3);
        assert_eq!(controller.transport().stats().injected_errors, 2);
    }

    #[test]
    fn transient_get_errors_are_retried() {
        let mut simulator = SimulatedTransport::new();
        simulator.inject_get_errors(1);
        let mut controller = DeviceController::with_timing(simulator, Timing::instant());

        controller.read_config().expect("get retry must recover");
        assert_eq!(controller.transport().stats().get_feature_calls, 2);
    }

    #[test]
    fn write_ack_failures_enter_the_retry_ladder() {
        let mut simulator = SimulatedTransport::new();
        simulator.inject_write_ack_failures(1);
        let mut controller = DeviceController::with_timing(simulator, Timing::instant());

        controller
            .write_config(&default_payload())
            .expect("second acknowledgement must succeed");
        let stats = controller.transport().stats();
        assert_eq!(stats.writes_applied, 2);
        assert_eq!(stats.set_feature_calls, 2);
        assert_eq!(stats.get_feature_calls, 2);
    }

    #[test]
    fn write_ack_failure_exhausts_the_retry_ladder() {
        let mut simulator = SimulatedTransport::new();
        simulator.inject_write_ack_failures(10);
        let mut controller = DeviceController::with_timing(simulator, Timing::instant());

        let error = controller
            .write_config(&default_payload())
            .expect_err("all acknowledgements fail");
        assert!(matches!(
            error,
            DeviceError::WriteConfigFailed {
                attempts: 3,
                status: STATUS_SYNTHETIC_ERROR
            }
        ));
        assert_eq!(controller.transport().stats().writes_applied, 3);
    }

    #[test]
    fn injected_events_are_delivered_to_read_event() {
        let mut simulator = SimulatedTransport::new();
        simulator.inject_event(DeviceEvent::CpiStage(2));
        let mut controller = DeviceController::with_timing(simulator, Timing::instant());

        assert_eq!(
            controller.read_event(0).expect("event"),
            Some(DeviceEvent::CpiStage(2))
        );
        assert_eq!(
            controller.read_event(0).expect("timeout"),
            None,
            "queue must be drained"
        );

        controller
            .transport_mut()
            .inject_event(DeviceEvent::PollingRate(4000));
        assert_eq!(
            controller.read_event(0).expect("event"),
            Some(DeviceEvent::PollingRate(4000))
        );

        controller
            .transport_mut()
            .inject_event(DeviceEvent::Diagnostic(7));
        assert_eq!(
            controller.read_event(0).expect("event"),
            Some(DeviceEvent::Diagnostic(7))
        );

        controller
            .transport_mut()
            .inject_event(DeviceEvent::Unknown {
                code: 0xEE,
                value: 0x01,
            });
        assert_eq!(
            controller.read_event(0).expect("event"),
            Some(DeviceEvent::Unknown {
                code: 0xEE,
                value: 0x01
            })
        );
    }

    #[test]
    fn non_event_input_reports_are_skipped() {
        let mut simulator = SimulatedTransport::new();
        simulator.push_input_report(vec![0x02, 0x00, 0x04, 0, 0, 0, 0, 0]);
        simulator.inject_event(DeviceEvent::CpiStage(1));
        let mut controller = DeviceController::with_timing(simulator, Timing::instant());

        assert_eq!(
            controller.read_event(100).expect("event"),
            Some(DeviceEvent::CpiStage(1))
        );
        assert_eq!(controller.transport().stats().read_input_calls, 2);
    }

    #[test]
    fn configured_payload_can_be_seeded_and_reset() {
        let mut simulator = SimulatedTransport::new();
        let mut config = MouseConfig::default();
        config.polling_hz = 500;
        simulator.set_config(&config).expect("seed config");
        assert_eq!(simulator.config().expect("config").polling_hz, 500);

        let mut controller = DeviceController::with_timing(simulator, Timing::instant());
        controller.factory_reset().expect("factory reset");
        assert_eq!(
            controller.transport().config().expect("factory config"),
            MouseConfig::default()
        );
    }

    #[test]
    fn invalid_requests_are_rejected() {
        let mut simulator = SimulatedTransport::new();
        assert!(matches!(
            simulator.set_feature(&[]),
            Err(TransportError::InvalidReport(_))
        ));
        assert!(matches!(
            simulator.set_feature(&[REPORT_ID_SHORT, CMD_GET_FW_VERSION]),
            Err(TransportError::InvalidReport(_))
        ));
        assert!(matches!(
            simulator.get_feature(0x77, 8),
            Err(TransportError::InvalidReport(_))
        ));
        assert!(matches!(
            simulator.get_feature(REPORT_ID_SHORT, 32),
            Err(TransportError::InvalidReport(_))
        ));
    }

    #[test]
    fn latency_is_applied() {
        let mut simulator = SimulatedTransport::with_latency(Duration::from_millis(1));
        assert_eq!(simulator.latency(), Duration::from_millis(1));
        simulator.inject_event(DeviceEvent::Diagnostic(1));
        let mut controller = DeviceController::with_timing(simulator, Timing::instant());
        let started = std::time::Instant::now();
        controller.read_config().expect("read with latency");
        assert!(
            started.elapsed() >= Duration::from_millis(1),
            "simulated latency must be observable"
        );
    }

    #[test]
    fn boxed_dynamic_simulator_works() {
        let boxed: Box<dyn FeatureTransport> = Box::new(SimulatedTransport::new());
        let mut controller = DeviceController::with_timing(boxed, Timing::instant());
        assert_eq!(controller.get_version().expect("version").version, "V1.10");
    }

    #[test]
    fn clear_injections_resets_fault_counters() {
        let mut simulator = SimulatedTransport::new();
        simulator.inject_busy_reads(1);
        simulator.inject_set_errors(1);
        simulator.inject_get_errors(1);
        simulator.inject_write_ack_failures(1);
        simulator.clear_injections();
        let mut controller = DeviceController::with_timing(simulator, pollable_timing());
        controller.read_config().expect("no injected faults remain");
        assert_eq!(controller.transport().stats().busy_responses, 0);
        assert_eq!(controller.transport().stats().injected_errors, 0);
    }

    #[test]
    fn payload_mut_can_corrupt_reserved_bytes_safely() {
        let mut simulator = SimulatedTransport::new();
        simulator.payload_mut()[0x73] = 0xAA;
        assert_eq!(simulator.payload()[0x73], 0xAA);
        // Reserved bytes do not affect decoding.
        assert_eq!(simulator.config().expect("decodes"), MouseConfig::default());
    }
}
