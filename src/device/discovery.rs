//! Read-only sysfs discovery and USB HID Report Descriptor parsing.
//!
//! Linux exposes every HID interface as `/sys/class/hidraw/hidrawN` with a
//! symlink to the USB device tree. The OP1 8k v2 enumerates two interfaces:
//!
//! | Interface | Usage page/usage | Purpose |
//! |---|---|---|
//! | 0 | `0x0001:0x0002` | boot mouse (input only) |
//! | 1 | `0xFF01:0x0002`  | vendor configuration Feature Reports `0xA1`/`0xA0` + async events |
//!
//! Discovery only needs three read-only sysfs attributes below each entry:
//! `device/uevent` (USB IDs and product name), `device/report_descriptor`
//! (Feature Report sizes) and the entry name (hidraw number). Nothing is
//! written, and no device node is opened. The HID Report Descriptor is parsed
//! locally because `usbhid` rejects the 128-bit Feature field of report `0xA0`
//! and the kernel does not expose report sizes as attributes.

use std::fs;
use std::path::{Path, PathBuf};

use crate::protocol::{
    BOOTLOADER_PRODUCT_ID, PRODUCT_ID, REPORT_ID_LONG, REPORT_ID_SHORT, REPORT_SIZE_LONG,
    REPORT_SIZE_SHORT, VENDOR_ID, VENDOR_USAGE, VENDOR_USAGE_PAGE,
};

/// Default Linux sysfs root for hidraw devices.
pub const DEFAULT_SYSFS_ROOT: &str = "/sys/class/hidraw";

/// Human-readable product name used when sysfs does not provide `HID_NAME`.
pub const FALLBACK_PRODUCT_NAME: &str = "Endgame Gear OP1 8k v2";

/// One OP1 8k v2 HID interface discovered in sysfs.
///
/// All information comes from read-only sysfs attributes; no device node is
/// opened during discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Device node, e.g. `/dev/hidraw5`.
    pub devnode: PathBuf,
    /// Real sysfs path of the hidraw class entry (symlinks resolved).
    pub sysfs_path: PathBuf,
    /// USB vendor ID (`0x3367` for Endgame Gear).
    pub vid: u16,
    /// USB product ID: `0x1978` working mode, `0x1977` bootloader mode.
    pub pid: u16,
    /// `HID_NAME` from sysfs (usually the marketing product name).
    pub product_name: String,
    /// Length of the raw HID report descriptor in bytes.
    pub report_descriptor_len: usize,
    /// `true` if the descriptor exposes the vendor configuration collection
    /// (`0xFF01:0x02`) with the 64-byte `0xA1` and 1041-byte `0xA0` Feature
    /// Reports. This is the interface the configuration protocol talks to.
    pub is_vendor_config: bool,
    /// `true` if the interface belongs to the bootloader (ISP) firmware.
    pub is_bootloader: bool,
}

impl DeviceInfo {
    /// Name to show in the UI: sysfs `HID_NAME` when present, otherwise a
    /// generic fallback.
    pub fn display_name(&self) -> &str {
        if self.product_name.trim().is_empty() {
            FALLBACK_PRODUCT_NAME
        } else {
            &self.product_name
        }
    }

    /// `true` for the normal application-mode interface.
    pub fn is_working_mode(&self) -> bool {
        !self.is_bootloader
    }
}

/// HID report type used as the key of [`ReportLayout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReportType {
    /// Input report (device → host, interrupt endpoint).
    Input,
    /// Output report (host → device).
    Output,
    /// Feature report (host ↔ device, control endpoint).
    Feature,
}

impl ReportType {
    /// Lower-case name matching the reference implementation / Wireshark
    /// dissector (`"input"`, `"output"`, `"feature"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Output => "output",
            Self::Feature => "feature",
        }
    }
}

/// One top-level HID collection (`Collection` item at depth 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopLevelCollection {
    /// Usage page of the collection, e.g. `0xFF01`.
    pub usage_page: u16,
    /// First local usage of the collection, e.g. `0x0002`.
    pub usage: u16,
    /// Collection type as encoded on the wire (1 = Application, 2 = Physical, …).
    pub kind: u8,
}

