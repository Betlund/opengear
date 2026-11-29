//! HID Feature Report transport abstraction and the protocol controller.
//!
//! The module is split into three layers:
//!
//! * [`FeatureTransport`] — the byte-level HID Feature Report / Input Report
//!   channel. Implemented for real hardware by
//!   [`HidrawTransport`](super::hidraw::HidrawTransport), and by
//!   [`SimulatedTransport`](super::sim::SimulatedTransport) for hardware-free
//!   testing.
//! * [`Timing`] — every firmware delay (and the transfer retry count) observed
//!   in the official tools, injectable so tests can run instantly.
//! * [`DeviceController`] — the OP1 8k v2 command layer. It reproduces the
//!   official Configuration Tool v1.07 behaviour: `SET_FEATURE` retries on
//!   transient errors, `GET_FEATURE` busy polling on status `0x03`, the
//!   write-configuration acknowledgement retry ladder and the async event
//!   interface.
//!
//! The controller never opens device nodes itself; it only talks to a
//! [`FeatureTransport`], which keeps it fully unit-testable without hardware.

use std::io;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::protocol::{
    build_factory_reset_request, build_get_version_request, build_read_config_request,
    build_write_config_report, parse_event_report, parse_get_version_response,
    parse_read_config_response, parse_short_status, ConfigReadback, DeviceEvent, FwVersionInfo,
    MouseConfig, ProtocolError, BUSY_POLL_INITIAL_MS, BUSY_POLL_TIMEOUT_MS, CONFIG_PAYLOAD_SIZE,
    CONFIG_READ_REPORT_SIZE, MAX_TRANSFER_RETRIES, REPORT_ID_EVENT, REPORT_ID_SHORT,
    REPORT_SIZE_LONG, REPORT_SIZE_SHORT, STATUS_BUSY, STATUS_OK, TRANSFER_RETRY_DELAY_MS,
    WAIT_FACTORY_RESET_MS, WAIT_READ_CONFIG_MS, WAIT_VERSION_MS, WAIT_WRITE_CONFIG_MS,
    WAIT_WRITE_RETRY_STEP_MS,
};

/// Number of staged configuration read attempts (empirically five is enough).
const CONFIG_READ_ATTEMPTS: u32 = 5;
/// Delay between staged configuration read attempts.
const CONFIG_READ_RETRY_DELAY_MS: u64 = 50;

/// Minimum back-off used by the `GET_FEATURE` busy-poll loop.
///
/// The official `0x403920` wrapper re-polls with `max(10 ms, min(100 ms, elapsed))`;
/// both bounds are mirrored here.
pub const BUSY_POLL_MIN_INTERVAL_MS: u64 = 10;
/// Maximum back-off used by the `GET_FEATURE` busy-poll loop.
pub const BUSY_POLL_MAX_INTERVAL_MS: u64 = 100;

/// Actionable hint attached to [`TransportError::PermissionDenied`].
///
/// The device node is normally `0660 root:input`; a udev rule is required for
/// an unprivileged GUI to issue the configuration Feature Reports.
pub const HIDRAW_ACCESS_HINT: &str = concat!(
    "your user needs read/write access to the hidraw device; install a udev rule ",
    "(e.g. /etc/udev/rules.d/60-opengear.rules) containing:\n",
    "  SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"3367\", ATTRS{idProduct}==\"1978\", ",
    "MODE=\"0660\", TAG+=\"uaccess\"\n",
    "then run `sudo udevadm control --reload-rules && sudo udevadm trigger` and replug the mouse"
);

/// Errors produced by a [`FeatureTransport`] implementation.
#[derive(Debug, Error)]
pub enum TransportError {
    /// The operating system refused access to the device node (or to a
    /// transfer on it). Carries an actionable hint text.
    #[error("permission denied accessing {path}: {source}\n{hint}")]
    PermissionDenied {
        /// Device node (or sysfs location) that could not be accessed.
        path: PathBuf,
        /// Underlying OS error (`EACCES` / `EPERM`).
        #[source]
        source: io::Error,
        /// Fix-it hint mentioning the required udev rule.
        hint: &'static str,
    },
    /// The device node does not exist (mouse unplugged or wrong path).
    #[error("HID device node {0} does not exist; is the mouse plugged in?")]
    NotFound(PathBuf),
    /// The device disappeared in the middle of an operation (unplugged).
    #[error("HID device {path} is no longer available: {source}")]
    Disconnected {
        /// Device node that disappeared.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: io::Error,
    },
    /// Any other operating-system level I/O error.
    #[error("HID I/O error: {0}")]
    Io(#[from] io::Error),
    /// The kernel rejected the operation (for example `ENOTTY` when the fd is
    /// not a hidraw node, or an unsupported Feature Report size).
    #[error("unsupported HID operation: {0}")]
    Unsupported(String),
    /// A Feature Report with an invalid size or report ID was requested.
    #[error("invalid HID feature report: {0}")]
    InvalidReport(String),
    /// No matching device interface could be found.
    #[error("no supported HID interface detected ({0})")]
    NotDetected(&'static str),
    /// A response could not be decoded by the protocol layer.
    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),
}

impl TransportError {
    /// Whether retrying the exact same transfer may succeed.
    ///
    /// Mirrors the official `HidD_SetFeature` / `HidD_GetFeature` wrappers,
    /// which retry a fixed set of transient conditions. Permission errors and
    /// protocol/validation errors are never retried.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Io(error) => is_transient_os_error(error),
            Self::InvalidReport(_)
            | Self::Unsupported(_)
            | Self::NotDetected(_)
            | Self::Protocol(_)
            | Self::NotFound(_)
            | Self::PermissionDenied { .. }
            | Self::Disconnected { .. } => false,
        }
    }

    /// Whether this error means "the user is not allowed to access the device".
    pub fn is_permission_denied(&self) -> bool {
        matches!(self, Self::PermissionDenied { .. })
    }

    /// Whether the device went away and the caller should re-run discovery.
    pub fn is_disconnected(&self) -> bool {
        matches!(self, Self::Disconnected { .. } | Self::NotFound(_))
    }
}

