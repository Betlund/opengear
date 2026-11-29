//! Background device worker.
//!
//! The GTK main thread must never block on USB I/O: all feature-report
//! transfers and hot-plug scanning happen on this worker thread, which
//! communicates through channels. A panic inside one command is caught and
//! reported instead of taking down the whole application.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender as AsyncSender};

use crate::device::{
    self, DeviceController, DeviceInfo, FeatureTransport, HidrawTransport, Timing,
};
use crate::protocol::{
    patch_payload, ConfigReadback, DeviceEvent, FwVersionInfo, MouseConfig, ProtocolError,
};

#[cfg(feature = "firmware-updater")]
use crate::firmware::bootloader::{FlashOutcome, FlashProgress};
#[cfg(feature = "firmware-updater")]
use crate::firmware::FirmwareImage;

/// Interval bounds for hot-plug scanning.
pub const MIN_SCAN_INTERVAL_MS: u64 = 300;
pub const MAX_SCAN_INTERVAL_MS: u64 = 10_000;

/// A command sent from the UI to the worker thread.
#[derive(Debug)]
pub enum DeviceCommand {
    /// Re-read firmware version and configuration from the mouse.
    Refresh,
    /// Read-modify-write the given configuration to the mouse and verify it.
    Apply(Box<MouseConfig>),
    /// Restore the factory configuration stored in the mouse.
    FactoryReset,
    /// Force a new hot-plug scan (drops the current handle).
    Reconnect,
    /// Change the hot-plug scan interval at runtime.
    SetScanInterval(u64),
    /// Run the firmware update state machine. Only sent by the UI after an
    /// explicit user confirmation; the default build never receives it.
    #[cfg(feature = "firmware-updater")]
    FlashFirmware(Box<FirmwareImage>),
    /// Stop the worker thread.
    Shutdown,
}

/// Snapshot of the device connection state.
#[derive(Debug, Clone, Default)]
pub struct DeviceState {
    pub connected: bool,
    pub simulated: bool,
    pub devnode: Option<PathBuf>,
    pub product_name: Option<String>,
    pub vid_pid: Option<(u16, u16)>,
    pub version: Option<FwVersionInfo>,
    pub permission_denied: bool,
    /// True when only the bootloader PID (0x1977) is present, e.g. after a
    /// failed firmware update. The UI shows a dedicated recovery hint.
    pub bootloader_detected: bool,
    pub last_error: Option<String>,
}

impl DeviceState {
    fn disconnected(simulated: bool) -> Self {
        Self {
            simulated,
            ..Default::default()
        }
    }
}

/// Message sent from the worker thread back to the UI.
#[derive(Debug)]
pub enum DeviceMessage {
    /// Connection state changed.
    State(Box<DeviceState>),
    /// A full configuration readback (after refresh, apply or reset).
    Config(Box<ConfigReadback>),
    /// The configuration was written and verified on the device.
    Applied(Box<MouseConfig>),
    /// Factory reset succeeded and fresh state was read back.
    FactoryResetDone,
    /// Asynchronous hardware event (CPI button / polling-rate switch).
    HardwareEvent(DeviceEvent),
    /// Long-running operation started/stopped; the UI can show a busy hint.
    Busy(bool),
    /// A device operation failed. `context` is a short i18n key.
    Error {
        context: &'static str,
        message: String,
    },
    /// Firmware update progress (blocks, phases, percentage).
    #[cfg(feature = "firmware-updater")]
    FirmwareProgress(Box<FlashProgress>),
    /// Firmware update finished successfully.
    #[cfg(feature = "firmware-updater")]
    FirmwareDone(Box<FlashOutcome>),
    /// Firmware update failed. `message` is the technical error; `has_recovery`
    /// tells the UI that the mouse may be left in bootloader mode.
    #[cfg(feature = "firmware-updater")]
    FirmwareFailed { message: String, has_recovery: bool },
    /// Fatal worker error; the worker thread is about to stop.
    WorkerStopped(String),
}

/// Handle owned by the UI thread.
pub struct DeviceWorker {
    command_tx: Sender<DeviceCommand>,
    message_rx: Receiver<DeviceMessage>,
    scan_interval: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
    simulate: bool,
}

