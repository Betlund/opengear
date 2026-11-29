//! Linux hidraw Feature Report transport (safe Rust + `libc`).
//!
//! This is the only module that performs raw file-descriptor I/O. It opens the
//! device node with `O_RDWR | O_CLOEXEC | O_NONBLOCK`, uses
//! `HIDIOCSFEATURE` / `HIDIOCGFEATURE` for control transfers and `poll(2)` +
//! `read(2)` for the asynchronous input reports. The fd is closed on drop and
//! is never grabbed exclusively, so normal mouse input keeps working while the
//! configurator is open.
//!
//! The ioctl numbers are reconstructed from the Linux `_IOC` encoding rather
//! than hard-coded; [`hidiocsfeature(64)`](hidiocsfeature) is verified against
//! `/usr/include/linux/hidraw.h` (`0xC0404806`) in the unit tests.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::discovery;
use super::transport::{FeatureTransport, TransportError, HIDRAW_ACCESS_HINT};
use crate::protocol::{REPORT_SIZE_LONG, REPORT_SIZE_SHORT};

// ---------------------------------------------------------------------------
// ioctl encoding (mirrors <asm-generic/ioctl.h>)
// ---------------------------------------------------------------------------

const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = 8;
const IOC_SIZESHIFT: u32 = 16;
const IOC_DIRSHIFT: u32 = 30;
const IOC_SIZEBITS: u32 = 14;
const IOC_NRMASK: u32 = (1 << 8) - 1;
const IOC_TYPEMASK: u32 = (1 << 8) - 1;
const IOC_DIRMASK: u32 = (1 << 2) - 1;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

/// `'H'` — the hidraw ioctl type.
const HIDRAW_IOCTL_TYPE: u32 = b'H' as u32;
const HIDIOCSFEATURE_NR: u32 = 0x06;
const HIDIOCGFEATURE_NR: u32 = 0x07;

/// Compose a `_IOC(dir, type, nr, size)` request number.
const fn ioc(dir: u32, ioctl_type: u32, nr: u32, size: usize) -> libc::c_ulong {
    let size = (size & ((1 << IOC_SIZEBITS) - 1)) as u32;
    (((dir & IOC_DIRMASK) << IOC_DIRSHIFT)
        | ((ioctl_type & IOC_TYPEMASK) << IOC_TYPESHIFT)
        | ((nr & IOC_NRMASK) << IOC_NRSHIFT)
        | (size << IOC_SIZESHIFT)) as libc::c_ulong
}

/// `HIDIOCSFEATURE(len)` — write one Feature Report of `len` bytes (the first
/// byte is the report ID).
pub const fn hidiocsfeature(length: usize) -> libc::c_ulong {
    ioc(
        IOC_WRITE | IOC_READ,
        HIDRAW_IOCTL_TYPE,
        HIDIOCSFEATURE_NR,
        length,
    )
}

/// `HIDIOCGFEATURE(len)` — read one Feature Report into a `len`-byte buffer
/// (the first byte is the report ID).
pub const fn hidiocgfeature(length: usize) -> libc::c_ulong {
    ioc(
        IOC_WRITE | IOC_READ,
        HIDRAW_IOCTL_TYPE,
        HIDIOCGFEATURE_NR,
        length,
    )
}

/// `HIDIOCSFEATURE` request for the 64-byte short report.
pub const HIDIOCSFEATURE_SHORT: libc::c_ulong = hidiocsfeature(REPORT_SIZE_SHORT);
/// `HIDIOCGFEATURE` request for the 1041-byte long report.
pub const HIDIOCGFEATURE_LONG: libc::c_ulong = hidiocgfeature(REPORT_SIZE_LONG);

/// Largest Feature Report buffer the `_IOC` size field can encode.
const MAX_FEATURE_REPORT_LEN: usize = (1 << IOC_SIZEBITS) - 1;