/// Classify a raw `errno` as one of the transient conditions retried by the
/// official tools (write fault / device not ready / busy / timeout).
fn is_transient_os_error(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(
            libc::EAGAIN | libc::EINTR | libc::EBUSY | libc::EIO | libc::ETIMEDOUT | libc::ENOBUFS
        )
    )
}

/// Errors produced by [`DeviceController`] high-level commands.
#[derive(Debug, Error)]
pub enum DeviceError {
    /// The underlying transport failed.
    #[error(transparent)]
    Transport(#[from] TransportError),
    /// A response was received but could not be decoded.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    /// The firmware kept reporting "busy" (`0x03`) until the poll deadline.
    #[error("device stayed busy for {timeout_ms} ms while {operation}")]
    BusyTimeout {
        /// Human-readable operation description.
        operation: &'static str,
        /// Poll timeout that elapsed.
        timeout_ms: u64,
    },
    /// `WRITE_CONFIG` was not acknowledged with status `0x01` after all retries.
    #[error(
        "writing the configuration was not acknowledged after {attempts} attempts \
         (last firmware status 0x{status:02x})"
    )]
    WriteConfigFailed {
        /// Number of attempts performed.
        attempts: u32,
        /// Status byte of the last acknowledgement.
        status: u8,
    },
    /// `FACTORY_RESET` was not acknowledged with status `0x01`.
    #[error("factory reset was not acknowledged (firmware status 0x{status:02x})")]
    FactoryResetFailed {
        /// Status byte of the acknowledgement.
        status: u8,
    },
    /// The configuration read-back did not produce a plausible response.
    #[error(
        "reading the configuration failed after {attempts} attempts          (last status 0x{status:02x}{detail}); the mouse returned an unexpected response"
    )]
    ConfigReadFailed {
        /// Number of read attempts performed.
        attempts: u32,
        /// Status byte of the last response (`0` if none).
        status: u8,
        /// Extra diagnostic text such as the last report ID/length.
        detail: String,
    },
}

/// Byte-level HID Feature Report / Input Report transport.
///
/// Implementors are `Send` so a controller can be moved to a worker thread.
/// The trait is object safe: `DeviceController<Box<dyn FeatureTransport>>`
/// works, which lets the application swap the real device and the simulator
/// at runtime.
pub trait FeatureTransport: Send {
    /// Send one Feature Report (`HIDIOCSFEATURE`).
    ///
    /// `report[0]` is the report ID (the kernel requires the report number as
    /// the first byte of the buffer).
    fn set_feature(&mut self, report: &[u8]) -> Result<(), TransportError>;

    /// Read one Feature Report (`HIDIOCGFEATURE`) with the given report ID and
    /// buffer length. The returned buffer contains the report ID in byte 0.
    fn get_feature(&mut self, report_id: u8, len: usize) -> Result<Vec<u8>, TransportError>;

    /// Wait up to `timeout_ms` for one input report.
    ///
    /// Returns `Ok(None)` when the timeout expires, `Ok(Some(report))` when a
    /// report arrived. The report includes the report ID in byte 0.
    fn read_input_report(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, TransportError>;
}

impl<T: FeatureTransport + ?Sized> FeatureTransport for Box<T> {
    fn set_feature(&mut self, report: &[u8]) -> Result<(), TransportError> {
        (**self).set_feature(report)
    }

    fn get_feature(&mut self, report_id: u8, len: usize) -> Result<Vec<u8>, TransportError> {
        (**self).get_feature(report_id, len)
    }

    fn read_input_report(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, TransportError> {
        (**self).read_input_report(timeout_ms)
    }
}

/// Every delay and retry count used by the official tools, injectable for
/// tests.
///
/// [`Timing::default`] reproduces the official Configuration Tool v1.07
/// timings (see [`crate::protocol::constants`]); [`Timing::instant`] keeps the
/// retry *semantics* but removes every wall-clock delay so hardware-free tests
/// run in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// Settle delay after `GET_FW_VERSION` (`WAIT_VERSION_MS`).
    pub version_wait: Duration,
    /// Settle delay after `READ_CONFIG` (`WAIT_READ_CONFIG_MS`).
    pub read_config_wait: Duration,
    /// Initial settle delay after `WRITE_CONFIG` (`WAIT_WRITE_CONFIG_MS`).
    pub write_config_wait: Duration,
    /// Added to the write settle delay on each retry (`WAIT_WRITE_RETRY_STEP_MS`).
    pub write_retry_step: Duration,
    /// Settle delay after `FACTORY_RESET` (`WAIT_FACTORY_RESET_MS`).
    pub factory_reset_wait: Duration,
    /// First sleep of the busy-poll loop (`BUSY_POLL_INITIAL_MS`).
    pub busy_poll_initial: Duration,
    /// Busy-poll deadline (`BUSY_POLL_TIMEOUT_MS`).
    pub busy_poll_timeout: Duration,
    /// Minimum busy-poll back-off (`max(10 ms, min(100 ms, elapsed))`).
    pub busy_poll_min_interval: Duration,
    /// Maximum busy-poll back-off (`max(10 ms, min(100 ms, elapsed))`).
    pub busy_poll_max_interval: Duration,
    /// Delay between transient transfer retries (`TRANSFER_RETRY_DELAY_MS`).
    pub transfer_retry_delay: Duration,
    /// Number of attempts for one transfer (`MAX_TRANSFER_RETRIES`).
    pub transfer_retries: u32,
    /// Attempts for one configuration read-back (`5`, empirical: the mouse
    /// sometimes answers the first staged read with an incomplete buffer).
    pub config_read_attempts: u32,
    /// Delay between configuration read-back attempts (`50 ms`).
    pub config_read_retry_delay: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            version_wait: Duration::from_millis(WAIT_VERSION_MS),
            read_config_wait: Duration::from_millis(WAIT_READ_CONFIG_MS),
            write_config_wait: Duration::from_millis(WAIT_WRITE_CONFIG_MS),
            write_retry_step: Duration::from_millis(WAIT_WRITE_RETRY_STEP_MS),
            factory_reset_wait: Duration::from_millis(WAIT_FACTORY_RESET_MS),
            busy_poll_initial: Duration::from_millis(BUSY_POLL_INITIAL_MS),
            busy_poll_timeout: Duration::from_millis(BUSY_POLL_TIMEOUT_MS),
            busy_poll_min_interval: Duration::from_millis(BUSY_POLL_MIN_INTERVAL_MS),
            busy_poll_max_interval: Duration::from_millis(BUSY_POLL_MAX_INTERVAL_MS),
            transfer_retry_delay: Duration::from_millis(TRANSFER_RETRY_DELAY_MS),
            transfer_retries: MAX_TRANSFER_RETRIES as u32,
            config_read_attempts: CONFIG_READ_ATTEMPTS,
            config_read_retry_delay: Duration::from_millis(CONFIG_READ_RETRY_DELAY_MS),
        }
    }
}