impl DeviceWorker {
    /// Spawn the worker thread. `simulate` selects the hardware-free backend.
    ///
    /// Returns an error only if the operating system refuses to create the
    /// thread (for example due to resource exhaustion); the UI can then keep
    /// running without a device backend instead of aborting.
    pub fn spawn(simulate: bool, scan_interval_ms: u64) -> std::io::Result<Self> {
        let (command_tx, command_rx) = mpsc::channel();
        let (message_tx, message_rx) = async_channel::unbounded();
        let scan_interval = Arc::new(AtomicU64::new(clamp_interval(scan_interval_ms)));

        let thread = {
            let scan_interval = Arc::clone(&scan_interval);
            thread::Builder::new()
                .name("opengear-device".into())
                .spawn(move || {
                    run_worker(simulate, command_rx, message_tx, scan_interval);
                })?
        };

        Ok(Self {
            command_tx,
            message_rx,
            scan_interval,
            thread: Some(thread),
            simulate,
        })
    }

    pub fn command_sender(&self) -> Sender<DeviceCommand> {
        self.command_tx.clone()
    }

    pub fn messages(&self) -> Receiver<DeviceMessage> {
        self.message_rx.clone()
    }

    pub fn set_scan_interval(&self, ms: u64) {
        let ms = clamp_interval(ms);
        self.scan_interval.store(ms, Ordering::Relaxed);
        let _ = self.command_tx.send(DeviceCommand::SetScanInterval(ms));
    }

    pub fn simulate(&self) -> bool {
        self.simulate
    }

    /// Ask the worker to stop and wait briefly for it to finish.
    pub fn shutdown(&mut self) {
        let _ = self.command_tx.send(DeviceCommand::Shutdown);
        if let Some(handle) = self.thread.take() {
            let (tx, rx) = mpsc::channel();
            // Join with a timeout by moving the join into a helper thread.
            thread::spawn(move || {
                let _ = handle.join();
                let _ = tx.send(());
            });
            let _ = rx.recv_timeout(Duration::from_millis(1500));
        }
    }
}

impl Drop for DeviceWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn clamp_interval(ms: u64) -> u64 {
    ms.clamp(MIN_SCAN_INTERVAL_MS, MAX_SCAN_INTERVAL_MS)
}

/// Abstraction over the concrete transport used by the worker.
trait Controller: Send {
    fn get_version(&mut self) -> Result<FwVersionInfo, String>;
    fn read_config(&mut self) -> Result<ConfigReadback, String>;
    fn write_config(&mut self, payload: &[u8; 1024]) -> Result<(), String>;
    fn factory_reset(&mut self) -> Result<(), String>;
    fn read_event(&mut self, timeout_ms: u32) -> Result<Option<DeviceEvent>, String>;
}

impl<T: FeatureTransport + Send> Controller for DeviceController<T> {
    fn get_version(&mut self) -> Result<FwVersionInfo, String> {
        DeviceController::get_version(self).map_err(|e| e.to_string())
    }

    fn read_config(&mut self) -> Result<ConfigReadback, String> {
        DeviceController::read_config(self).map_err(|e| e.to_string())
    }

    fn write_config(&mut self, payload: &[u8; 1024]) -> Result<(), String> {
        DeviceController::write_config(self, payload).map_err(|e| e.to_string())
    }

    fn factory_reset(&mut self) -> Result<(), String> {
        DeviceController::factory_reset(self).map_err(|e| e.to_string())
    }

    fn read_event(&mut self, timeout_ms: u32) -> Result<Option<DeviceEvent>, String> {
        DeviceController::read_event(self, timeout_ms).map_err(|e| e.to_string())
    }
}

struct ConnectedDevice {
    controller: Box<dyn Controller>,
    state: DeviceState,
}