/// Buffer used by [`HidrawTransport::read_input_report`].
///
/// The vendor interface declares input reports of at most 64 bytes (`0x08`),
/// this is generously sized for any current or future report.
const INPUT_REPORT_BUFFER_SIZE: usize = 1024;

/// Device node transport for one hidraw interface.
///
/// Create it with [`HidrawTransport::open`], [`HidrawTransport::open_vendor`]
/// or [`HidrawTransport::open_bootloader`], then hand it to a
/// [`DeviceController`](super::transport::DeviceController).
#[derive(Debug)]
pub struct HidrawTransport {
    fd: OwnedFd,
    devnode: PathBuf,
}

impl HidrawTransport {
    /// Open a hidraw device node.
    ///
    /// The node is opened read/write, non-blocking and close-on-exec. It is not
    /// grabbed exclusively, so the mouse keeps working normally. `EACCES` is
    /// reported as [`TransportError::PermissionDenied`] with an actionable udev
    /// hint.
    pub fn open(devnode: impl AsRef<Path>) -> Result<Self, TransportError> {
        let devnode = devnode.as_ref();
        let c_path = CString::new(devnode.as_os_str().as_bytes()).map_err(|_| {
            TransportError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "device path {} contains an interior NUL byte",
                    devnode.display()
                ),
            ))
        })?;

        // SAFETY: `c_path` is a valid NUL-terminated C string for the duration
        // of the call and the flags/argument types match libc's `open`.
        let raw_fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDWR | libc::O_CLOEXEC | libc::O_NONBLOCK,
            )
        };
        if raw_fd < 0 {
            return Err(classify_open_error(devnode, io::Error::last_os_error()));
        }
        // SAFETY: `raw_fd` was just returned by `open` and is exclusively owned
        // by this function; wrapping it in `OwnedFd` makes the close explicit.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        log::debug!(
            "hidraw: opened {} as fd {}",
            devnode.display(),
            fd.as_raw_fd()
        );
        Ok(Self {
            fd,
            devnode: devnode.to_path_buf(),
        })
    }

    /// Discover and open the application-mode vendor configuration interface
    /// (`0x3367:0x1978`, usage page `0xFF01` / usage `0x02`).
    pub fn open_vendor() -> Result<Self, TransportError> {
        let info = discovery::find_vendor_interface().ok_or(TransportError::NotDetected(
            "Endgame Gear OP1 8k v2 configuration interface (3367:1978, usage page 0xFF01 usage 0x02)",
        ))?;
        Self::open(&info.devnode)
    }

    /// Discover and open the bootloader (ISP) interface (`0x3367:0x1977`).
    ///
    /// Only used by the opt-in firmware updater; never call this from the
    /// normal application path.
    pub fn open_bootloader() -> Result<Self, TransportError> {
        let info = discovery::find_bootloader_interface().ok_or(TransportError::NotDetected(
            "Endgame Gear OP1 8k v2 bootloader interface (3367:1977)",
        ))?;
        Self::open(&info.devnode)
    }

    /// Device node this transport was opened from.
    pub fn devnode(&self) -> &Path {
        &self.devnode
    }

    /// Raw file descriptor (for diagnostics and tests; do not close it).
    pub fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

impl FeatureTransport for HidrawTransport {
    fn set_feature(&mut self, report: &[u8]) -> Result<(), TransportError> {
        validate_feature_len(report.len())?;
        // The kernel only reads this buffer; the copy keeps the `&[u8]` API
        // while still handing a mutable pointer to ioctl.
        let mut buffer = report.to_vec();
        let request = hidiocsfeature(buffer.len());
        // SAFETY: `buffer` is valid and writable for `buffer.len()` bytes, and
        // HIDIOCSFEATURE(len) reads exactly that many bytes from it.
        let result = unsafe { libc::ioctl(self.fd.as_raw_fd(), request, buffer.as_mut_ptr()) };
        if result < 0 {
            return Err(classify_transfer_error(
                &self.devnode,
                "HIDIOCSFEATURE",
                io::Error::last_os_error(),
            ));
        }
        Ok(())
    }

