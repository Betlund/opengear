//! Wire encoders, decoders and command/response framing for the OP1 8k v2.

use super::buttons::debounce_from_wire;
use super::constants::*;
use super::model::{
    ButtonBinding, CpiStage, DownshiftMode, MouseConfig, ProtocolError, SmoothingMode,
};

/// Firmware version info returned by `CMD_GET_FW_VERSION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FwVersionInfo {
    /// Raw 16-bit BCD-ish version read from response bytes `[17..19]`.
    pub raw_bcd: u16,
    /// Formatted version, e.g. `V1.10`.
    pub version: String,
    /// Raw 14-byte info payload including the version field.
    pub info: [u8; 14],
}

impl FwVersionInfo {
    pub fn display(&self) -> &str {
        &self.version
    }
}

/// A configuration read back from the device: decoded settings plus the raw
/// 1024-byte payload used for safe read-modify-write updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigReadback {
    pub config: MouseConfig,
    pub payload: [u8; CONFIG_PAYLOAD_SIZE],
}

/// Asynchronous hardware event delivered on input report `0x03`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceEvent {
    /// Hardware CPI button switched the active stage; value is `0..=3`.
    CpiStage(u8),
    /// Hardware polling-rate button switched the rate; value is in Hz.
    PollingRate(u32),
    /// Raw diagnostic value event (`0xB4`).
    Diagnostic(u8),
    /// Forward-compatible unknown event.
    Unknown { code: u8, value: u8 },
}

impl DeviceEvent {
    pub fn description(&self) -> String {
        match self {
            Self::CpiStage(stage) => format!("Hardware switched active CPI stage to {}", stage + 1),
            Self::PollingRate(hz) => format!("Hardware switched polling rate to {hz} Hz"),
            Self::Diagnostic(value) => format!("Diagnostic value event: {value}"),
            Self::Unknown { code, value } => {
                format!("Unknown hardware event code=0x{code:02x} value=0x{value:02x}")
            }
        }
    }
}

/// Format a BCD-ish 16-bit firmware version exactly like the official tool.
///
/// The tool turns the raw value into a hexadecimal string, then parses that
/// string as a decimal number and divides by 100: `0x0110 -> "110" -> V1.10`.
pub fn format_bcd_version(raw: u16) -> String {
    let hex_digits = format!("{raw:x}");
    match hex_digits.parse::<u32>() {
        Ok(value) => format!("V{:.2}", value as f64 / 100.0),
        Err(_) => format!("0x{raw:04X}"),
    }
}

/// Build the 64-byte `0xA1` feature report for a short command.
pub fn build_short_command(cmd: u8) -> [u8; REPORT_SIZE_SHORT] {
    let mut buf = [0u8; REPORT_SIZE_SHORT];
    buf[0] = REPORT_ID_SHORT;
    buf[1] = cmd;
    buf
}

/// Build the 64-byte `GET_FW_VERSION` request.
pub fn build_get_version_request() -> [u8; REPORT_SIZE_SHORT] {
    build_short_command(CMD_GET_FW_VERSION)
}

/// Build the 64-byte `READ_CONFIG` request (followed by a 1041-byte GET).
pub fn build_read_config_request() -> [u8; REPORT_SIZE_SHORT] {
    build_short_command(CMD_READ_CONFIG)
}

/// Build the 64-byte `FACTORY_RESET` request.
pub fn build_factory_reset_request() -> [u8; REPORT_SIZE_SHORT] {
    build_short_command(CMD_FACTORY_RESET)
}

/// Build the 1041-byte `WRITE_CONFIG` feature report around a 1024-byte payload.
pub fn build_write_config_report(payload: &[u8; CONFIG_PAYLOAD_SIZE]) -> [u8; REPORT_SIZE_LONG] {
    let mut buf = [0u8; REPORT_SIZE_LONG];
    buf[0] = REPORT_ID_LONG;
    buf[1] = CMD_WRITE_CONFIG;
    buf[LONG_HEADER_SIZE..LONG_HEADER_SIZE + CONFIG_PAYLOAD_SIZE].copy_from_slice(payload);
    buf
}