fn run_worker(
    simulate: bool,
    command_rx: mpsc::Receiver<DeviceCommand>,
    message_tx: AsyncSender<DeviceMessage>,
    scan_interval: Arc<AtomicU64>,
) {
    let mut device: Option<ConnectedDevice> = None;
    let mut last_scan = Instant::now() - Duration::from_secs(3600);
    let mut current_state = DeviceState::disconnected(simulate);
    let mut bus: Option<&'static str> = None;
    let send = |message: DeviceMessage| {
        // Bounded-ish: unbounded channel but the UI drains promptly.
        let _ = message_tx.send_blocking(message);
    };

    loop {
        if device.is_none() {
            let interval = Duration::from_millis(scan_interval.load(Ordering::Relaxed));
            if last_scan.elapsed() >= interval {
                last_scan = Instant::now();
                match try_connect(simulate) {
                    Ok((mut controller, info)) => {
                        let mut state = base_state(&info, simulate);
                        match controller.get_version() {
                            Ok(version) => {
                                state.version = Some(version);
                                state.connected = true;
                            }
                            Err(err) => {
                                state.last_error = Some(err.clone());
                                state.connected = true;
                            }
                        }
                        current_state = state.clone();
                        send(DeviceMessage::State(Box::new(state)));
                        let _ = &info;
                        device = Some(ConnectedDevice {
                            controller,
                            state: current_state.clone(),
                        });
                    }
                    Err(ConnectError::NotFound) => {
                        let mut new_state = DeviceState::disconnected(simulate);
                        if !simulate {
                            new_state.bootloader_detected =
                                device::find_bootloader_interface().is_some();
                        }
                        if new_state.permission_denied != current_state.permission_denied
                            || new_state.bootloader_detected != current_state.bootloader_detected
                            || new_state.last_error != current_state.last_error
                            || current_state.connected
                        {
                            current_state = new_state.clone();
                            send(DeviceMessage::State(Box::new(new_state)));
                        }
                    }
                    Err(ConnectError::Failure {
                        message,
                        permission,
                    }) => {
                        let mut new_state = DeviceState::disconnected(simulate);
                        new_state.permission_denied = permission;
                        new_state.last_error = Some(message);
                        if new_state.last_error != current_state.last_error
                            || new_state.permission_denied != current_state.permission_denied
                        {
                            current_state = new_state.clone();
                            send(DeviceMessage::State(Box::new(new_state)));
                        }
                    }
                }
            }
        }

        // Blocking wait for commands. While connected, wake up often to poll
        // asynchronous hardware event reports.
        let timeout = if device.is_some() {
            Duration::from_millis(60)
        } else {
            Duration::from_millis(120)
        };
        let command = match command_rx.recv_timeout(timeout) {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };

        if let Some(command) = command {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                handle_command(
                    command,
                    &mut device,
                    &message_tx,
                    &mut bus,
                    &mut current_state,
                    simulate,
                )
            }));
            match outcome {
                Ok(ControlFlow::Continue) => {}
                Ok(ControlFlow::Stop) => break,
                Err(panic) => {
                    let message = panic_message(&panic);
                    log::error!("device worker panicked: {message}");
                    device = None;
                    current_state = DeviceState::disconnected(simulate);
                    send(DeviceMessage::Error {
                        context: "device.apply_failed",
                        message: format!("internal worker error: {message}"),
                    });
                    send(DeviceMessage::State(Box::new(current_state.clone())));
                }
            }
        }

        if bus.take().is_some() {
            // The command already emitted Busy(false) in all normal paths.
        }

        // Poll asynchronous events.
        if let Some(connected) = device.as_mut() {
            match connected.controller.read_event(0) {
                Ok(Some(event)) => {
                    send(DeviceMessage::HardwareEvent(event));
                }
                Ok(None) => {}
                Err(err) => {
                    log::warn!("device event read failed, dropping connection: {err}");
                    let mut state = DeviceState::disconnected(simulate);
                    state.last_error = Some(err);
                    current_state = state.clone();
                    send(DeviceMessage::State(Box::new(state)));
                    device = None;
                }
            }
        }
    }

    log::debug!("device worker stopped");
}

enum ControlFlow {
    Continue,
    Stop,
}

enum ConnectError {
    NotFound,
    Failure { message: String, permission: bool },
}

fn base_state(info: &DeviceInfo, simulate: bool) -> DeviceState {
    DeviceState {
        connected: false,
        simulated: simulate,
        devnode: Some(info.devnode.clone()),
        product_name: Some(info.product_name.clone()),
        vid_pid: Some((info.vid, info.pid)),
        version: None,
        permission_denied: false,
        bootloader_detected: false,
        last_error: None,
    }
}