/// Size of one `(report type, report ID)` report, in bits and bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportLayout {
    /// Kind of report.
    pub report_type: ReportType,
    /// Report ID (`0` when the descriptor does not use report IDs).
    pub report_id: u8,
    /// Total payload bits contributed by `Input`/`Output`/`Feature` main items.
    pub payload_bits: u64,
    /// Total report size: `ceil(payload_bits / 8)` plus one byte for the
    /// report ID when the descriptor uses numbered reports.
    pub total_bytes: u64,
}

/// Result of parsing one USB HID Report Descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DescriptorSummary {
    /// Raw descriptor length in bytes.
    pub raw_len: usize,
    /// Whether the descriptor uses numbered reports (`Report ID` items).
    pub uses_report_ids: bool,
    /// All top-level collections, in descriptor order.
    pub collections: Vec<TopLevelCollection>,
    /// All reports, in first-encountered order.
    pub reports: Vec<ReportLayout>,
}

impl DescriptorSummary {
    /// Usage page of the first top-level collection (`0` if none).
    pub fn primary_usage_page(&self) -> u16 {
        self.collections.first().map_or(0, |c| c.usage_page)
    }

    /// Usage of the first top-level collection (`0` if none).
    pub fn primary_usage(&self) -> u16 {
        self.collections.first().map_or(0, |c| c.usage)
    }

    /// Whether the descriptor contains a collection for the given usage.
    pub fn has_collection(&self, usage_page: u16, usage: u16) -> bool {
        self.collections
            .iter()
            .any(|collection| collection.usage_page == usage_page && collection.usage == usage)
    }

    /// Whether this is the OP1 8k v2 vendor configuration interface: a
    /// `0xFF01:0x02` collection plus a 64-byte `0xA1` Feature Report and a
    /// 1041-byte `0xA0` Feature Report.
    pub fn has_vendor_config(&self) -> bool {
        self.has_collection(VENDOR_USAGE_PAGE, VENDOR_USAGE)
            && self.feature_report_size(REPORT_ID_SHORT) == Some(REPORT_SIZE_SHORT as u64)
            && self.feature_report_size(REPORT_ID_LONG) == Some(REPORT_SIZE_LONG as u64)
    }

    /// Total size in bytes of the Feature Report with `report_id`, if declared.
    pub fn feature_report_size(&self, report_id: u8) -> Option<u64> {
        self.report_size(ReportType::Feature, report_id)
    }

    /// Total size in bytes of the Input Report with `report_id`, if declared.
    pub fn input_report_size(&self, report_id: u8) -> Option<u64> {
        self.report_size(ReportType::Input, report_id)
    }

    /// Total size in bytes of the Output Report with `report_id`, if declared.
    pub fn output_report_size(&self, report_id: u8) -> Option<u64> {
        self.report_size(ReportType::Output, report_id)
    }

    /// Total size in bytes of a report, if declared.
    pub fn report_size(&self, report_type: ReportType, report_id: u8) -> Option<u64> {
        self.reports
            .iter()
            .find(|report| report.report_type == report_type && report.report_id == report_id)
            .map(|report| report.total_bytes)
    }
}