impl Timing {
    /// Zero-delay timing that keeps the official retry counts.
    ///
    /// Intended for tests and for driving a [`SimulatedTransport`](super::sim::SimulatedTransport):
    /// every `sleep` becomes a no-op, so a controller round-trip finishes
    /// immediately. Busy polling still happens, but with a zero deadline it
    /// gives up after the first poll unless the caller raises
    /// [`Timing::busy_poll_timeout`].
    pub const fn instant() -> Self {
        Self {
            version_wait: Duration::ZERO,
            read_config_wait: Duration::ZERO,
            write_config_wait: Duration::ZERO,
            write_retry_step: Duration::ZERO,
            factory_reset_wait: Duration::ZERO,
            busy_poll_initial: Duration::ZERO,
            busy_poll_timeout: Duration::ZERO,
            busy_poll_min_interval: Duration::ZERO,
            busy_poll_max_interval: Duration::ZERO,
            transfer_retry_delay: Duration::ZERO,
            transfer_retries: MAX_TRANSFER_RETRIES as u32,
            config_read_attempts: CONFIG_READ_ATTEMPTS,
            config_read_retry_delay: Duration::ZERO,
        }
    }
}

/// High-level OP1 8k v2 command layer.
///
/// Generic over the byte transport so it can drive the real hidraw device, the
/// in-memory simulator, or a test double. All commands reproduce the official
/// firmware timings; inject [`Timing`] with [`DeviceController::with_timing`]
/// for tests.
#[derive(Debug)]
pub struct DeviceController<T: FeatureTransport> {
    transport: T,
    timing: Timing,
}