fn try_connect(simulate: bool) -> Result<(Box<dyn Controller>, DeviceInfo), ConnectError> {
    if simulate {
        #[allow(unused_mut)]
        let mut transport = device::sim::SimulatedTransport::new();
        #[cfg(feature = "firmware-updater")]
        transport.set_version_bcd(crate::app::flash::simulated_version_bcd());
        let info = DeviceInfo {
            devnode: PathBuf::from("simulated://op1-8k-v2"),
            sysfs_path: PathBuf::new(),
            vid: crate::protocol::VENDOR_ID,
            pid: crate::protocol::PRODUCT_ID,
            product_name: "Endgame Gear OP1 8k v2 (simulated)".to_string(),
            report_descriptor_len: 156,
            is_vendor_config: true,
            is_bootloader: false,
        };
        let controller = DeviceController::new_with_timing(transport, Timing::instant());
        return Ok((Box::new(controller), info));
    }

    let info = match device::find_vendor_interface() {
        Some(info) => info,
        None => return Err(ConnectError::NotFound),
    };
    match HidrawTransport::open(&info.devnode) {
        Ok(transport) => {
            let controller = DeviceController::new(transport);
            Ok((Box::new(controller), info))
        }
        Err(err) => {
            let message = format!("{err}");
            let permission = is_permission_error(&message);
            Err(ConnectError::Failure {
                message,
                permission,
            })
        }
    }
}

fn is_permission_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("permission") || lower.contains("eacces") || lower.contains("access denied")
}

fn panic_message(panic: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = panic.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = panic.downcast_ref::<String>() {
        text.clone()
    } else {
        "unknown panic".to_string()
    }
}

fn handle_command(
    command: DeviceCommand,
    device: &mut Option<ConnectedDevice>,
    message_tx: &AsyncSender<DeviceMessage>,
    _bus: &mut Option<&'static str>,
    current_state: &mut DeviceState,
    simulate: bool,
) -> ControlFlow {
    #[cfg(not(feature = "firmware-updater"))]
    let _ = simulate;
    let send = |message: DeviceMessage| {
        let _ = message_tx.send_blocking(message);
    };

    match command {
        DeviceCommand::Shutdown => return ControlFlow::Stop,
        #[cfg(feature = "firmware-updater")]
        DeviceCommand::FlashFirmware(image) => {
            send(DeviceMessage::Busy(true));
            // Release the working-mode handle; the bootloader is a different
            // USB device and the provider re-opens hidraw nodes itself.
            *device = None;
            let send_progress = {
                let message_tx = message_tx.clone();
                move |progress: FlashProgress| {
                    let _ = message_tx
                        .send_blocking(DeviceMessage::FirmwareProgress(Box::new(progress)));
                }
            };
            let mut on_progress = send_progress;
            match crate::app::flash::run_flash(simulate, &image, &mut on_progress) {
                Ok(outcome) => {
                    send(DeviceMessage::FirmwareDone(Box::new(outcome)));
                }
                Err(error) => {
                    let has_recovery = error.recovery_hint().is_some();
                    let message = error.to_string();
                    log::error!(
                        "firmware update failed (recovery needed: {has_recovery}): {message}"
                    );
                    send(DeviceMessage::FirmwareFailed {
                        message,
                        has_recovery,
                    });
                }
            }
            *current_state = DeviceState::disconnected(simulate);
            send(DeviceMessage::State(Box::new(current_state.clone())));
            send(DeviceMessage::Busy(false));
        }
        DeviceCommand::SetScanInterval(_ms) => {
            // The atomic is the source of truth; nothing else to do here.
        }
        DeviceCommand::Reconnect => {
            *device = None;
            *current_state = DeviceState::disconnected(current_state.simulated);
            send(DeviceMessage::State(Box::new(current_state.clone())));
        }
        DeviceCommand::Refresh => {
            let connected = match device.as_mut() {
                Some(connected) => connected,
                None => {
                    send(DeviceMessage::Error {
                        context: "device.apply_failed",
                        message: "No mouse connected".to_string(),
                    });
                    return ControlFlow::Continue;
                }
            };
            send(DeviceMessage::Busy(true));
            let result = (|| -> Result<(), String> {
                let version = connected.controller.get_version()?;
                connected.state.version = Some(version.clone());
                connected.state.connected = true;
                connected.state.last_error = None;
                *current_state = connected.state.clone();
                send(DeviceMessage::State(Box::new(connected.state.clone())));
                let readback = connected.controller.read_config()?;
                send(DeviceMessage::Config(Box::new(readback)));
                Ok(())
            })();
            if let Err(err) = result {
                let disconnected = handle_operation_error(device, current_state, message_tx, err);
                if disconnected {
                    *device = None;
                }
            }
            send(DeviceMessage::Busy(false));
        }
        DeviceCommand::Apply(config) => {
            let connected = match device.as_mut() {
                Some(connected) => connected,
                None => {
                    send(DeviceMessage::Error {
                        context: "device.apply_failed",
                        message: "No mouse connected".to_string(),
                    });
                    return ControlFlow::Continue;
                }
            };
            send(DeviceMessage::Busy(true));
            let result = (|| -> Result<MouseConfig, String> {
                let readback = match connected.controller.read_config() {
                    Ok(readback) => readback,
                    Err(error) => {
                        let message = format!("reading the current configuration failed: {error}");
                        send(DeviceMessage::Error {
                            context: "device.read_failed",
                            message: message.clone(),
                        });
                        return Err(message);
                    }
                };
                let payload = patch_payload(&readback.payload, &config)
                    .map_err(|e: ProtocolError| e.to_string())?;
                connected.controller.write_config(&payload)?;
                let verify = connected.controller.read_config()?;
                let expected = config.normalized().map_err(|e| e.to_string())?;
                if !configuration_verified(&expected, &verify.config) {
                    return Err("The mouse did not store the configuration correctly \
                         (verification mismatch)"
                        .to_string());
                }
                Ok(verify.config)
            })();
            match result {
                Ok(config) => {
                    send(DeviceMessage::Applied(Box::new(config)));
                }
                Err(err) => {
                    let disconnected =
                        handle_operation_error(device, current_state, message_tx, err);
                    if disconnected {
                        *device = None;
                    }
                }
            }
            send(DeviceMessage::Busy(false));
        }
        DeviceCommand::FactoryReset => {
            let connected = match device.as_mut() {
                Some(connected) => connected,
                None => {
                    send(DeviceMessage::Error {
                        context: "device.reset_failed",
                        message: "No mouse connected".to_string(),
                    });
                    return ControlFlow::Continue;
                }
            };
            send(DeviceMessage::Busy(true));
            let result = (|| -> Result<ConfigReadback, String> {
                connected.controller.factory_reset()?;
                let version = connected.controller.get_version()?;
                connected.state.version = Some(version);
                connected.state.connected = true;
                *current_state = connected.state.clone();
                send(DeviceMessage::State(Box::new(connected.state.clone())));
                connected.controller.read_config()
            })();
            match result {
                Ok(readback) => {
                    send(DeviceMessage::FactoryResetDone);
                    send(DeviceMessage::Config(Box::new(readback)));
                }
                Err(err) => {
                    let disconnected =
                        handle_operation_error(device, current_state, message_tx, err);
                    if disconnected {
                        *device = None;
                    }
                }
            }
            send(DeviceMessage::Busy(false));
        }
    }
    ControlFlow::Continue
}