    fn get_feature(&mut self, report_id: u8, len: usize) -> Result<Vec<u8>, TransportError> {
        validate_feature_len(len)?;
        let mut buffer = vec![0u8; len];
        buffer[0] = report_id;
        let request = hidiocgfeature(len);
        // SAFETY: `buffer` is valid and writable for `len` bytes, and
        // HIDIOCGFEATURE(len) writes at most that many bytes into it.
        let result = unsafe { libc::ioctl(self.fd.as_raw_fd(), request, buffer.as_mut_ptr()) };
        if result < 0 {
            return Err(classify_transfer_error(
                &self.devnode,
                "HIDIOCGFEATURE",
                io::Error::last_os_error(),
            ));
        }
        // Some firmware returns a shorter report than requested; the remaining
        // bytes stay zero-filled, matching the reference implementation.
        Ok(buffer)
    }

    fn read_input_report(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, TransportError> {
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
        let mut buffer = [0u8; INPUT_REPORT_BUFFER_SIZE];

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let poll_timeout: libc::c_int =
                i32::try_from(remaining.as_millis()).unwrap_or(i32::MAX);
            let mut poll_fd = libc::pollfd {
                fd: self.fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid `pollfd` is passed for the duration of the call.
            let ready = unsafe { libc::poll(&mut poll_fd, 1, poll_timeout) };
            if ready < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                    continue;
                }
                return Err(classify_transfer_error(&self.devnode, "poll", error));
            }
            if ready == 0 {
                return Ok(None);
            }
            if poll_fd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                return Err(TransportError::Disconnected {
                    path: self.devnode.clone(),
                    source: io::Error::from_raw_os_error(libc::ENODEV),
                });
            }

            // SAFETY: `buffer` is valid and writable for its full length.
            let read = unsafe {
                libc::read(
                    self.fd.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                )
            };
            if read < 0 {
                let error = io::Error::last_os_error();
                match error.kind() {
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => {
                        if Instant::now() >= deadline {
                            return Ok(None);
                        }
                        continue;
                    }
                    _ => return Err(classify_transfer_error(&self.devnode, "read", error)),
                }
            }
            if read == 0 {
                return Ok(None);
            }
            let length = (read as usize).min(buffer.len());
            return Ok(Some(buffer[..length].to_vec()));
        }
    }
}

fn validate_feature_len(len: usize) -> Result<(), TransportError> {
    if len == 0 {
        return Err(TransportError::InvalidReport(
            "a Feature Report must contain at least the report ID byte".to_string(),
        ));
    }
    if len > MAX_FEATURE_REPORT_LEN {
        return Err(TransportError::InvalidReport(format!(
            "Feature Report length {len} exceeds the {MAX_FEATURE_REPORT_LEN}-byte kernel limit"
        )));
    }
    Ok(())
}

/// Map an `open(2)` failure onto a transport error with an actionable hint.
fn classify_open_error(path: &Path, error: io::Error) -> TransportError {
    match error.raw_os_error() {
        Some(code) if code == libc::EACCES || code == libc::EPERM => {
            TransportError::PermissionDenied {
                path: path.to_path_buf(),
                source: error,
                hint: HIDRAW_ACCESS_HINT,
            }
        }
        Some(code) if code == libc::ENOENT => TransportError::NotFound(path.to_path_buf()),
        Some(code) if code == libc::ENODEV || code == libc::ENXIO || code == libc::ENOTCONN => {
            TransportError::Disconnected {
                path: path.to_path_buf(),
                source: error,
            }
        }
        _ => TransportError::Io(error),
    }
}