/// Decode the 1024-byte configuration payload into the user-facing model.
pub fn decode_config_payload(payload: &[u8]) -> Result<MouseConfig, ProtocolError> {
    if payload.len() != CONFIG_PAYLOAD_SIZE {
        return Err(ProtocolError::Malformed(format!(
            "expected {CONFIG_PAYLOAD_SIZE}-byte configuration payload, got {}",
            payload.len()
        )));
    }

    let polling_code = payload[OFF_POLLING_RATE];
    let polling_hz = polling_code_to_hz(polling_code).ok_or_else(|| {
        ProtocolError::UnknownWireValue(format!("polling rate wire code 0x{polling_code:02x}"))
    })?;

    let flags = payload[OFF_SENSOR_FLAGS];
    let tuning = payload[OFF_TUNING_BITS];
    let smoothing = SmoothingMode::from_wire_bits(tuning)?;
    let cpi_downshift = DownshiftMode::from_wire_bits(tuning >> 2)?;

    let angle_raw = payload[OFF_SENSOR_ANGLE] as i8;
    // The official tool treats -128 as "unset" and reads it back as 0.
    let sensor_angle_deg = if angle_raw < SENSOR_ANGLE_MIN {
        0
    } else {
        angle_raw
    };

    let mut cpi_stages = [CpiStage::symmetric(400); CPI_STAGE_COUNT];
    for (idx, stage) in cpi_stages.iter_mut().enumerate() {
        let off = OFF_CPI_STAGES + idx * CPI_STAGE_STRIDE;
        let split = payload[off] != 0;
        let x = u16::from_le_bytes([payload[off + 1], payload[off + 2]]);
        let y = u16::from_le_bytes([payload[off + 3], payload[off + 4]]);
        *stage = if y != x || split {
            CpiStage::split(x, y)
        } else {
            CpiStage::symmetric(x)
        };
    }

    let mut buttons: [ButtonBinding; BUTTON_SLOT_COUNT] =
        std::array::from_fn(|_| ButtonBinding::default());
    for (idx, button) in buttons.iter_mut().enumerate() {
        let off = OFF_BUTTONS + idx * BUTTON_SLOT_STRIDE;
        let action_type = payload[off];
        let param = payload[off + 1];
        let value_x = u16::from_le_bytes([payload[off + 2], payload[off + 3]]);
        let value_y = u16::from_le_bytes([payload[off + 4], payload[off + 5]]);
        *button = ButtonBinding {
            action: super::buttons::absorb_wire_action(action_type, param, value_x, value_y),
            debounce: debounce_from_wire(payload[off + 6]),
        };
    }

    Ok(MouseConfig {
        polling_hz,
        slamclick_filter: flags & FLAG_SLAMCLICK_FILTER != 0,
        force_max_fps: flags & FLAG_FORCE_MAX_FPS != 0,
        led_on_liftoff: payload[OFF_LED_ON_LIFTOFF] == 1,
        lod: payload[OFF_LOD],
        angle_snapping: payload[OFF_ANGLE_SNAPPING] == 1,
        smoothing,
        cpi_downshift,
        motion_sync: payload[OFF_MOTION_SYNC] == 1,
        active_cpi_stage: payload[OFF_ACTIVE_CPI_STAGE],
        cpi_stage_count: payload[OFF_CPI_STAGE_COUNT],
        cpi_stages,
        buttons,
        glass_mode: payload[OFF_GLASS_MODE] == 1,
        sensor_angle_deg,
        motion_jitter_filter: payload[OFF_MOTION_JITTER] == 1,
        mcf_unlock: payload[OFF_MCF_UNLOCK] == 1,
    })
}