/// Parse a USB HID 1.11 Report Descriptor.
///
/// This is a faithful port of the reference parser: it understands 0/1/2/4-byte
/// data items, long items (`0xFE`), Push/Pop of the global state, local usages
/// and report-ID reuse. It deliberately does not interpret usage minimum/maximum
/// arrays or report offsets — only the information needed to compute report
/// sizes, which is all the driver needs.
///
/// The parser is total: malformed or truncated descriptors never panic, they
/// simply stop at the first item that does not fit.
pub fn parse_hid_report_descriptor(descriptor: &[u8]) -> DescriptorSummary {
    let mut index = 0usize;
    let mut depth: u32 = 0;
    let mut uses_report_ids = false;
    let mut usage_page: u32 = 0;
    let mut report_size: u32 = 0;
    let mut report_count: u32 = 0;
    let mut report_id: u8 = 0;
    let mut local_usages: Vec<u32> = Vec::new();
    let mut global_stack: Vec<(u32, u32, u32, u8)> = Vec::new();
    let mut collections: Vec<TopLevelCollection> = Vec::new();
    let mut bit_totals: Vec<(ReportType, u8, u64)> = Vec::new();

    while index < descriptor.len() {
        let prefix = descriptor[index];

        if prefix == 0xFE {
            // Long item: 0xFE, bDataSize, bLongItemTag, data...
            if index + 2 >= descriptor.len() {
                break;
            }
            let data_len = usize::from(descriptor[index + 1]);
            index = index.saturating_add(3).saturating_add(data_len);
            continue;
        }

        let size_code = prefix & 0x03;
        let data_len = match size_code {
            3 => 4usize,
            other => usize::from(other),
        };
        let item_type = (prefix >> 2) & 0x03;
        let tag = (prefix >> 4) & 0x0F;
        let data_start = index + 1;
        let data_end = data_start + data_len;
        if data_end > descriptor.len() {
            break;
        }
        let raw = &descriptor[data_start..data_end];
        let mut value: u32 = 0;
        for (byte_index, byte) in raw.iter().enumerate() {
            value |= u32::from(*byte) << (8 * byte_index as u32);
        }
        index = data_end;

        match item_type {
            // Global item: modifies the global state.
            1 => match tag {
                0x0 => usage_page = value,
                0x7 => report_size = value,
                0x8 => {
                    report_id = value as u8;
                    uses_report_ids = true;
                }
                0x9 => report_count = value,
                0xA => global_stack.push((usage_page, report_size, report_count, report_id)),
                0xB => {
                    if let Some((saved_page, saved_size, saved_count, saved_id)) =
                        global_stack.pop()
                    {
                        usage_page = saved_page;
                        report_size = saved_size;
                        report_count = saved_count;
                        report_id = saved_id;
                    }
                }
                _ => {}
            },
            // Local item: usages valid until the next main item.
            2 => {
                if tag == 0x0 {
                    local_usages.push(value);
                }
            }
            // Main item: collections and Input/Output/Feature report fields.
            0 => {
                match tag {
                    // Collection
                    0xA => {
                        if depth == 0 {
                            collections.push(TopLevelCollection {
                                usage_page: usage_page as u16,
                                usage: local_usages.first().copied().unwrap_or(0) as u16,
                                kind: value as u8,
                            });
                        }
                        depth = depth.saturating_add(1);
                    }
                    // End Collection
                    0xC => depth = depth.saturating_sub(1),
                    // Input (0x8), Output (0x9), Feature (0xB)
                    0x8 | 0x9 | 0xB => {
                        let report_type = match tag {
                            0x8 => ReportType::Input,
                            0x9 => ReportType::Output,
                            _ => ReportType::Feature,
                        };
                        let bits = u64::from(report_size).saturating_mul(u64::from(report_count));
                        add_report_bits(&mut bit_totals, report_type, report_id, bits);
                    }
                    _ => {}
                }
                local_usages.clear();
            }
            // Reserved item type, skip.
            _ => {}
        }
    }

    let reports = bit_totals
        .into_iter()
        .map(|(report_type, report_id, payload_bits)| {
            let mut total_bytes = payload_bits / 8 + u64::from(payload_bits % 8 != 0);
            if uses_report_ids && report_id != 0 {
                total_bytes = total_bytes.saturating_add(1);
            }
            ReportLayout {
                report_type,
                report_id,
                payload_bits,
                total_bytes,
            }
        })
        .collect();

    DescriptorSummary {
        raw_len: descriptor.len(),
        uses_report_ids,
        collections,
        reports,
    }
}

fn add_report_bits(
    totals: &mut Vec<(ReportType, u8, u64)>,
    report_type: ReportType,
    report_id: u8,
    bits: u64,
) {
    if let Some(entry) = totals
        .iter_mut()
        .find(|(kind, id, _)| *kind == report_type && *id == report_id)
    {
        entry.2 = entry.2.saturating_add(bits);
    } else {
        totals.push((report_type, report_id, bits));
    }
}