/// Map a `poll(2)` / `read(2)` / ioctl failure onto a transport error.
fn classify_transfer_error(
    path: &Path,
    operation: &'static str,
    error: io::Error,
) -> TransportError {
    match error.raw_os_error() {
        Some(code) if code == libc::EACCES || code == libc::EPERM => {
            TransportError::PermissionDenied {
                path: path.to_path_buf(),
                source: error,
                hint: HIDRAW_ACCESS_HINT,
            }
        }
        Some(code)
            if code == libc::ENODEV
                || code == libc::ENXIO
                || code == libc::ENOTCONN
                || code == libc::EPIPE =>
        {
            TransportError::Disconnected {
                path: path.to_path_buf(),
                source: error,
            }
        }
        Some(code) if code == libc::EINVAL || code == libc::ENOTTY || code == libc::ENOSYS => {
            TransportError::Unsupported(format!("{operation}: {error}"))
        }
        _ => TransportError::Io(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::test_support::scratch_dir;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn ioctl_numbers_match_linux_hidraw_header() {
        // /usr/include/linux/hidraw.h:
        // #define HIDIOCSFEATURE(len) _IOC(_IOC_WRITE|_IOC_READ, 'H', 0x06, len)
        // #define HIDIOCGFEATURE(len) _IOC(_IOC_WRITE|_IOC_READ, 'H', 0x07, len)
        assert_eq!(hidiocsfeature(64), 0xC0404806);
        assert_eq!(hidiocgfeature(1041), 0xC4114807);
        assert_eq!(hidiocsfeature(1041), 0xC4114806);
        assert_eq!(hidiocgfeature(64), 0xC0404807);
        assert_eq!(HIDIOCSFEATURE_SHORT, 0xC0404806);
        assert_eq!(HIDIOCGFEATURE_LONG, 0xC4114807);

        // Direction bits are _IOC_READ | _IOC_WRITE.
        assert_eq!(
            (hidiocsfeature(64) >> IOC_DIRSHIFT) & u64::from(IOC_DIRMASK),
            3
        );
        assert_eq!(
            ioc(0, HIDRAW_IOCTL_TYPE, 0x01, std::mem::size_of::<u32>()),
            0x00044801
        );
    }

    #[test]
    fn open_missing_node_reports_not_found() {
        let scratch = scratch_dir("hidraw-missing");
        let missing = scratch.path().join("does-not-exist");
        match HidrawTransport::open(&missing) {
            Err(TransportError::NotFound(path)) => assert_eq!(path, missing),
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[test]
    fn opened_fd_is_cloexec_and_nonblocking() {
        let scratch = scratch_dir("hidraw-flags");
        let path = scratch.path().join("fake-hidraw");
        fs::write(&path, b"").expect("create fake node");
        let transport = HidrawTransport::open(&path).expect("open regular file");

        // SAFETY: plain fcntl queries on an fd we own.
        let fd_flags = unsafe { libc::fcntl(transport.as_raw_fd(), libc::F_GETFD) };
        assert!(fd_flags >= 0);
        assert_ne!(fd_flags & libc::FD_CLOEXEC, 0, "O_CLOEXEC must be set");

        // SAFETY: plain fcntl queries on an fd we own.
        let status_flags = unsafe { libc::fcntl(transport.as_raw_fd(), libc::F_GETFL) };
        assert!(status_flags >= 0);
        assert_ne!(status_flags & libc::O_NONBLOCK, 0, "O_NONBLOCK must be set");
    }

    #[test]
    fn feature_ioctl_on_regular_file_fails_cleanly() {
        let scratch = scratch_dir("hidraw-ioctl");
        let path = scratch.path().join("fake-hidraw");
        fs::write(&path, b"").expect("create fake node");
        let mut transport = HidrawTransport::open(&path).expect("open regular file");

        let error = transport
            .set_feature(&[0u8; REPORT_SIZE_SHORT])
            .expect_err("ioctl on a regular file must fail");
        assert!(
            matches!(error, TransportError::Unsupported(_)),
            "unexpected error: {error:?}"
        );

        let error = transport
            .get_feature(0xA1, REPORT_SIZE_SHORT)
            .expect_err("ioctl on a regular file must fail");
        assert!(
            matches!(error, TransportError::Unsupported(_)),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn invalid_feature_report_lengths_are_rejected_before_ioctl() {
        let scratch = scratch_dir("hidraw-invalid-len");
        let path = scratch.path().join("fake-hidraw");
        fs::write(&path, b"").expect("create fake node");
        let mut transport = HidrawTransport::open(&path).expect("open regular file");

        assert!(matches!(
            transport.set_feature(&[]),
            Err(TransportError::InvalidReport(_))
        ));
        assert!(matches!(
            transport.get_feature(0xA1, 0),
            Err(TransportError::InvalidReport(_))
        ));
    }

    #[test]
    fn read_input_report_on_empty_regular_file_returns_none() {
        let scratch = scratch_dir("hidraw-read");
        let path = scratch.path().join("fake-hidraw");
        fs::write(&path, b"").expect("create fake node");
        let mut transport = HidrawTransport::open(&path).expect("open regular file");
        // Regular files always poll ready; reading an empty file hits EOF.
        assert_eq!(transport.read_input_report(0).expect("read"), None);
    }

    #[test]
    fn permission_denied_error_contains_udev_hint() {
        let scratch = scratch_dir("hidraw-permissions");
        let path = scratch.path().join("protected-hidraw");
        fs::write(&path, b"").expect("create fake node");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("chmod fake node");

        let result = HidrawTransport::open(&path);
        // Running the test suite as root bypasses permission checks; then there
        // is nothing left to assert and the environment must not fail the test.
        match result {
            Err(TransportError::PermissionDenied {
                hint,
                path: error_path,
                ..
            }) => {
                assert_eq!(error_path, path);
                assert!(hint.contains("udev"));
                assert!(hint.contains("60-opengear.rules"));
                let display = hint.to_string();
                assert!(display.contains("sudo udevadm"));
            }
            Err(other) => panic!("unexpected error: {other:?}"),
            Ok(_) => {
                // Best effort cleanup for the root case.
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
                eprintln!("skipping permission assertion: process can open 0000 files (root?)");
            }
        }
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }

    #[test]
    fn open_error_classification() {
        let path = Path::new("/dev/hidraw5");
        assert!(matches!(
            classify_open_error(path, io::Error::from_raw_os_error(libc::EACCES)),
            TransportError::PermissionDenied { .. }
        ));
        assert!(matches!(
            classify_open_error(path, io::Error::from_raw_os_error(libc::ENOENT)),
            TransportError::NotFound(_)
        ));
        assert!(matches!(
            classify_open_error(path, io::Error::from_raw_os_error(libc::ENODEV)),
            TransportError::Disconnected { .. }
        ));
        assert!(matches!(
            classify_open_error(path, io::Error::from_raw_os_error(libc::EMFILE)),
            TransportError::Io(_)
        ));
    }

    #[test]
    fn transfer_error_classification() {
        let path = Path::new("/dev/hidraw5");
        assert!(matches!(
            classify_transfer_error(
                path,
                "HIDIOCSFEATURE",
                io::Error::from_raw_os_error(libc::EACCES)
            ),
            TransportError::PermissionDenied { .. }
        ));
        assert!(matches!(
            classify_transfer_error(path, "read", io::Error::from_raw_os_error(libc::ENODEV)),
            TransportError::Disconnected { .. }
        ));
        assert!(matches!(
            classify_transfer_error(
                path,
                "HIDIOCGFEATURE",
                io::Error::from_raw_os_error(libc::ENOTTY)
            ),
            TransportError::Unsupported(_)
        ));
        let transient =
            classify_transfer_error(path, "read", io::Error::from_raw_os_error(libc::EIO));
        assert!(transient.is_transient());
    }
}