/// Patch the configuration payload in place with the settings from `config`.
///
/// Reserved/undocumented bytes from `base` are preserved verbatim. The caller
/// must pass the payload freshly read from the device (or a previously saved
/// snapshot) so that unknown/forward-compatible fields survive.
pub fn patch_payload(
    base: &[u8],
    config: &MouseConfig,
) -> Result<[u8; CONFIG_PAYLOAD_SIZE], ProtocolError> {
    if base.len() != CONFIG_PAYLOAD_SIZE {
        return Err(ProtocolError::Malformed(format!(
            "base payload must be {CONFIG_PAYLOAD_SIZE} bytes, got {}",
            base.len()
        )));
    }
    let normalized = config.normalized()?;
    let mut buf = [0u8; CONFIG_PAYLOAD_SIZE];
    buf.copy_from_slice(base);

    buf[OFF_POLLING_RATE] = polling_hz_to_code(normalized.polling_hz)
        .ok_or_else(|| ProtocolError::invalid("unsupported polling rate"))?;

    let mut flags = 0u8;
    if normalized.slamclick_filter {
        flags |= FLAG_SLAMCLICK_FILTER;
    }
    if normalized.force_max_fps {
        flags |= FLAG_FORCE_MAX_FPS;
    }
    buf[OFF_SENSOR_FLAGS] = flags;
    buf[OFF_LED_ON_LIFTOFF] = u8::from(normalized.led_on_liftoff);
    buf[OFF_LOD] = normalized.lod;
    buf[OFF_ANGLE_SNAPPING] = u8::from(normalized.angle_snapping);
    buf[OFF_TUNING_BITS] =
        (normalized.cpi_downshift.wire_bits() << 2) | normalized.smoothing.wire_bits();
    buf[OFF_MOTION_SYNC] = u8::from(normalized.motion_sync);
    buf[OFF_ACTIVE_CPI_STAGE] = normalized.active_cpi_stage;
    buf[OFF_CPI_STAGE_COUNT] = normalized.cpi_stage_count;

    for (idx, stage) in normalized.cpi_stages.iter().enumerate() {
        let off = OFF_CPI_STAGES + idx * CPI_STAGE_STRIDE;
        let split = u8::from(stage.is_split());
        let y = stage.effective_y();
        buf[off] = split;
        buf[off + 1..off + 3].copy_from_slice(&stage.cpi_x.to_le_bytes());
        buf[off + 3..off + 5].copy_from_slice(&y.to_le_bytes());
    }

    for (idx, button) in normalized.buttons.iter().enumerate() {
        let off = OFF_BUTTONS + idx * BUTTON_SLOT_STRIDE;
        let (action_type, param, value_x, value_y) = button.action.to_wire();
        buf[off] = action_type;
        buf[off + 1] = param;
        buf[off + 2..off + 4].copy_from_slice(&value_x.to_le_bytes());
        buf[off + 4..off + 6].copy_from_slice(&value_y.to_le_bytes());
        buf[off + 6] = button.debounce.wire_byte();
    }

    buf[OFF_GLASS_MODE] = u8::from(normalized.glass_mode);
    buf[OFF_SENSOR_ANGLE] = normalized.sensor_angle_deg as u8;
    buf[OFF_MOTION_JITTER] = u8::from(normalized.motion_jitter_filter);
    buf[OFF_MCF_UNLOCK] = u8::from(normalized.mcf_unlock);
    Ok(buf)
}

/// The factory-default 1024-byte payload (reverse engineered from `0x413db0`).
pub fn default_payload() -> [u8; CONFIG_PAYLOAD_SIZE] {
    patch_payload(&[0u8; CONFIG_PAYLOAD_SIZE], &MouseConfig::default())
        .expect("factory default configuration must be valid")
}