/// Discover all OP1 8k v2 hidraw interfaces below `sysfs_root`.
///
/// Both application mode (`0x3367:0x1978`) and bootloader mode
/// (`0x3367:0x1977`) interfaces are returned; other USB devices and malformed
/// sysfs entries are skipped. The result is sorted by hidraw entry name so
/// callers get a deterministic order. An inaccessible or missing root yields an
/// empty list — discovery is best effort and must never fail device handling.
pub fn discover_from(sysfs_root: &Path) -> Vec<DeviceInfo> {
    let entries = match fs::read_dir(sysfs_root) {
        Ok(entries) => entries,
        Err(error) => {
            log::debug!(
                "discovery: cannot read sysfs root {}: {error}",
                sysfs_root.display()
            );
            return Vec::new();
        }
    };

    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    paths.sort_by(|left, right| left.file_name().cmp(&right.file_name()));

    let mut devices = Vec::new();
    for entry_path in paths {
        let uevent_path = entry_path.join("device").join("uevent");
        let descriptor_path = entry_path.join("device").join("report_descriptor");
        if !uevent_path.is_file() || !descriptor_path.is_file() {
            continue;
        }

        let uevent = match fs::read_to_string(&uevent_path) {
            Ok(text) => text,
            Err(error) => {
                log::debug!("discovery: cannot read {}: {error}", uevent_path.display());
                continue;
            }
        };
        let Some((vid, pid)) = uevent_field(&uevent, "HID_ID").and_then(parse_hid_id) else {
            continue;
        };
        if vid != VENDOR_ID {
            continue;
        }
        let is_bootloader = match pid {
            PRODUCT_ID => false,
            BOOTLOADER_PRODUCT_ID => true,
            _ => continue,
        };

        let descriptor = match fs::read(&descriptor_path) {
            Ok(bytes) => bytes,
            Err(error) => {
                log::debug!(
                    "discovery: cannot read {}: {error}",
                    descriptor_path.display()
                );
                continue;
            }
        };
        let summary = parse_hid_report_descriptor(&descriptor);

        let Some(file_name) = entry_path.file_name() else {
            continue;
        };
        let devnode = Path::new("/dev").join(file_name);
        // `/sys/class/hidraw/hidrawN` is a symlink into the device tree;
        // resolve it so callers can navigate to the parent USB device.
        let sysfs_path = entry_path
            .canonicalize()
            .unwrap_or_else(|_| entry_path.clone());
        let product_name = uevent_field(&uevent, "HID_NAME").unwrap_or("").to_string();

        devices.push(DeviceInfo {
            devnode,
            sysfs_path,
            vid,
            pid,
            product_name,
            report_descriptor_len: descriptor.len(),
            is_vendor_config: summary.has_vendor_config(),
            is_bootloader,
        });
    }
    devices
}

/// Discover all OP1 8k v2 interfaces of the running system.
pub fn discover() -> Vec<DeviceInfo> {
    discover_from(Path::new(DEFAULT_SYSFS_ROOT))
}

/// Find the application-mode vendor configuration interface (`0xFF01:0x02`)
/// below `sysfs_root`.
pub fn find_vendor_interface_from(sysfs_root: &Path) -> Option<DeviceInfo> {
    discover_from(sysfs_root)
        .into_iter()
        .find(|device| !device.is_bootloader && device.is_vendor_config)
}

/// Find the bootloader (ISP) interface below `sysfs_root`.
///
/// Prefers a bootloader interface that also exposes the vendor configuration
/// Feature Reports; falls back to the first bootloader interface otherwise.
pub fn find_bootloader_interface_from(sysfs_root: &Path) -> Option<DeviceInfo> {
    let devices = discover_from(sysfs_root);
    if let Some(device) = devices
        .iter()
        .find(|device| device.is_bootloader && device.is_vendor_config)
    {
        return Some(device.clone());
    }
    devices.into_iter().find(|device| device.is_bootloader)
}

/// Find the application-mode vendor configuration interface of the running
/// system.
pub fn find_vendor_interface() -> Option<DeviceInfo> {
    find_vendor_interface_from(Path::new(DEFAULT_SYSFS_ROOT))
}

/// Find the bootloader interface of the running system.
pub fn find_bootloader_interface() -> Option<DeviceInfo> {
    find_bootloader_interface_from(Path::new(DEFAULT_SYSFS_ROOT))
}

/// Extract one `KEY=VALUE` field from a sysfs `uevent` file.
fn uevent_field<'a>(uevent: &'a str, key: &str) -> Option<&'a str> {
    uevent.lines().find_map(|line| {
        let (field, value) = line.split_once('=')?;
        (field.trim() == key).then(|| value.trim())
    })
}