impl<T: FeatureTransport> DeviceController<T> {
    /// Create a controller with the official timings.
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            timing: Timing::default(),
        }
    }

    /// Create a controller with custom timings (used by tests and simulators).
    pub fn with_timing(transport: T, timing: Timing) -> Self {
        Self { transport, timing }
    }

    /// Alias of [`DeviceController::with_timing`] used by the application
    /// worker when it wires the simulator or shortens the timings.
    pub fn new_with_timing(transport: T, timing: Timing) -> Self {
        Self::with_timing(transport, timing)
    }

    /// Borrow the underlying transport (for example to inject simulator
    /// events while the controller owns it).
    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Mutably borrow the underlying transport.
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Consume the controller and return the transport.
    pub fn into_transport(self) -> T {
        self.transport
    }

    /// Current timing configuration.
    pub fn timing(&self) -> Timing {
        self.timing
    }

    /// Replace the timing configuration (for example to switch to
    /// [`Timing::instant`] in tests).
    pub fn set_timing(&mut self, timing: Timing) {
        self.timing = timing;
    }

    /// Read the firmware version (`0xA1`, command `0x02`).
    pub fn get_version(&mut self) -> Result<FwVersionInfo, DeviceError> {
        self.set_feature_with_retry(&build_get_version_request())?;
        self.sleep(self.timing.version_wait);
        let response = self.get_feature_with_busy_poll(
            REPORT_ID_SHORT,
            REPORT_SIZE_SHORT,
            "reading the firmware version",
        )?;
        Ok(parse_get_version_response(&response)?)
    }

    /// Read the complete configuration.
    ///
    /// Sequence on real hardware (established empirically on Linux): send the
    /// `READ_CONFIG` command (`0xA1`, cmd `0x12`), wait 80 ms, then request a
    /// long `GET_FEATURE` with report ID **`0xA1`** and a buffer of
    /// [`CONFIG_READ_REPORT_SIZE`] bytes. The firmware frames the 16-byte
    /// header + 1024-byte payload as a long `0xA1` report; the official Windows
    /// tool requests `0xA0` but the Windows HID wrapper normalises the report
    /// ID, so the difference only becomes visible through raw hidraw on Linux.
    ///
    /// The first staged read can occasionally return an incomplete buffer, so
    /// the command is retried up to [`Timing::config_read_attempts`] times and
    /// every response is validated before it is accepted.
    pub fn read_config(&mut self) -> Result<ConfigReadback, DeviceError> {
        let attempts = self.timing.config_read_attempts.max(1);
        let mut last_status = 0u8;
        let mut last_detail = String::new();
        let mut last_error: Option<DeviceError> = None;

        for attempt in 0..attempts {
            self.set_feature_with_retry(&build_read_config_request())?;
            self.sleep(self.timing.read_config_wait);

            // Prefer the empirically confirmed 1038-byte A1 request; a few
            // kernel/firmware combinations only answer the full 1041-byte
            // request, so fall back to that inside the same attempt.
            let mut budget_response: Option<Vec<u8>> = None;
            for length in [CONFIG_READ_REPORT_SIZE, REPORT_SIZE_LONG] {
                match self.get_feature_with_retry(REPORT_ID_SHORT, length) {
                    Ok(response) => {
                        let report_id = response.first().copied().unwrap_or(0);
                        let status = response.get(1).copied().unwrap_or(0);
                        last_status = status;
                        last_detail = format!(
                            ", last report id 0x{report_id:02X}, length {}",
                            response.len()
                        );

                        if status == STATUS_BUSY {
                            self.sleep(self.timing.busy_poll_initial);
                            break;
                        }
                        match parse_read_config_response(&response) {
                            Ok(readback) if plausible_config(&readback.config) => {
                                return Ok(readback);
                            }
                            Ok(_) => {
                                log::debug!(
                                    "configuration read attempt {} returned implausible values (id 0x{report_id:02X}, length {length})",
                                    attempt + 1
                                );
                            }
                            Err(error) => {
                                log::debug!(
                                    "configuration read attempt {} failed to decode (length {length}): {error}",
                                    attempt + 1
                                );
                                last_error = Some(error.into());
                            }
                        }
                        budget_response = Some(response);
                    }
                    Err(error) => {
                        log::debug!(
                            "configuration read attempt {} (length {length}) failed: {error}",
                            attempt + 1
                        );
                        last_error = Some(error);
                    }
                }
            }
            let _ = budget_response;

            if attempt + 1 < attempts {
                self.sleep(self.timing.config_read_retry_delay);
            }
        }

        if let Some(error) = last_error {
            log::debug!("last configuration read error: {error}");
        }
        Err(DeviceError::ConfigReadFailed {
            attempts,
            status: last_status,
            detail: last_detail,
        })
    }

    /// Write a complete 1024-byte configuration payload (report `0xA0`, command
    /// `0x11`) and wait for the `0xA1` acknowledgement.
    ///
    /// The payload must be a full read-modify-write image: callers should take
    /// [`ConfigReadback::payload`] from [`DeviceController::read_config`], patch
    /// it with [`crate::protocol::patch_payload`] and pass it here so that
    /// unknown/reserved bytes survive. On a non-OK acknowledgement the write is
    /// retried up to [`Timing::transfer_retries`] times, adding
    /// [`Timing::write_retry_step`] to the settle delay after each failure.
    pub fn write_config(&mut self, payload: &[u8; CONFIG_PAYLOAD_SIZE]) -> Result<(), DeviceError> {
        let report = build_write_config_report(payload);
        let attempts = self.timing.transfer_retries.max(1);
        let mut wait = self.timing.write_config_wait;
        let mut last_status = 0u8;

        for _attempt in 0..attempts {
            self.set_feature_with_retry(&report)?;
            self.sleep(wait);
            let ack = self.get_feature_with_busy_poll(
                REPORT_ID_SHORT,
                REPORT_SIZE_SHORT,
                "writing the configuration",
            )?;
            let status = parse_short_status(&ack)?;
            if status == STATUS_OK {
                return Ok(());
            }
            last_status = status;
            wait = wait.saturating_add(self.timing.write_retry_step);
        }

        Err(DeviceError::WriteConfigFailed {
            attempts,
            status: last_status,
        })
    }

    /// Restore factory defaults (`0xA1`, command `0x13`) and wait 1100 ms for
    /// the firmware to settle before reading the acknowledgement.
    pub fn factory_reset(&mut self) -> Result<(), DeviceError> {
        self.set_feature_with_retry(&build_factory_reset_request())?;
        self.sleep(self.timing.factory_reset_wait);
        let ack = self.get_feature_with_busy_poll(
            REPORT_ID_SHORT,
            REPORT_SIZE_SHORT,
            "restoring factory defaults",
        )?;
        let status = parse_short_status(&ack)?;
        if status != STATUS_OK {
            return Err(DeviceError::FactoryResetFailed { status });
        }
        Ok(())
    }

    /// Wait up to `timeout_ms` for one asynchronous hardware event.
    ///
    /// Input reports that are not the vendor event report (`0x03`, for example
    /// keyboard reports) are skipped until an event arrives or the timeout
    /// expires. Returns `Ok(None)` on timeout. This call blocks, so it belongs
    /// on a dedicated worker thread.
    pub fn read_event(&mut self, timeout_ms: u32) -> Result<Option<DeviceEvent>, DeviceError> {
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
        let mut ignored_reports = 0u32;

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let remaining_ms = u32::try_from(remaining.as_millis()).unwrap_or(u32::MAX);
            match self.transport.read_input_report(remaining_ms)? {
                None => return Ok(None),
                Some(report) => {
                    if report.first() == Some(&REPORT_ID_EVENT) {
                        return Ok(Some(parse_event_report(&report)?));
                    }
                    // Interface 1 also carries keyboard/consumer reports; they
                    // are not configuration events, keep waiting for a 0x03.
                    ignored_reports += 1;
                    if ignored_reports >= 64 {
                        log::debug!("read_event: too many non-event input reports, giving up");
                        return Ok(None);
                    }
                }
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    /// Send one Feature Report, retrying transient OS errors like the official
    /// `HidD_SetFeature` wrapper (3 attempts, 50 ms apart).
    fn set_feature_with_retry(&mut self, report: &[u8]) -> Result<(), DeviceError> {
        let attempts = self.timing.transfer_retries.max(1);
        let mut last_error: Option<TransportError> = None;
        for attempt in 0..attempts {
            match self.transport.set_feature(report) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    if !error.is_transient() {
                        return Err(error.into());
                    }
                    last_error = Some(error);
                    if attempt + 1 < attempts {
                        self.sleep(self.timing.transfer_retry_delay);
                    }
                }
            }
        }
        Err(match last_error {
            Some(error) => error.into(),
            None => DeviceError::Transport(TransportError::Io(io::Error::other(
                "feature transfer was never attempted",
            ))),
        })
    }

    /// Read one Feature Report, retrying transient OS errors like the official
    /// `HidD_GetFeature` wrapper.
    fn get_feature_with_retry(
        &mut self,
        report_id: u8,
        len: usize,
    ) -> Result<Vec<u8>, DeviceError> {
        let attempts = self.timing.transfer_retries.max(1);
        let mut last_error: Option<TransportError> = None;
        for attempt in 0..attempts {
            match self.transport.get_feature(report_id, len) {
                Ok(response) => return Ok(response),
                Err(error) => {
                    if !error.is_transient() {
                        return Err(error.into());
                    }
                    last_error = Some(error);
                    if attempt + 1 < attempts {
                        self.sleep(self.timing.transfer_retry_delay);
                    }
                }
            }
        }
        Err(match last_error {
            Some(error) => error.into(),
            None => DeviceError::Transport(TransportError::Io(io::Error::other(
                "feature transfer was never attempted",
            ))),
        })
    }

    /// Read one Feature Report and, if the device reports status `0x03`
    /// (busy), poll again until it reports `0x01` or the deadline expires.
    ///
    /// Reproduces `HIDD_GetFeature` (`0x403920`): one initial 100 ms wait, then
    /// a back-off loop of `max(10 ms, min(100 ms, elapsed))` bounded by 1000 ms.
    fn get_feature_with_busy_poll(
        &mut self,
        report_id: u8,
        len: usize,
        operation: &'static str,
    ) -> Result<Vec<u8>, DeviceError> {
        let mut response = self.get_feature_with_retry(report_id, len)?;
        if response.len() < 2 || response[1] != STATUS_BUSY {
            return Ok(response);
        }

        self.sleep(self.timing.busy_poll_initial);
        let start = Instant::now();
        loop {
            response = self.transport.get_feature(report_id, len)?;
            if response.len() >= 2 && response[1] == STATUS_OK {
                return Ok(response);
            }
            let elapsed = start.elapsed();
            if elapsed >= self.timing.busy_poll_timeout {
                return Err(DeviceError::BusyTimeout {
                    operation,
                    timeout_ms: u64::try_from(self.timing.busy_poll_timeout.as_millis())
                        .unwrap_or(u64::MAX),
                });
            }
            let backoff = elapsed
                .min(self.timing.busy_poll_max_interval)
                .max(self.timing.busy_poll_min_interval);
            self.sleep(backoff);
        }
    }

    fn sleep(&self, duration: Duration) {
        if !duration.is_zero() {
            thread::sleep(duration);
        }
    }
}