/// Validate the first two bytes of a 64-byte response and return the status.
pub fn parse_short_status(report: &[u8]) -> Result<u8, ProtocolError> {
    if report.len() != REPORT_SIZE_SHORT {
        return Err(ProtocolError::Malformed(format!(
            "expected a {REPORT_SIZE_SHORT}-byte 0x{REPORT_ID_SHORT:02X} report, got {} bytes",
            report.len()
        )));
    }
    if report[0] != REPORT_ID_SHORT {
        return Err(ProtocolError::UnexpectedReport(format!(
            "expected report ID 0xA1, got 0x{:02X}",
            report[0]
        )));
    }
    Ok(report[1])
}

/// Parse a `GET_FW_VERSION` response.
pub fn parse_get_version_response(report: &[u8]) -> Result<FwVersionInfo, ProtocolError> {
    let status = parse_short_status(report)?;
    if status != STATUS_OK {
        return Err(ProtocolError::DeviceStatus(status));
    }
    let mut info = [0u8; 14];
    info.copy_from_slice(&report[16..30]);
    let raw_bcd = u16::from_le_bytes([report[17], report[18]]);
    Ok(FwVersionInfo {
        raw_bcd,
        version: format_bcd_version(raw_bcd),
        info,
    })
}

/// Parse a 1041-byte `READ_CONFIG` response into settings + raw payload.
/// Parse the long configuration read-back response.
///
/// On Linux the firmware returns the configuration framed as report ID `0xA1`
/// (the official Windows tool requests `0xA0`, but the Windows HID wrapper
/// rewrites the report-ID byte, hiding the discrepancy). The simulator and
/// tests use the documented `0xA0` framing. Both are accepted here.
///
/// The response buffer may be slightly shorter than the full 1041-byte report
/// (the last reserved padding bytes are not needed); missing payload bytes are
/// treated as zero, which matches the factory padding.
pub fn parse_read_config_response(report: &[u8]) -> Result<ConfigReadback, ProtocolError> {
    if report.len() < LONG_HEADER_SIZE + 16 {
        return Err(ProtocolError::Malformed(format!(
            "expected at least {} bytes for a long report, got {}",
            LONG_HEADER_SIZE + 16,
            report.len()
        )));
    }
    if report[0] != REPORT_ID_LONG && report[0] != REPORT_ID_SHORT {
        return Err(ProtocolError::UnexpectedReport(format!(
            "expected report ID 0xA0 or 0xA1, got 0x{:02X}",
            report[0]
        )));
    }
    if report[1] != STATUS_OK {
        return Err(ProtocolError::DeviceStatus(report[1]));
    }
    let mut payload = [0u8; CONFIG_PAYLOAD_SIZE];
    let available = (report.len().saturating_sub(LONG_HEADER_SIZE)).min(CONFIG_PAYLOAD_SIZE);
    payload[..available].copy_from_slice(&report[LONG_HEADER_SIZE..LONG_HEADER_SIZE + available]);
    let config = decode_config_payload(&payload)?;
    Ok(ConfigReadback { config, payload })
}