/// Parse `HID_ID=0003:00003367:00001978` into `(vendor_id, product_id)`.
fn parse_hid_id(raw: &str) -> Option<(u16, u16)> {
    let mut parts = raw.split(':');
    let _bus = parts.next()?;
    let vid = u16::from_str_radix(parts.next()?.trim(), 16).ok()?;
    let pid = u16::from_str_radix(parts.next()?.trim(), 16).ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((vid, pid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::test_support::{hex_to_bytes, scratch_dir};
    use crate::protocol::{BOOT_MOUSE_REPORT_DESC_HEX, COMPOSITE_REPORT_DESC_HEX};

    fn write_hidraw(root: &Path, name: &str, uevent: &str, descriptor: &[u8]) {
        let device = root.join(name).join("device");
        fs::create_dir_all(&device).expect("create fixture dirs");
        fs::write(device.join("uevent"), uevent).expect("write uevent");
        fs::write(device.join("report_descriptor"), descriptor).expect("write descriptor");
    }

    fn working_uevent() -> &'static str {
        "DRIVER=hid-generic\nHID_ID=0003:00003367:00001978\nHID_NAME=Endgame Gear OP1 8k v2\nHID_PHYS=usb-0000:18:00.0-5/input1\nHID_UNIQ=\n"
    }

    fn bootloader_uevent() -> &'static str {
        "DRIVER=hid-generic\nHID_ID=0003:00003367:00001977\nHID_NAME=Endgame Gear OP1 8k v2\nHID_PHYS=usb-0000:18:00.0-5/input1\nHID_UNIQ=\n"
    }

    fn sysfs_fixture() -> tempfile::TempDir {
        let scratch = scratch_dir("discovery");
        let root = scratch.path().join("sys").join("class").join("hidraw");
        fs::create_dir_all(&root).expect("create sysfs root");
        let boot_descriptor = hex_to_bytes(BOOT_MOUSE_REPORT_DESC_HEX);
        let composite_descriptor = hex_to_bytes(COMPOSITE_REPORT_DESC_HEX);

        write_hidraw(&root, "hidraw4", working_uevent(), &boot_descriptor);
        write_hidraw(&root, "hidraw5", working_uevent(), &composite_descriptor);
        write_hidraw(&root, "hidraw7", bootloader_uevent(), &composite_descriptor);
        // Wrong vendor ID: must be ignored.
        write_hidraw(
            &root,
            "hidraw8",
            "HID_ID=0003:00001234:00001978\nHID_NAME=Some other mouse\n",
            &composite_descriptor,
        );
        // Right vendor, unknown product ID: must be ignored.
        write_hidraw(
            &root,
            "hidraw9",
            "HID_ID=0003:00003367:00009999\nHID_NAME=Endgame Gear other\n",
            &composite_descriptor,
        );
        // Missing report descriptor: must be ignored.
        let incomplete = root.join("hidraw10").join("device");
        fs::create_dir_all(&incomplete).expect("create incomplete entry");
        fs::write(incomplete.join("uevent"), working_uevent()).expect("write uevent");
        // Missing uevent: must be ignored.
        let ueventless = root.join("hidraw11").join("device");
        fs::create_dir_all(&ueventless).expect("create ueventless entry");
        fs::write(ueventless.join("report_descriptor"), &composite_descriptor)
            .expect("write descriptor");
        // Malformed HID_ID: must be ignored.
        write_hidraw(
            &root,
            "hidraw12",
            "HID_ID=not-a-hid-id\nHID_NAME=Broken\n",
            &composite_descriptor,
        );
        // A non-directory entry inside the class directory: must be ignored.
        fs::write(root.join("uevent"), "").expect("write stray file");

        scratch
    }

    #[test]
    fn boot_mouse_descriptor_parses_without_vendor_config() {
        let descriptor = hex_to_bytes(BOOT_MOUSE_REPORT_DESC_HEX);
        let summary = parse_hid_report_descriptor(&descriptor);

        assert_eq!(summary.raw_len, 69);
        assert!(summary.uses_report_ids);
        assert_eq!(summary.primary_usage_page(), 0x0001);
        assert_eq!(summary.primary_usage(), 0x0002);
        assert_eq!(summary.collections.len(), 1);
        assert_eq!(summary.collections[0].kind, 1);
        assert!(!summary.has_vendor_config());
        assert_eq!(summary.feature_report_size(REPORT_ID_SHORT), None);

        assert_eq!(summary.input_report_size(0x01), Some(8));
        assert_eq!(summary.reports.len(), 1);
        assert_eq!(summary.reports[0].payload_bits, 56);
    }

    #[test]
    fn composite_descriptor_exposes_vendor_config_feature_reports() {
        let descriptor = hex_to_bytes(COMPOSITE_REPORT_DESC_HEX);
        let summary = parse_hid_report_descriptor(&descriptor);

        assert_eq!(summary.raw_len, 156);
        assert!(summary.uses_report_ids);
        assert_eq!(summary.primary_usage_page(), 0x0001);
        assert_eq!(summary.primary_usage(), 0x0006);
        assert_eq!(
            summary
                .collections
                .iter()
                .map(|collection| (collection.usage_page, collection.usage))
                .collect::<Vec<_>>(),
            vec![
                (0x0001, 0x0006), // Generic Desktop / Keyboard
                (0xFF01, 0x0002), // vendor configuration interface
                (0x000C, 0x0001), // Consumer
                (0xFF02, 0x0001), // vendor async events
                (0xFF02, 0x0002), // vendor extra input reports
            ]
        );
        assert!(summary.has_vendor_config());
        assert_eq!(summary.feature_report_size(0xA1), Some(64));
        assert_eq!(summary.feature_report_size(0xA0), Some(1041));
        assert_eq!(summary.input_report_size(0x02), Some(8));
        assert_eq!(summary.input_report_size(0x03), Some(8));
        assert_eq!(summary.input_report_size(0x06), Some(3));
        assert_eq!(summary.input_report_size(0x08), Some(64));
        assert_eq!(summary.output_report_size(0x02), None);

        // 63 * 8 bits + report ID for 0xA1, 65 * 128 bits + report ID for 0xA0.
        let long_report = summary
            .reports
            .iter()
            .find(|report| report.report_type == ReportType::Feature && report.report_id == 0xA0)
            .expect("0xA0 feature report");
        assert_eq!(long_report.payload_bits, 65 * 128);
        assert_eq!(long_report.total_bytes, 1041);
    }

    #[test]
    fn descriptor_without_report_ids_has_no_id_byte() {
        let descriptor = hex_to_bytes("05010902a10115002501750195088102c0");
        let summary = parse_hid_report_descriptor(&descriptor);
        assert!(!summary.uses_report_ids);
        assert_eq!(summary.reports.len(), 1);
        assert_eq!(summary.reports[0].report_id, 0);
        assert_eq!(summary.reports[0].payload_bits, 8);
        assert_eq!(summary.reports[0].total_bytes, 1);
    }

    #[test]
    fn descriptor_parser_never_panics_on_truncated_input() {
        let descriptor = hex_to_bytes(COMPOSITE_REPORT_DESC_HEX);
        for length in 0..=descriptor.len() {
            let summary = parse_hid_report_descriptor(&descriptor[..length]);
            assert_eq!(summary.raw_len, length);
        }
        // Long item header at the very end.
        assert_eq!(parse_hid_report_descriptor(&[0xFE]).raw_len, 1);
        // Long item claiming more data than available.
        assert_eq!(
            parse_hid_report_descriptor(&[0xFE, 0xFF, 0x01, 0x00]).raw_len,
            4
        );
        // A 4-byte data item that does not fit.
        assert_eq!(parse_hid_report_descriptor(&[0x27, 0x01]).raw_len, 2);
        assert_eq!(parse_hid_report_descriptor(&[]).collections, Vec::new());
    }

    #[test]
    fn discovery_reads_sysfs_fixture() {
        let scratch = sysfs_fixture();
        let root = scratch.path().join("sys").join("class").join("hidraw");
        let devices = discover_from(&root);

        assert_eq!(devices.len(), 3);
        assert_eq!(
            devices
                .iter()
                .map(|device| device.devnode.clone())
                .collect::<Vec<_>>(),
            vec![
                PathBuf::from("/dev/hidraw4"),
                PathBuf::from("/dev/hidraw5"),
                PathBuf::from("/dev/hidraw7"),
            ]
        );
        assert_eq!(devices[0].vid, 0x3367);
        assert_eq!(devices[0].pid, 0x1978);
        assert_eq!(devices[0].product_name, "Endgame Gear OP1 8k v2");
        assert_eq!(devices[0].report_descriptor_len, 69);
        assert!(!devices[0].is_vendor_config);
        assert!(!devices[0].is_bootloader);
        assert_eq!(
            devices[0].sysfs_path,
            root.join("hidraw4").canonicalize().expect("canonicalize")
        );
        assert_eq!(devices[0].display_name(), "Endgame Gear OP1 8k v2");

        assert_eq!(devices[1].report_descriptor_len, 156);
        assert!(devices[1].is_vendor_config);
        assert!(!devices[1].is_bootloader);

        assert_eq!(devices[2].pid, 0x1977);
        assert!(devices[2].is_bootloader);
        assert!(devices[2].is_vendor_config);
        assert!(!devices[2].is_working_mode());
    }

    #[test]
    fn discovery_of_missing_root_is_empty() {
        let scratch = scratch_dir("missing-root");
        let devices = discover_from(&scratch.path().join("does-not-exist"));
        assert!(devices.is_empty());
    }

    #[test]
    fn find_helpers_pick_the_right_interface() {
        let scratch = sysfs_fixture();
        let root = scratch.path().join("sys").join("class").join("hidraw");

        let vendor = find_vendor_interface_from(&root).expect("vendor config interface");
        assert_eq!(vendor.devnode, PathBuf::from("/dev/hidraw5"));
        assert!(!vendor.is_bootloader);

        let bootloader = find_bootloader_interface_from(&root).expect("bootloader interface");
        assert_eq!(bootloader.devnode, PathBuf::from("/dev/hidraw7"));
        assert!(bootloader.is_bootloader);

        let scratch = scratch_dir("find-none");
        let empty_root = scratch.path().join("empty");
        fs::create_dir_all(&empty_root).expect("create empty root");
        assert!(find_vendor_interface_from(&empty_root).is_none());
        assert!(find_bootloader_interface_from(&empty_root).is_none());
        assert!(find_vendor_interface_from(&root.join("does-not-exist")).is_none());
    }

    #[test]
    fn find_bootloader_falls_back_to_non_vendor_interface() {
        let scratch = scratch_dir("bootloader-fallback");
        let root = scratch.path().join("hidraw");
        fs::create_dir_all(&root).expect("create root");
        let boot_descriptor = hex_to_bytes(BOOT_MOUSE_REPORT_DESC_HEX);
        write_hidraw(&root, "hidraw3", bootloader_uevent(), &boot_descriptor);

        let bootloader = find_bootloader_interface_from(&root).expect("bootloader interface");
        assert_eq!(bootloader.devnode, PathBuf::from("/dev/hidraw3"));
        assert!(!bootloader.is_vendor_config);
    }

    #[test]
    fn hid_id_parser_accepts_padded_hex_and_rejects_garbage() {
        assert_eq!(
            parse_hid_id("0003:00003367:00001978"),
            Some((0x3367, 0x1978))
        );
        assert_eq!(parse_hid_id("0003:3367:1978"), Some((0x3367, 0x1978)));
        assert_eq!(parse_hid_id("0003:00003367"), None);
        assert_eq!(parse_hid_id("0003:00003367:00001978:extra"), None);
        assert_eq!(parse_hid_id("0003:zzzz:00001978"), None);
        assert_eq!(parse_hid_id(""), None);
    }

    #[test]
    fn uevent_field_lookup() {
        let uevent = "HID_ID=0003:00003367:00001978\nHID_NAME=Endgame Gear OP1 8k v2\n";
        assert_eq!(
            uevent_field(uevent, "HID_ID"),
            Some("0003:00003367:00001978")
        );
        assert_eq!(
            uevent_field(uevent, "HID_NAME"),
            Some("Endgame Gear OP1 8k v2")
        );
        assert_eq!(uevent_field(uevent, "HID_PHYS"), None);
    }

    #[test]
    fn empty_product_name_uses_fallback() {
        let info = DeviceInfo {
            devnode: PathBuf::from("/dev/hidraw5"),
            sysfs_path: PathBuf::from("/sys/devices/fake"),
            vid: VENDOR_ID,
            pid: PRODUCT_ID,
            product_name: String::new(),
            report_descriptor_len: 156,
            is_vendor_config: true,
            is_bootloader: false,
        };
        assert_eq!(info.display_name(), FALLBACK_PRODUCT_NAME);
        assert!(info.is_working_mode());
    }
}
