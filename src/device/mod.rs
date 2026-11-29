//! Device I/O layer for the Endgame Gear OP1 8k v2.
//!
//! The layer is deliberately split so that every piece except one is testable
//! without hardware:
//!
//! | Module | Responsibility | Hardware? |
//! |---|---|---|
//! | [`discovery`] | read-only sysfs enumeration and HID Report Descriptor parsing | no |
//! | [`transport`] | [`FeatureTransport`] trait, [`TransportError`], [`Timing`], [`DeviceController`] | no |
//! | [`hidraw`] | Linux `/dev/hidrawN` transport (`open`/`ioctl`/`poll`/`read`) | yes |
//! | [`sim`] | [`SimulatedTransport`] in-memory firmware for UI tests | no |
//!
//! # Typical application flow
//!
//! ```no_run
//! use opengear::device::open_vendor;
//!
//! let mut device = open_vendor().expect("OP1 8k v2 present and accessible");
//! let version = device.get_version().expect("firmware version");
//! let readback = device.read_config().expect("current configuration");
//! // ... patch the payload and write it back ...
//! device
//!     .write_config(&readback.payload)
//!     .expect("configuration applied");
//! // Blocking event pump, meant for a dedicated worker thread:
//! if let Some(event) = device.read_event(250).expect("event read") {
//!     println!("{}", event.description());
//! }
//! ```
//!
//! # Reconnection
//!
//! Discovery and transport are separate steps so a worker can re-run
//! [`find_vendor_interface`] on hotplug. [`TransportError::is_disconnected`]
//! reports unplugged devices; the caller should drop the controller and retry
//! discovery. [`TransportError::PermissionDenied`] carries an actionable udev
//! hint in its `Display` output that a UI can show verbatim.
//!
//! # Threading
//!
//! [`HidrawTransport`] and [`SimulatedTransport`] are `Send`, so a
//! `DeviceController` can be moved to a worker thread and driven through a
//! channel. The blocking [`DeviceController::read_event`] call is intended for
//! that worker thread.

pub mod discovery;
pub mod hidraw;
pub mod sim;
pub mod transport;

pub use discovery::{
    discover, discover_from, find_bootloader_interface, find_bootloader_interface_from,
    find_vendor_interface, find_vendor_interface_from, parse_hid_report_descriptor,
    DescriptorSummary, DeviceInfo, ReportLayout, ReportType, TopLevelCollection,
    DEFAULT_SYSFS_ROOT, FALLBACK_PRODUCT_NAME,
};
pub use hidraw::{
    hidiocgfeature, hidiocsfeature, HidrawTransport, HIDIOCGFEATURE_LONG, HIDIOCSFEATURE_SHORT,
};
pub use sim::{SimStats, SimulatedTransport, SIMULATED_FW_VERSION_BCD};
pub use transport::{
    DeviceController, DeviceError, FeatureTransport, Timing, TransportError,
    BUSY_POLL_MAX_INTERVAL_MS, BUSY_POLL_MIN_INTERVAL_MS, HIDRAW_ACCESS_HINT,
};

// The controller returns these protocol types; re-exporting them here keeps
// device consumers from having to import two modules for one operation.
pub use crate::protocol::{ConfigReadback, DeviceEvent, FwVersionInfo};

/// A [`DeviceController`] bound to a real Linux hidraw device.
pub type HidrawController = DeviceController<HidrawTransport>;

/// A [`DeviceController`] bound to the in-memory [`SimulatedTransport`].
///
/// Ideal for UI tests and for a "demo mode" that works on machines without the
/// mouse attached.
pub type SimulatedController = DeviceController<SimulatedTransport>;

/// Discover the OP1 8k v2 vendor configuration interface and open a controller
/// for it with the official timings.
///
/// Returns [`DeviceError::Transport`] with [`TransportError::NotDetected`] when
/// no device is plugged in, or [`TransportError::PermissionDenied`] when the
/// user may not access the hidraw node.
pub fn open_vendor() -> Result<DeviceController<HidrawTransport>, DeviceError> {
    let transport = HidrawTransport::open_vendor()?;
    Ok(DeviceController::new(transport))
}

/// Test-only helpers shared by the device module's unit tests.
#[cfg(test)]
pub(crate) mod test_support {
    use std::path::Path;

    /// Create a unique scratch directory inside the crate's `target/` folder.
    ///
    /// Tests never write to `/sys` or `/dev`; fake sysfs trees live here and are
    /// removed when the returned [`tempfile::TempDir`] is dropped.
    pub(crate) fn scratch_dir(prefix: &str) -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("device-test-scratch");
        std::fs::create_dir_all(&base).expect("create device test scratch directory");
        tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in(base)
            .expect("create temporary directory for device test")
    }

    /// Decode a whitespace-tolerant hexadecimal string (report descriptors).
    pub(crate) fn hex_to_bytes(hex: &str) -> Vec<u8> {
        let cleaned: String = hex
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect();
        assert!(
            cleaned.len().is_multiple_of(2),
            "hex string must have an even number of digits"
        );
        let (pairs, _remainder) = cleaned.as_bytes().as_chunks::<2>();
        pairs
            .iter()
            .map(|chunk| {
                let text = std::str::from_utf8(chunk).expect("hex digits are ASCII");
                u8::from_str_radix(text, 16).expect("valid hexadecimal byte")
            })
            .collect()
    }
}

#[cfg(test)]
mod public_api_tests {
    use super::*;

    fn assert_send<T: Send>() {}

    #[test]
    fn transports_and_controllers_are_send() {
        assert_send::<HidrawTransport>();
        assert_send::<SimulatedTransport>();
        assert_send::<HidrawController>();
        assert_send::<SimulatedController>();
        assert_send::<DeviceController<Box<dyn FeatureTransport>>>();
    }

    #[test]
    fn type_aliases_match_the_controller_generics() {
        let simulated: SimulatedController =
            DeviceController::with_timing(SimulatedTransport::new(), Timing::instant());
        assert_eq!(simulated.timing(), Timing::instant());
    }
}