/// Parse an 8-byte asynchronous hardware event report.
pub fn parse_event_report(report: &[u8]) -> Result<DeviceEvent, ProtocolError> {
    if report.len() < 3 {
        return Err(ProtocolError::Malformed(format!(
            "expected at least 3 bytes of event data, got {}",
            report.len()
        )));
    }
    // Linux hidraw delivers numbered input reports with the report ID in byte 0,
    // matching the Windows tool's hid_read() buffer. Accept a stripped report ID
    // as well so the decoder is robust to other transports.
    let (code, value) = if report[0] == REPORT_ID_EVENT {
        (report[1], report[2])
    } else {
        (report[0], report[1])
    };
    Ok(match code {
        EVENT_CPI_STAGE => DeviceEvent::CpiStage(value),
        EVENT_POLLING_RATE => match polling_event_to_hz(value) {
            Some(hz) => DeviceEvent::PollingRate(hz),
            None => DeviceEvent::Unknown { code, value },
        },
        EVENT_DIAG_VALUE => DeviceEvent::Diagnostic(value),
        _ => DeviceEvent::Unknown { code, value },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Factory default payload captured from the reference implementation.
    const DEFAULT_PAYLOAD_HEX: &str = include_str!("../../tests/fixtures/default_payload.hex");

    fn reference_payload() -> [u8; CONFIG_PAYLOAD_SIZE] {
        let hex = DEFAULT_PAYLOAD_HEX.trim();
        assert_eq!(hex.len(), CONFIG_PAYLOAD_SIZE * 2);
        let mut out = [0u8; CONFIG_PAYLOAD_SIZE];
        for (idx, chunk) in hex.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            let s = std::str::from_utf8(chunk).unwrap();
            out[idx] = u8::from_str_radix(s, 16).unwrap();
        }
        out
    }

    #[test]
    fn default_payload_matches_reference() {
        assert_eq!(default_payload(), reference_payload());
    }

    #[test]
    fn default_config_round_trips() {
        let decoded = decode_config_payload(&reference_payload()).unwrap();
        assert_eq!(decoded, MouseConfig::default());
    }

    #[test]
    fn patch_preserves_reserved_regions() {
        let mut base = [0xA5u8; CONFIG_PAYLOAD_SIZE];
        // Put the reference payload in, then poison every reserved byte.
        base.copy_from_slice(&reference_payload());
        for b in &mut base[OFF_RESERVED_01_04..OFF_RESERVED_01_04 + 4] {
            *b = 0x11;
        }
        base[OFF_RESERVED_07] = 0x22;
        for b in &mut base[OFF_RESERVED_0F_22..OFF_RESERVED_0F_22 + 20] {
            *b = 0x33;
        }
        for b in &mut base[OFF_PADDING_TAIL..] {
            *b = 0x44;
        }
        let patched = patch_payload(&base, &MouseConfig::default()).unwrap();
        assert_eq!(patched, base);

        let mut modified = MouseConfig::default();
        modified.polling_hz = 1000;
        let patched = patch_payload(&base, &modified).unwrap();
        assert_eq!(
            &patched[OFF_RESERVED_01_04..OFF_RESERVED_01_04 + 4],
            &[0x11; 4]
        );
        assert_eq!(patched[OFF_RESERVED_07], 0x22);
        assert_eq!(
            &patched[OFF_RESERVED_0F_22..OFF_RESERVED_0F_22 + 20],
            &[0x33; 20]
        );
        assert_eq!(&patched[OFF_PADDING_TAIL..], &base[OFF_PADDING_TAIL..]);
        assert_eq!(patched[OFF_POLLING_RATE], 0x08);
    }

    #[test]
    fn custom_config_round_trips() {
        let mut cfg = MouseConfig::default();
        cfg.polling_hz = 4000;
        cfg.lod = 7;
        cfg.smoothing = SmoothingMode::RippleOn;
        cfg.cpi_downshift = DownshiftMode::ForceOff;
        cfg.angle_snapping = true;
        cfg.motion_sync = true;
        cfg.sensor_angle_deg = -7;
        cfg.cpi_stage_count = 3;
        cfg.active_cpi_stage = 2;
        cfg.cpi_stages = [
            CpiStage::split(400, 450),
            CpiStage::symmetric(800),
            CpiStage::symmetric(1600),
            CpiStage::symmetric(3200),
        ];
        cfg.buttons[0].action = ButtonActionForTest::keyboard(1 | 2, 0x04);
        cfg.buttons[2].action = super::super::model::ButtonAction::FixedCpi { x: 1200, y: 900 };
        cfg.buttons[7].debounce = super::super::model::Debounce::Ms(25);
        let patched = patch_payload(&reference_payload(), &cfg).unwrap();
        let decoded = decode_config_payload(&patched).unwrap();
        assert_eq!(decoded, cfg.normalized().unwrap());
    }

    /// Tiny helper to avoid importing ButtonAction at module level twice.
    struct ButtonActionForTest;
    impl ButtonActionForTest {
        fn keyboard(mods: u8, key: u8) -> super::super::model::ButtonAction {
            super::super::model::ButtonAction::Keyboard {
                modifiers: mods,
                key,
            }
        }
    }

    #[test]
    fn version_response() {
        let mut report = [0u8; REPORT_SIZE_SHORT];
        report[0] = REPORT_ID_SHORT;
        report[1] = STATUS_OK;
        report[17] = 0x10;
        report[18] = 0x01;
        let info = parse_get_version_response(&report).unwrap();
        assert_eq!(info.raw_bcd, 0x0110);
        assert_eq!(info.version, "V1.10");
    }

    #[test]
    fn version_formatting() {
        assert_eq!(format_bcd_version(0x0110), "V1.10");
        assert_eq!(format_bcd_version(0x0111), "V1.11");
        assert_eq!(format_bcd_version(0x0200), "V2.00");
        assert_eq!(format_bcd_version(0x9999), "V99.99");
        assert_eq!(format_bcd_version(0x01AB), "0x01AB");
    }

    #[test]
    fn read_config_response() {
        let mut report = build_write_config_report(&reference_payload());
        report[1] = STATUS_OK; // READ_CONFIG response status
        let readback = parse_read_config_response(&report).unwrap();
        assert_eq!(readback.payload, reference_payload());
        assert_eq!(readback.config, MouseConfig::default());
    }

    #[test]
    fn write_report_layout() {
        let payload = reference_payload();
        let report = build_write_config_report(&payload);
        assert_eq!(report.len(), REPORT_SIZE_LONG);
        assert_eq!(report[0], REPORT_ID_LONG);
        assert_eq!(report[1], CMD_WRITE_CONFIG);
        assert_eq!(report[2..16], [0u8; 14]);
        assert_eq!(report[16..1040], payload[..]);
        assert_eq!(report[1040], 0);
    }

    #[test]
    fn short_commands() {
        for (cmd, request) in [
            (CMD_GET_FW_VERSION, build_get_version_request()),
            (CMD_READ_CONFIG, build_read_config_request()),
            (CMD_FACTORY_RESET, build_factory_reset_request()),
        ] {
            assert_eq!(request.len(), REPORT_SIZE_SHORT);
            assert_eq!(request[0], REPORT_ID_SHORT);
            assert_eq!(request[1], cmd);
            assert!(request[2..].iter().all(|b| *b == 0));
        }
    }

    #[test]
    fn events() {
        // Kernel framing: report ID 0x03 followed by event code and value.
        assert_eq!(
            parse_event_report(&[0x03, 0x02, 0x02, 0, 0, 0, 0, 0]).unwrap(),
            DeviceEvent::CpiStage(2)
        );
        assert_eq!(
            parse_event_report(&[0x03, 0x06, 0x02, 0, 0, 0, 0, 0]).unwrap(),
            DeviceEvent::PollingRate(4000)
        );
        assert_eq!(
            parse_event_report(&[0x03, 0xB4, 0x2A, 0, 0, 0, 0, 0]).unwrap(),
            DeviceEvent::Diagnostic(0x2A)
        );
        assert_eq!(
            parse_event_report(&[0x03, 0xEE, 0x01, 0, 0, 0, 0, 0]).unwrap(),
            DeviceEvent::Unknown {
                code: 0xEE,
                value: 0x01
            }
        );
        // Stripped-report-ID framing must decode identically.
        assert_eq!(
            parse_event_report(&[0x06, 0x02, 0, 0, 0, 0, 0, 0]).unwrap(),
            DeviceEvent::PollingRate(4000)
        );
    }

    #[test]
    fn malformed_reports_are_rejected() {
        assert!(parse_short_status(&[0u8; 10]).is_err());
        assert!(parse_read_config_response(&[0u8; 10]).is_err());
        assert!(decode_config_payload(&[0u8; 12]).is_err());
    }
}