/// Sanity checks for a decoded configuration.
///
/// The firmware occasionally answers a staged read with a partially updated
/// buffer; retrying instead of accepting it avoids writing corrupted values
/// back to the mouse. Only fields that must always be in range are checked here
/// (the full validation happens before writing).
fn plausible_config(config: &MouseConfig) -> bool {
    (1..=crate::protocol::CPI_STAGE_COUNT as u8).contains(&config.cpi_stage_count)
        && config.active_cpi_stage < crate::protocol::CPI_STAGE_COUNT as u8
        && config
            .cpi_stages
            .iter()
            .any(|stage| stage.cpi_x >= crate::protocol::CPI_MIN)
        && if config.glass_mode {
            matches!(config.lod, 1 | 2)
        } else {
            config.lod <= 10
        }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{
        default_payload, CMD_FACTORY_RESET, CMD_GET_FW_VERSION, CMD_READ_CONFIG, CMD_WRITE_CONFIG,
        LONG_HEADER_SIZE, REPORT_ID_LONG, WAIT_WRITE_RETRY_STEP_MS,
    };
    use std::collections::VecDeque;

    // ------------------------------------------------------------------
    // Scripted feature transport test double
    // ------------------------------------------------------------------

    #[derive(Default)]
    struct ScriptedTransport {
        set_results: VecDeque<Result<(), TransportError>>,
        get_results: VecDeque<Result<Vec<u8>, TransportError>>,
        input_results: VecDeque<Option<Vec<u8>>>,
        set_calls: Vec<Vec<u8>>,
        get_calls: Vec<(u8, usize)>,
        input_calls: Vec<u32>,
    }

    impl ScriptedTransport {
        fn new() -> Self {
            Self::default()
        }

        fn set_ok(mut self, count: usize) -> Self {
            for _ in 0..count {
                self.set_results.push_back(Ok(()));
            }
            self
        }

        fn set_results(
            mut self,
            results: impl IntoIterator<Item = Result<(), TransportError>>,
        ) -> Self {
            self.set_results.extend(results);
            self
        }

        fn get_results(
            mut self,
            results: impl IntoIterator<Item = Result<Vec<u8>, TransportError>>,
        ) -> Self {
            self.get_results.extend(results);
            self
        }

        fn input_results(mut self, results: impl IntoIterator<Item = Option<Vec<u8>>>) -> Self {
            self.input_results.extend(results);
            self
        }
    }

    impl FeatureTransport for ScriptedTransport {
        fn set_feature(&mut self, report: &[u8]) -> Result<(), TransportError> {
            self.set_calls.push(report.to_vec());
            self.set_results.pop_front().unwrap_or_else(|| {
                Err(TransportError::Io(io::Error::other(
                    "unexpected set_feature call",
                )))
            })
        }

        fn get_feature(&mut self, report_id: u8, len: usize) -> Result<Vec<u8>, TransportError> {
            self.get_calls.push((report_id, len));
            self.get_results.pop_front().unwrap_or_else(|| {
                Err(TransportError::Io(io::Error::other(
                    "unexpected get_feature call",
                )))
            })
        }

        fn read_input_report(
            &mut self,
            timeout_ms: u32,
        ) -> Result<Option<Vec<u8>>, TransportError> {
            self.input_calls.push(timeout_ms);
            Ok(self.input_results.pop_front().flatten())
        }
    }

    fn transient_error() -> TransportError {
        TransportError::Io(io::Error::from_raw_os_error(libc::EAGAIN))
    }

    fn permission_error() -> TransportError {
        TransportError::PermissionDenied {
            path: PathBuf::from("/dev/hidraw5"),
            source: io::Error::from_raw_os_error(libc::EACCES),
            hint: HIDRAW_ACCESS_HINT,
        }
    }

    fn short_ok() -> Vec<u8> {
        let mut report = vec![0u8; REPORT_SIZE_SHORT];
        report[0] = REPORT_ID_SHORT;
        report[1] = STATUS_OK;
        report
    }

    fn short_status(status: u8) -> Vec<u8> {
        let mut report = short_ok();
        report[1] = status;
        report
    }

    fn version_response(bcd: u16) -> Vec<u8> {
        let mut report = short_ok();
        report[17..19].copy_from_slice(&bcd.to_le_bytes());
        report
    }

    fn long_config_response(payload: &[u8; CONFIG_PAYLOAD_SIZE]) -> Vec<u8> {
        let mut report = build_write_config_report(payload).to_vec();
        report[1] = STATUS_OK;
        report
    }

    /// Response exactly as real Linux firmware frames it: report ID `0xA1`,
    /// `CONFIG_READ_REPORT_SIZE` bytes, payload after the 16-byte header.
    fn long_config_response_a1(payload: &[u8; CONFIG_PAYLOAD_SIZE]) -> Vec<u8> {
        let mut report = vec![0u8; CONFIG_READ_REPORT_SIZE];
        report[0] = REPORT_ID_SHORT;
        report[1] = STATUS_OK;
        let copy = (CONFIG_READ_REPORT_SIZE - LONG_HEADER_SIZE).min(CONFIG_PAYLOAD_SIZE);
        report[LONG_HEADER_SIZE..LONG_HEADER_SIZE + copy].copy_from_slice(&payload[..copy]);
        report
    }

    fn fast_timing() -> Timing {
        Timing {
            busy_poll_timeout: Duration::from_millis(250),
            busy_poll_min_interval: Duration::from_millis(1),
            busy_poll_max_interval: Duration::from_millis(2),
            ..Timing::instant()
        }
    }

    // ------------------------------------------------------------------
    // Timing configuration
    // ------------------------------------------------------------------

    #[test]
    fn default_timing_matches_official_constants() {
        let timing = Timing::default();
        assert_eq!(timing.version_wait, Duration::from_millis(WAIT_VERSION_MS));
        assert_eq!(
            timing.read_config_wait,
            Duration::from_millis(WAIT_READ_CONFIG_MS)
        );
        assert_eq!(
            timing.write_config_wait,
            Duration::from_millis(WAIT_WRITE_CONFIG_MS)
        );
        assert_eq!(
            timing.write_retry_step,
            Duration::from_millis(WAIT_WRITE_RETRY_STEP_MS)
        );
        assert_eq!(
            timing.factory_reset_wait,
            Duration::from_millis(WAIT_FACTORY_RESET_MS)
        );
        assert_eq!(
            timing.busy_poll_initial,
            Duration::from_millis(BUSY_POLL_INITIAL_MS)
        );
        assert_eq!(
            timing.busy_poll_timeout,
            Duration::from_millis(BUSY_POLL_TIMEOUT_MS)
        );
        assert_eq!(
            timing.transfer_retry_delay,
            Duration::from_millis(TRANSFER_RETRY_DELAY_MS)
        );
        assert_eq!(timing.transfer_retries, MAX_TRANSFER_RETRIES as u32);

        let instant = Timing::instant();
        assert!(instant.version_wait.is_zero());
        assert!(instant.read_config_wait.is_zero());
        assert!(instant.write_config_wait.is_zero());
        assert!(instant.write_retry_step.is_zero());
        assert!(instant.factory_reset_wait.is_zero());
        assert!(instant.busy_poll_initial.is_zero());
        assert!(instant.busy_poll_timeout.is_zero());
        assert!(instant.busy_poll_min_interval.is_zero());
        assert!(instant.busy_poll_max_interval.is_zero());
        assert!(instant.transfer_retry_delay.is_zero());
        // "Instant" removes delays, not the official retry semantics.
        assert_eq!(instant.transfer_retries, MAX_TRANSFER_RETRIES as u32);
    }

    #[test]
    fn transient_classification() {
        assert!(transient_error().is_transient());
        assert!(TransportError::Io(io::Error::from_raw_os_error(libc::EIO)).is_transient());
        assert!(!permission_error().is_transient());
        assert!(permission_error().is_permission_denied());
        assert!(!permission_error().is_disconnected());
        assert!(TransportError::NotFound(PathBuf::from("/dev/hidraw5")).is_disconnected());
        assert!(!TransportError::InvalidReport("bad".into()).is_transient());
    }

    #[test]
    fn permission_hint_mentions_udev_rule() {
        let hint = HIDRAW_ACCESS_HINT;
        assert!(hint.contains("udev"));
        assert!(hint.contains("60-opengear.rules"));
        assert!(hint.contains("3367"));
        assert!(hint.contains("1978"));
        let display = permission_error().to_string();
        assert!(display.contains("permission denied"));
        assert!(display.contains("udev"));
        assert!(display.contains("60-opengear.rules"));
    }

    // ------------------------------------------------------------------
    // get_version
    // ------------------------------------------------------------------

    #[test]
    fn get_version_sends_short_command_and_parses_response() {
        let transport = ScriptedTransport::new()
            .set_ok(1)
            .get_results([Ok(version_response(0x0110))]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let version = controller.get_version().expect("version read must succeed");
        assert_eq!(version.raw_bcd, 0x0110);
        assert_eq!(version.version, "V1.10");

        let transport = controller.transport();
        assert_eq!(transport.set_calls.len(), 1);
        assert_eq!(transport.set_calls[0].len(), REPORT_SIZE_SHORT);
        assert_eq!(transport.set_calls[0][0], REPORT_ID_SHORT);
        assert_eq!(transport.set_calls[0][1], CMD_GET_FW_VERSION);
        assert_eq!(
            transport.get_calls,
            vec![(REPORT_ID_SHORT, REPORT_SIZE_SHORT)]
        );
    }

    #[test]
    fn get_version_retries_transient_set_errors() {
        let transport = ScriptedTransport::new()
            .set_results([Err(transient_error()), Err(transient_error()), Ok(())])
            .get_results([Ok(version_response(0x0111))]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let version = controller.get_version().expect("retry must recover");
        assert_eq!(version.version, "V1.11");
        assert_eq!(controller.transport().set_calls.len(), 3);
    }

    #[test]
    fn get_version_gives_up_after_three_transient_attempts() {
        let transport = ScriptedTransport::new()
            .set_results([
                Err(transient_error()),
                Err(transient_error()),
                Err(transient_error()),
            ])
            .get_results([Ok(version_response(0x0110))]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let error = controller
            .get_version()
            .expect_err("retries must be exhausted");
        assert!(matches!(
            error,
            DeviceError::Transport(TransportError::Io(_))
        ));
        assert_eq!(controller.transport().set_calls.len(), 3);
        assert!(controller.transport().get_calls.is_empty());
    }

    #[test]
    fn permission_denied_is_not_retried() {
        let transport = ScriptedTransport::new().set_results([Err(permission_error())]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let error = controller
            .get_version()
            .expect_err("permission errors must surface immediately");
        match error {
            DeviceError::Transport(TransportError::PermissionDenied { hint, .. }) => {
                assert!(hint.contains("udev"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(controller.transport().set_calls.len(), 1);
    }

    // ------------------------------------------------------------------
    // read_config
    // ------------------------------------------------------------------

    #[test]
    fn read_config_requests_long_a1_report_and_decodes_payload() {
        let payload = default_payload();
        let transport = ScriptedTransport::new()
            .set_ok(1)
            .get_results([Ok(long_config_response_a1(&payload))]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let readback = controller.read_config().expect("config read must succeed");
        assert_eq!(readback.payload, payload);
        assert_eq!(readback.config, crate::protocol::MouseConfig::default());

        let transport = controller.transport();
        assert_eq!(transport.set_calls[0][1], CMD_READ_CONFIG);
        assert_eq!(
            transport.get_calls,
            vec![(REPORT_ID_SHORT, CONFIG_READ_REPORT_SIZE)]
        );
    }

    #[test]
    fn read_config_retries_implausible_responses() {
        let payload = default_payload();
        let transport = ScriptedTransport::new().set_ok(2).get_results([
            // Both lengths of the first staged answer are partial buffers that
            // do not decode into a plausible configuration.
            Ok(vec![0u8; 40]),
            Ok(vec![0u8; 40]),
            Ok(long_config_response_a1(&payload)),
        ]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let readback = controller
            .read_config()
            .expect("second attempt must recover");
        assert_eq!(readback.config, crate::protocol::MouseConfig::default());
        assert_eq!(controller.transport().set_calls.len(), 2);
        assert_eq!(controller.transport().get_calls.len(), 3);
    }

    #[test]
    fn read_config_reports_failure_after_all_attempts() {
        let transport = ScriptedTransport::new()
            .set_ok(CONFIG_READ_ATTEMPTS as usize)
            .get_results((0..CONFIG_READ_ATTEMPTS).map(|_| Ok(vec![0u8; 10])));
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let error = controller
            .read_config()
            .expect_err("short reports are an error");
        assert!(matches!(
            error,
            DeviceError::ConfigReadFailed {
                attempts: CONFIG_READ_ATTEMPTS,
                ..
            }
        ));
        assert_eq!(
            controller.transport().set_calls.len(),
            CONFIG_READ_ATTEMPTS as usize
        );
    }

    #[test]
    fn get_feature_retries_transient_errors() {
        let payload = default_payload();
        let transport = ScriptedTransport::new().set_ok(1).get_results([
            Err(transient_error()),
            Err(transient_error()),
            Ok(long_config_response(&payload)),
        ]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        controller.read_config().expect("get retries must recover");
        assert_eq!(controller.transport().get_calls.len(), 3);
    }

    // ------------------------------------------------------------------
    // Busy polling (status 0x03)
    // ------------------------------------------------------------------

    #[test]
    fn busy_status_is_polled_until_ok() {
        let transport = ScriptedTransport::new().set_ok(1).get_results([
            Ok(short_status(STATUS_BUSY)),
            Ok(short_status(STATUS_BUSY)),
            Ok(version_response(0x0110)),
        ]);
        let mut controller = DeviceController::with_timing(transport, fast_timing());

        let version = controller.get_version().expect("busy polling must recover");
        assert_eq!(version.version, "V1.10");
        assert_eq!(controller.transport().get_calls.len(), 3);
    }

    #[test]
    fn busy_status_times_out_after_deadline() {
        let timing = Timing {
            busy_poll_timeout: Duration::from_millis(5),
            busy_poll_min_interval: Duration::from_millis(5),
            busy_poll_max_interval: Duration::from_millis(5),
            ..Timing::instant()
        };
        let transport = ScriptedTransport::new().set_ok(1).get_results([
            Ok(short_status(STATUS_BUSY)),
            Ok(short_status(STATUS_BUSY)),
            Ok(short_status(STATUS_BUSY)),
        ]);
        let mut controller = DeviceController::with_timing(transport, timing);

        let started = Instant::now();
        let error = controller
            .get_version()
            .expect_err("stuck busy device must time out");
        assert!(matches!(
            error,
            DeviceError::BusyTimeout {
                operation: "reading the firmware version",
                ..
            }
        ));
        assert!(
            started.elapsed() >= Duration::from_millis(5),
            "busy poll must respect its deadline"
        );
        assert_eq!(controller.transport().get_calls.len(), 3);
    }

    #[test]
    fn non_busy_non_ok_status_is_returned_to_the_protocol_parser() {
        let transport = ScriptedTransport::new()
            .set_ok(1)
            .get_results([Ok(short_status(0x02))]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let error = controller
            .get_version()
            .expect_err("unknown status must be a protocol error");
        assert!(matches!(
            error,
            DeviceError::Protocol(ProtocolError::DeviceStatus(0x02))
        ));
        // No busy polling must have happened.
        assert_eq!(controller.transport().get_calls.len(), 1);
    }

    // ------------------------------------------------------------------
    // write_config
    // ------------------------------------------------------------------

    #[test]
    fn write_config_sends_1041_byte_report() {
        let payload = default_payload();
        let transport = ScriptedTransport::new()
            .set_ok(1)
            .get_results([Ok(short_ok())]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        controller
            .write_config(&payload)
            .expect("write must be acknowledged");

        let transport = controller.transport();
        assert_eq!(transport.set_calls.len(), 1);
        let report = &transport.set_calls[0];
        assert_eq!(report.len(), REPORT_SIZE_LONG);
        assert_eq!(report[0], REPORT_ID_LONG);
        assert_eq!(report[1], CMD_WRITE_CONFIG);
        assert!(report[2..16].iter().all(|byte| *byte == 0));
        assert_eq!(&report[16..16 + CONFIG_PAYLOAD_SIZE], &payload[..]);
        assert_eq!(report[1040], 0);
        assert_eq!(
            transport.get_calls,
            vec![(REPORT_ID_SHORT, REPORT_SIZE_SHORT)]
        );
    }

    #[test]
    fn write_config_retries_until_acknowledged() {
        let payload = default_payload();
        let transport = ScriptedTransport::new()
            .set_ok(2)
            .get_results([Ok(short_status(0x02)), Ok(short_ok())]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        controller
            .write_config(&payload)
            .expect("second acknowledgement must succeed");
        assert_eq!(controller.transport().set_calls.len(), 2);
        assert_eq!(controller.transport().get_calls.len(), 2);
    }

    #[test]
    fn write_config_gives_up_after_retries() {
        let payload = default_payload();
        let transport = ScriptedTransport::new().set_ok(3).get_results([
            Ok(short_status(0x02)),
            Ok(short_status(0x02)),
            Ok(short_status(0x02)),
        ]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let error = controller
            .write_config(&payload)
            .expect_err("all acknowledgements failed");
        assert!(matches!(
            error,
            DeviceError::WriteConfigFailed {
                attempts: 3,
                status: 0x02
            }
        ));
        assert_eq!(controller.transport().set_calls.len(), 3);
    }

    #[test]
    fn write_config_retry_adds_step_to_settle_delay() {
        // The retry ladder must add WAIT_WRITE_RETRY_STEP_MS to the settle wait
        // after each failed acknowledgement: 1 ms then 1+1 ms before giving up.
        let timing = Timing {
            write_config_wait: Duration::from_millis(1),
            write_retry_step: Duration::from_millis(WAIT_WRITE_RETRY_STEP_MS.min(1)),
            ..Timing::instant()
        };
        let transport = ScriptedTransport::new()
            .set_ok(2)
            .get_results([Ok(short_status(0x02)), Ok(short_ok())]);
        let mut controller = DeviceController::with_timing(transport, timing);

        let started = Instant::now();
        controller.write_config(&default_payload()).expect("retry");
        assert!(
            started.elapsed() >= Duration::from_millis(2),
            "retry ladder must wait before re-sending"
        );
    }

    // ------------------------------------------------------------------
    // factory_reset
    // ------------------------------------------------------------------

    #[test]
    fn factory_reset_sends_short_command_and_requires_ok_ack() {
        let transport = ScriptedTransport::new()
            .set_ok(1)
            .get_results([Ok(short_ok())]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        controller.factory_reset().expect("acknowledged reset");
        let transport = controller.transport();
        assert_eq!(transport.set_calls[0].len(), REPORT_SIZE_SHORT);
        assert_eq!(transport.set_calls[0][1], CMD_FACTORY_RESET);
    }

    #[test]
    fn factory_reset_reports_rejected_status() {
        let transport = ScriptedTransport::new()
            .set_ok(1)
            .get_results([Ok(short_status(0x04))]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let error = controller.factory_reset().expect_err("rejected reset");
        assert!(matches!(
            error,
            DeviceError::FactoryResetFailed { status: 0x04 }
        ));
    }

    // ------------------------------------------------------------------
    // read_event
    // ------------------------------------------------------------------

    #[test]
    fn read_event_parses_vendor_event_report() {
        let transport = ScriptedTransport::new().input_results([Some(vec![
            REPORT_ID_EVENT,
            0x02,
            0x02,
            0,
            0,
            0,
            0,
            0,
        ])]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let event = controller.read_event(0).expect("event read");
        assert_eq!(event, Some(DeviceEvent::CpiStage(2)));
        assert_eq!(controller.transport().input_calls, vec![0]);
    }

    #[test]
    fn read_event_timeout_returns_none() {
        let transport = ScriptedTransport::new().input_results([None]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        assert_eq!(
            controller.read_event(0).expect("timeout is not an error"),
            None
        );
        assert_eq!(controller.transport().input_calls.len(), 1);
    }

    #[test]
    fn read_event_skips_non_event_input_reports() {
        let keyboard_report = vec![0x02, 0x00, 0x04, 0, 0, 0, 0, 0];
        let event_report = vec![REPORT_ID_EVENT, 0x06, 0x02, 0, 0, 0, 0, 0];
        let transport =
            ScriptedTransport::new().input_results([Some(keyboard_report), Some(event_report)]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let event = controller.read_event(100).expect("event read");
        assert_eq!(event, Some(DeviceEvent::PollingRate(4000)));
        assert_eq!(controller.transport().input_calls.len(), 2);
    }

    #[test]
    fn read_event_rejects_malformed_event_report() {
        let transport = ScriptedTransport::new().input_results([Some(vec![REPORT_ID_EVENT])]);
        let mut controller = DeviceController::with_timing(transport, Timing::instant());

        let error = controller.read_event(0).expect_err("short event report");
        assert!(matches!(
            error,
            DeviceError::Protocol(ProtocolError::Malformed(_))
        ));
    }

    // ------------------------------------------------------------------
    // Generic plumbing
    // ------------------------------------------------------------------

    #[test]
    fn boxed_dynamic_transport_can_drive_a_controller() {
        let boxed: Box<dyn FeatureTransport> = Box::new(
            ScriptedTransport::new()
                .set_ok(1)
                .get_results([Ok(version_response(0x0110))]),
        );
        let mut controller = DeviceController::with_timing(boxed, Timing::instant());
        assert_eq!(controller.get_version().expect("version").version, "V1.10");
    }

    #[test]
    fn controller_accessors_expose_transport_and_timing() {
        let transport = ScriptedTransport::new();
        let mut controller = DeviceController::new(transport);
        assert_eq!(controller.timing(), Timing::default());
        controller.set_timing(Timing::instant());
        assert_eq!(controller.timing(), Timing::instant());
        controller.transport_mut().set_results.push_back(Ok(()));
        let transport = controller.into_transport();
        assert_eq!(transport.set_results.len(), 1);
    }

    #[test]
    fn both_timing_constructors_agree() {
        let first = DeviceController::with_timing(ScriptedTransport::new(), fast_timing());
        let second = DeviceController::new_with_timing(ScriptedTransport::new(), fast_timing());
        assert_eq!(first.timing(), second.timing());
        assert_eq!(
            first.into_transport().set_calls,
            second.into_transport().set_calls
        );
    }
}