/// Report an operation failure and decide whether the device handle must be
/// dropped (e.g. the mouse was unplugged mid-operation).
fn handle_operation_error(
    device: &mut Option<ConnectedDevice>,
    current_state: &mut DeviceState,
    message_tx: &AsyncSender<DeviceMessage>,
    message: String,
) -> bool {
    let send = |message: DeviceMessage| {
        let _ = message_tx.send_blocking(message);
    };
    let disconnected = is_disconnect_error(&message);
    if disconnected {
        *device = None;
        let mut state = DeviceState::disconnected(current_state.simulated);
        state.last_error = Some(message.clone());
        *current_state = state.clone();
        send(DeviceMessage::State(Box::new(state)));
    } else if is_permission_error(&message) {
        if let Some(connected) = device.as_mut() {
            connected.state.permission_denied = true;
            connected.state.last_error = Some(message.clone());
            *current_state = connected.state.clone();
            send(DeviceMessage::State(Box::new(current_state.clone())));
        }
    }
    send(DeviceMessage::Error {
        context: "device.apply_failed",
        message,
    });
    disconnected
}

fn is_disconnect_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("no such device")
        || lower.contains("enodev")
        || lower.contains("not found")
        || lower.contains("disconnected")
        || lower.contains("i/o error")
        || lower.contains("broken pipe")
}

/// Compare the written configuration with the read-back one.
///
/// The physical CPI and polling-rate buttons can change the active stage /
/// polling rate between our write and the verification read. Those two fields
/// are therefore allowed to differ; every other field must match exactly.
fn configuration_verified(expected: &MouseConfig, actual: &MouseConfig) -> bool {
    let mut normalized_actual = actual.clone();
    normalized_actual.active_cpi_stage = expected.active_cpi_stage;
    normalized_actual.polling_hz = expected.polling_hz;
    normalized_actual == *expected
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CpiStage, Debounce};
    use std::time::{Duration, Instant};

    /// Drain worker messages until `predicate` returns true or the timeout hits.
    fn collect_until(
        receiver: &async_channel::Receiver<DeviceMessage>,
        timeout: Duration,
        mut predicate: impl FnMut(&DeviceMessage) -> bool,
    ) -> (Vec<DeviceMessage>, bool) {
        let deadline = Instant::now() + timeout;
        let mut collected = Vec::new();
        while Instant::now() < deadline {
            match receiver.try_recv() {
                Ok(message) => {
                    let matched = predicate(&message);
                    collected.push(message);
                    if matched {
                        return (collected, true);
                    }
                }
                Err(async_channel::TryRecvError::Empty) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(async_channel::TryRecvError::Closed) => break,
            }
        }
        (collected, false)
    }

    fn config_of(message: &DeviceMessage) -> Option<MouseConfig> {
        match message {
            DeviceMessage::Config(readback) => Some(readback.config.clone()),
            _ => None,
        }
    }

    #[test]
    fn simulated_worker_round_trip() {
        let mut worker = DeviceWorker::spawn(true, 500).expect("worker thread");
        let receiver = worker.messages();

        let (_, connected) = collect_until(
            &receiver,
            Duration::from_secs(5),
            |message| matches!(message, DeviceMessage::State(state) if state.connected),
        );
        assert!(connected, "worker should connect to the simulator");

        send_command_for_test(&worker, DeviceCommand::Refresh);
        let (messages, refreshed) = collect_until(&receiver, Duration::from_secs(5), |message| {
            config_of(message).map(|config| config == MouseConfig::default()) == Some(true)
        });
        assert!(refreshed, "refresh should return the factory configuration");
        assert!(messages
            .iter()
            .any(|message| matches!(message, DeviceMessage::Busy(true))));

        let mut modified = MouseConfig::default();
        modified.polling_hz = 2000;
        modified.cpi_stages[0] = CpiStage::split(1200, 900);
        modified.buttons[0].debounce = Debounce::Ms(4);
        send_command_for_test(&worker, DeviceCommand::Apply(Box::new(modified.clone())));
        let (messages, applied) = collect_until(&receiver, Duration::from_secs(8), |message| {
            matches!(message, DeviceMessage::Applied(_))
        });
        assert!(
            applied,
            "apply should be acknowledged, messages: {messages:?}"
        );
        let applied_config = messages
            .iter()
            .find_map(|message| match message {
                DeviceMessage::Applied(config) => Some(config.as_ref().clone()),
                _ => None,
            })
            .expect("Applied message");
        assert_eq!(applied_config.polling_hz, 2000);
        assert_eq!(applied_config.cpi_stages[0], CpiStage::split(1200, 900));
        assert_eq!(applied_config.buttons[0].debounce, Debounce::Ms(4));

        send_command_for_test(&worker, DeviceCommand::FactoryReset);
        let (_, reset) = collect_until(&receiver, Duration::from_secs(8), |message| {
            matches!(message, DeviceMessage::FactoryResetDone)
        });
        assert!(reset, "factory reset should be acknowledged");

        worker.shutdown();
    }

    fn send_command_for_test(worker: &DeviceWorker, command: DeviceCommand) {
        worker
            .command_sender()
            .send(command)
            .expect("worker command channel");
    }

    #[test]
    fn verification_ignores_hardware_cpi_and_polling_changes() {
        let expected = MouseConfig::default();
        let mut actual = expected.clone();
        actual.polling_hz = 1000;
        actual.active_cpi_stage = 3;
        assert!(configuration_verified(&expected, &actual));
    }

    #[test]
    fn verification_detects_real_mismatches() {
        let expected = MouseConfig::default();
        let mut actual = expected.clone();
        actual.cpi_stages[0] = CpiStage::symmetric(1600);
        assert!(!configuration_verified(&expected, &actual));

        let mut actual = expected.clone();
        actual.buttons[0].debounce = Debounce::Ms(2);
        assert!(!configuration_verified(&expected, &actual));

        let mut actual = expected.clone();
        actual.motion_sync = true;
        assert!(!configuration_verified(&expected, &actual));
    }
}
