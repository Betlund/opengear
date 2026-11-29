//! Data model for the mouse configuration.
//!
//! The model intentionally contains only user-facing settings. Reserved bytes
//! from the device's 1024-byte configuration payload are never stored in a
//! profile; they are preserved by [`crate::protocol::codec::patch_payload`]
//! when a profile is applied to the device (read-modify-write).

use serde::{Deserialize, Serialize};

use super::buttons::{absorb_wire_action, default_buttons};
use super::constants::*;

/// Errors produced by protocol encode/decode/validation code.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("unexpected report: {0}")]
    UnexpectedReport(String),
    #[error("device reported status 0x{0:02x}")]
    DeviceStatus(u8),
    #[error("unknown value on the wire: {0}")]
    UnknownWireValue(String),
    #[error("malformed report: {0}")]
    Malformed(String),
}

impl ProtocolError {
    pub(crate) fn invalid(msg: impl Into<String>) -> Self {
        Self::InvalidConfig(msg.into())
    }
}

/// Noise smoothing ("ripple control") tuning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SmoothingMode {
    /// Ripple control off, the recommended default.
    #[default]
    RippleOff,
    /// Ripple control on.
    RippleOn,
    /// Force off.
    ForceOff,
}

impl SmoothingMode {
    pub const fn wire_bits(self) -> u8 {
        match self {
            Self::RippleOff => 0b00,
            Self::RippleOn => 0b01,
            Self::ForceOff => 0b10,
        }
    }

    pub fn from_wire_bits(bits: u8) -> Result<Self, ProtocolError> {
        match bits & 0b11 {
            0b00 => Ok(Self::RippleOff),
            0b01 => Ok(Self::RippleOn),
            0b10 => Ok(Self::ForceOff),
            other => Err(ProtocolError::UnknownWireValue(format!(
                "smoothing tuning code {other}"
            ))),
        }
    }
}

/// CPI downshift tuning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DownshiftMode {
    /// Firmware default (PixArt origin CPI downshift enabled).
    #[default]
    Default,
    /// Medium timer only.
    Medium,
    /// Force off (disables downshift and jitter filtering).
    ForceOff,
    /// Light timer only.
    Light,
}

impl DownshiftMode {
    pub const fn wire_bits(self) -> u8 {
        match self {
            Self::Default => 0b00,
            Self::Medium => 0b01,
            Self::ForceOff => 0b10,
            Self::Light => 0b11,
        }
    }

    pub fn from_wire_bits(bits: u8) -> Result<Self, ProtocolError> {
        match bits & 0b11 {
            0b00 => Ok(Self::Default),
            0b01 => Ok(Self::Medium),
            0b10 => Ok(Self::ForceOff),
            0b11 => Ok(Self::Light),
            other => Err(ProtocolError::UnknownWireValue(format!(
                "cpi downshift code {other}"
            ))),
        }
    }
}

/// One of the four CPI stages.
///
/// `cpi_y` is `None` when X and Y share the same value (the UI's "split X/Y"
/// toggle is off). The firmware derives its split-XY flag from `x != y`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpiStage {
    pub cpi_x: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpi_y: Option<u16>,
}

impl CpiStage {
    pub const fn symmetric(cpi: u16) -> Self {
        Self {
            cpi_x: cpi,
            cpi_y: None,
        }
    }

    pub const fn split(cpi_x: u16, cpi_y: u16) -> Self {
        Self {
            cpi_x,
            cpi_y: Some(cpi_y),
        }
    }

    /// Y value as shown in the UI (falls back to X).
    pub const fn effective_y(self) -> u16 {
        match self.cpi_y {
            Some(y) => y,
            None => self.cpi_x,
        }
    }

    pub const fn is_split(self) -> bool {
        match self.cpi_y {
            Some(y) => y != self.cpi_x,
            None => false,
        }
    }

    pub fn normalized(self) -> Self {
        let x = quantize_cpi(self.cpi_x);
        match self.cpi_y {
            None => Self::symmetric(x),
            Some(y) => {
                let y = quantize_cpi(y);
                if y == x {
                    Self::symmetric(x)
                } else {
                    Self::split(x, y)
                }
            }
        }
    }
}

/// Quantize a CPI value exactly like the official configuration tool.
///
/// * Values are clamped into `10..=30000`.
/// * `10..=10000` is rounded to the nearest 10.
/// * Above 10000 it is rounded to the nearest 50.
pub fn quantize_cpi(value: u16) -> u16 {
    if value <= CPI_MIN {
        return CPI_MIN;
    }
    if value >= CPI_MAX {
        return CPI_MAX;
    }
    let step = if value <= CPI_HIGH_THRESHOLD {
        CPI_STEP_LOW
    } else {
        CPI_STEP_HIGH
    };
    let units = value / step;
    let rem = value % step;
    let rounded = if rem * 2 >= step { units + 1 } else { units };
    (rounded * step).clamp(CPI_MIN, CPI_MAX)
}

/// Key modifiers for keyboard-key button bindings (HID boot keyboard bitmap).
pub mod modifiers {
    pub const CTRL: u8 = 0x01;
    pub const SHIFT: u8 = 0x02;
    pub const ALT: u8 = 0x04;
    pub const WIN: u8 = 0x08;

    /// Human readable `ctrl+shift+...` prefix (ASCII, used in tooltips/logs).
    pub fn describe(mask: u8) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if mask & CTRL != 0 {
            parts.push("ctrl");
        }
        if mask & SHIFT != 0 {
            parts.push("shift");
        }
        if mask & ALT != 0 {
            parts.push("alt");
        }
        if mask & WIN != 0 {
            parts.push("win");
        }
        parts.join("+")
    }
}

/// A remappable button action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ButtonAction {
    LeftClick,
    RightClick,
    MiddleClick,
    Forward,
    Back,
    ScrollUp,
    ScrollDown,
    /// Cycle through the enabled CPI stages.
    CpiLoop,
    /// Lock the sensor to a fixed CPI for as long as the button is held.
    FixedCpi {
        x: u16,
        y: u16,
    },
    PlayPause,
    Next,
    Previous,
    Mute,
    VolumeUp,
    VolumeDown,
    Browser,
    Explorer,
    /// Arbitrary HID keyboard key with optional modifiers.
    Keyboard {
        #[serde(default)]
        modifiers: u8,
        key: u8,
    },
    /// Send no event at all.
    Disabled,
    /// Unknown or unrepresentable binding read from the device; preserved
    /// verbatim so that writing an unrelated setting does not destroy it.
    Raw {
        action_type: u8,
        param: u8,
        value_x: u16,
        value_y: u16,
    },
}

impl ButtonAction {
    /// Stable identifier used by the UI action picker.
    pub fn catalog_id(&self) -> String {
        match self {
            Self::LeftClick => "left_click".into(),
            Self::RightClick => "right_click".into(),
            Self::MiddleClick => "middle_click".into(),
            Self::Forward => "forward".into(),
            Self::Back => "back".into(),
            Self::ScrollUp => "scroll_up".into(),
            Self::ScrollDown => "scroll_down".into(),
            Self::CpiLoop => "cpi_loop".into(),
            Self::FixedCpi { x, y } => format!("fixed_cpi:{x}:{y}"),
            Self::PlayPause => "play_pause".into(),
            Self::Next => "next".into(),
            Self::Previous => "previous".into(),
            Self::Mute => "mute".into(),
            Self::VolumeUp => "volume_up".into(),
            Self::VolumeDown => "volume_down".into(),
            Self::Browser => "browser".into(),
            Self::Explorer => "explorer".into(),
            Self::Keyboard { modifiers, key } => format!("keyboard:{modifiers}:{key}"),
            Self::Disabled => "disabled".into(),
            Self::Raw { action_type, .. } => format!("raw:{action_type}"),
        }
    }

    /// Convert to the raw `(action_type, param, value_x, value_y)` wire tuple.
    pub fn to_wire(&self) -> (u8, u8, u16, u16) {
        match self {
            Self::LeftClick => (0x00, 0x01, 0, 0),
            Self::RightClick => (0x00, 0x02, 0, 0),
            Self::MiddleClick => (0x00, 0x04, 0, 0),
            Self::Forward => (0x00, 0x10, 0, 0),
            Self::Back => (0x00, 0x08, 0, 0),
            Self::ScrollUp => (0x01, 0x01, 0, 0),
            Self::ScrollDown => (0x01, 0xFF, 0, 0),
            Self::CpiLoop => (0x09, 0xF1, 0, 0),
            Self::FixedCpi { x, y } => (0x0C, 0x00, quantize_cpi(*x), quantize_cpi(*y)),
            Self::PlayPause => (0x20, 0xCD, 0, 0),
            Self::Next => (0x20, 0xB5, 0, 0),
            Self::Previous => (0x20, 0xB6, 0, 0),
            Self::Mute => (0x20, 0xE2, 0, 0),
            Self::VolumeUp => (0x20, 0xE9, 0, 0),
            Self::VolumeDown => (0x20, 0xEA, 0, 0),
            Self::Browser => (0x18, 0x96, 1, 0),
            Self::Explorer => (0x18, 0x94, 1, 0),
            Self::Keyboard { modifiers, key } => (0x02, *modifiers, *key as u16, 0),
            Self::Disabled => (0xFF, 0x00, 0, 0),
            Self::Raw {
                action_type,
                param,
                value_x,
                value_y,
            } => (*action_type, *param, *value_x, *value_y),
        }
    }

    /// Rebuild an action from raw wire bytes, preserving unknown combinations.
    pub fn from_wire(action_type: u8, param: u8, value_x: u16, value_y: u16) -> Self {
        absorb_wire_action(action_type, param, value_x, value_y)
    }

    /// Short human readable rendering for tooltips and CLI output.
    pub fn describe(&self) -> String {
        match self {
            Self::Keyboard { modifiers, key } => {
                let prefix = modifiers::describe(*modifiers);
                let key_name = super::buttons::hid_key_name(*key)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("0x{key:02x}"));
                if prefix.is_empty() {
                    format!("key:{key_name}")
                } else {
                    format!("key:{prefix}+{key_name}")
                }
            }
            Self::FixedCpi { x, y } => {
                if x == y {
                    format!("fixed_cpi:{x}")
                } else {
                    format!("fixed_cpi:{x}x{y}")
                }
            }
            Self::Raw {
                action_type,
                param,
                value_x,
                value_y,
            } => {
                format!("raw(type=0x{action_type:02x},param=0x{param:02x},x={value_x},y={value_y})")
            }
            other => other.catalog_id(),
        }
    }
}

/// Debounce time or optical switch (SPDT) mode of a button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Debounce {
    /// Multiclick filter time in milliseconds (`0..=25`).
    Ms(u8),
    /// GX Speed mode (SPDT optical switch, left/right slots only).
    GxSpeed,
    /// GX Safe mode (SPDT optical switch, left/right slots only).
    GxSafe,
}

impl Debounce {
    pub const DEFAULT_MS: u8 = 8;

    pub const fn wire_byte(self) -> u8 {
        match self {
            Self::Ms(ms) => ms,
            Self::GxSpeed => SPDT_GX_SPEED,
            Self::GxSafe => SPDT_GX_SAFE,
        }
    }

    pub fn from_wire_byte(byte: u8) -> Result<Self, ProtocolError> {
        match byte {
            SPDT_GX_SPEED => Ok(Self::GxSpeed),
            SPDT_GX_SAFE => Ok(Self::GxSafe),
            0..=MCF_MAX_MS => Ok(Self::Ms(byte)),
            other => Err(ProtocolError::UnknownWireValue(format!(
                "debounce/SPDT byte 0x{other:02x}"
            ))),
        }
    }

    pub fn validate_for_slot(self, slot: usize) -> Result<(), ProtocolError> {
        match self {
            Self::Ms(ms) if ms > MCF_MAX_MS => Err(ProtocolError::invalid(format!(
                "multiclick filter {ms} ms is out of range 0..={MCF_MAX_MS}"
            ))),
            Self::GxSpeed | Self::GxSafe if slot > 1 => Err(ProtocolError::invalid(
                "SPDT GX modes are only available on the left and right buttons",
            )),
            _ => Ok(()),
        }
    }
}

/// One of the eight remappable buttons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ButtonBinding {
    pub action: ButtonAction,
    #[serde(default = "default_debounce")]
    pub debounce: Debounce,
}

fn default_debounce() -> Debounce {
    Debounce::Ms(Debounce::DEFAULT_MS)
}

impl ButtonBinding {
    pub fn new(action: ButtonAction) -> Self {
        Self {
            action,
            debounce: default_debounce(),
        }
    }
}

impl Default for ButtonBinding {
    fn default() -> Self {
        Self::new(ButtonAction::Disabled)
    }
}

/// Complete user-facing mouse configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MouseConfig {
    /// Polling rate in Hz; one of 125/250/500/1000/2000/4000/8000.
    pub polling_hz: u32,
    /// Slamclick filter (sensor click filtering).
    pub slamclick_filter: bool,
    /// Force maximum sensor frames per second.
    pub force_max_fps: bool,
    /// Keep the LED lit while the mouse is lifted (`true` = keep lit).
    pub led_on_liftoff: bool,
    /// LOD wire code (`0..=10` normally, `1..=2` in glass mode).
    pub lod: u8,
    pub angle_snapping: bool,
    pub smoothing: SmoothingMode,
    pub cpi_downshift: DownshiftMode,
    pub motion_sync: bool,
    /// Currently selected CPI stage index (`0..=3`, displayed as 1..=4).
    pub active_cpi_stage: u8,
    /// Number of enabled CPI stages (`1..=4`).
    pub cpi_stage_count: u8,
    pub cpi_stages: [CpiStage; CPI_STAGE_COUNT],
    pub buttons: [ButtonBinding; BUTTON_SLOT_COUNT],
    pub glass_mode: bool,
    /// Sensor angle tuning in degrees, `-127..=127`.
    pub sensor_angle_deg: i8,
    pub motion_jitter_filter: bool,
    /// "I understand" unlock flag for custom MCF/SPDT settings.
    pub mcf_unlock: bool,
}

impl Default for MouseConfig {
    fn default() -> Self {
        Self {
            polling_hz: 8000,
            slamclick_filter: true,
            force_max_fps: false,
            led_on_liftoff: true,
            lod: 3,
            angle_snapping: false,
            smoothing: SmoothingMode::RippleOff,
            cpi_downshift: DownshiftMode::Default,
            motion_sync: false,
            active_cpi_stage: 1,
            cpi_stage_count: 4,
            cpi_stages: [
                CpiStage::symmetric(400),
                CpiStage::symmetric(800),
                CpiStage::symmetric(1600),
                CpiStage::symmetric(3200),
            ],
            buttons: default_buttons(),
            glass_mode: false,
            sensor_angle_deg: 0,
            motion_jitter_filter: false,
            mcf_unlock: false,
        }
    }
}

impl MouseConfig {
    /// Validate every field against the ranges accepted by the firmware.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if polling_hz_to_code(self.polling_hz).is_none() {
            return Err(ProtocolError::invalid(format!(
                "unsupported polling rate {} Hz",
                self.polling_hz
            )));
        }
        if self.active_cpi_stage >= CPI_STAGE_COUNT as u8 {
            return Err(ProtocolError::invalid(format!(
                "active CPI stage {} is out of range 0..={}",
                self.active_cpi_stage,
                CPI_STAGE_COUNT - 1
            )));
        }
        if self.cpi_stage_count == 0 || self.cpi_stage_count > CPI_STAGE_COUNT as u8 {
            return Err(ProtocolError::invalid(format!(
                "CPI stage count {} is out of range 1..={CPI_STAGE_COUNT}",
                self.cpi_stage_count
            )));
        }
        if self.active_cpi_stage >= self.cpi_stage_count {
            return Err(ProtocolError::invalid(
                "active CPI stage must be one of the enabled CPI stages",
            ));
        }
        for (idx, stage) in self.cpi_stages.iter().enumerate() {
            if !(CPI_MIN..=CPI_MAX).contains(&stage.cpi_x) {
                return Err(ProtocolError::invalid(format!(
                    "CPI stage {} X value {} is out of range {CPI_MIN}..={CPI_MAX}",
                    idx + 1,
                    stage.cpi_x
                )));
            }
            if let Some(y) = stage.cpi_y {
                if !(CPI_MIN..=CPI_MAX).contains(&y) {
                    return Err(ProtocolError::invalid(format!(
                        "CPI stage {} Y value {} is out of range {CPI_MIN}..={CPI_MAX}",
                        idx + 1,
                        y
                    )));
                }
            }
        }
        if self.glass_mode {
            if lod_glass_mm(self.lod).is_none() {
                return Err(ProtocolError::invalid(format!(
                    "LOD code {} is invalid in glass mode",
                    self.lod
                )));
            }
        } else if lod_normal_mm(self.lod).is_none() {
            return Err(ProtocolError::invalid(format!(
                "LOD code {} is out of range 0..=10",
                self.lod
            )));
        }
        if !(SENSOR_ANGLE_MIN..=SENSOR_ANGLE_MAX).contains(&self.sensor_angle_deg) {
            return Err(ProtocolError::invalid(format!(
                "sensor angle {}° is out of range {}..={}",
                self.sensor_angle_deg, SENSOR_ANGLE_MIN, SENSOR_ANGLE_MAX
            )));
        }
        for (idx, button) in self.buttons.iter().enumerate() {
            button.debounce.validate_for_slot(idx)?;
        }
        Ok(())
    }

    /// Return a copy with quantized CPI values and a consistent active stage.
    pub fn normalized(&self) -> Result<Self, ProtocolError> {
        let mut clone = self.clone();
        clone.cpi_stages = clone.cpi_stages.map(CpiStage::normalized);
        clone.validate()?;
        Ok(clone)
    }

    /// Human readable LOD in millimetres.
    pub fn lod_mm(&self) -> f32 {
        if self.glass_mode {
            lod_glass_mm(self.lod).unwrap_or(1.0)
        } else {
            lod_normal_mm(self.lod).unwrap_or(1.0)
        }
    }

    /// Set the LOD from millimetres, returning an error if unsupported.
    pub fn set_lod_mm(&mut self, mm: f32) -> Result<(), ProtocolError> {
        let code = if self.glass_mode {
            lod_glass_code(mm)
        } else {
            lod_normal_code(mm)
        };
        match code {
            Some(code) => {
                self.lod = code;
                Ok(())
            }
            None => Err(ProtocolError::invalid(format!(
                "unsupported LOD {mm:.1} mm"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantize_matches_official_tool() {
        let cases: &[(u16, u16)] = &[
            (0, 10),
            (5, 10),
            (9, 10),
            (10, 10),
            (11, 10),
            (14, 10),
            (15, 20),
            (9_999, 10_000),
            (10_005, 10_000),
            (10_015, 10_000),
            (12_499, 12_500),
            (12_500, 12_500),
            (12_501, 12_500),
            (30_000, 30_000),
            (30_001, 30_000),
        ];
        for &(input, expected) in cases {
            assert_eq!(quantize_cpi(input), expected, "quantize_cpi({input})");
        }
    }

    #[test]
    fn stage_normalization() {
        assert_eq!(
            CpiStage::split(801, 800).normalized(),
            CpiStage::symmetric(800)
        );
        assert_eq!(
            CpiStage::split(801, 891).normalized(),
            CpiStage::split(800, 890)
        );
        assert_eq!(CpiStage::symmetric(5).normalized(), CpiStage::symmetric(10));
        assert!(CpiStage::split(800, 600).is_split());
        assert!(!CpiStage::symmetric(800).is_split());
    }

    #[test]
    fn lod_tables() {
        assert_eq!(lod_normal_mm(0), Some(0.7));
        assert_eq!(lod_normal_mm(10), Some(1.7));
        assert_eq!(lod_normal_code(1.0), Some(3));
        assert_eq!(lod_normal_code(1.45), Some(8));
        assert_eq!(lod_glass_code(2.0), Some(2));
        assert_eq!(lod_glass_mm(1), Some(1.0));
    }

    #[test]
    fn default_config_is_valid() {
        MouseConfig::default().validate().unwrap();
    }

    #[test]
    fn invalid_configs_are_rejected() {
        let mut cfg = MouseConfig::default();
        cfg.polling_hz = 1234;
        assert!(cfg.validate().is_err());

        let mut cfg = MouseConfig::default();
        cfg.lod = 11;
        assert!(cfg.validate().is_err());

        let mut cfg = MouseConfig::default();
        cfg.glass_mode = true;
        cfg.lod = 3;
        assert!(cfg.validate().is_err());

        let mut cfg = MouseConfig::default();
        cfg.sensor_angle_deg = 127;
        cfg.sensor_angle_deg -= 0; // no-op, keep clippy quiet
        cfg.buttons[2].debounce = Debounce::GxSpeed;
        assert!(cfg.validate().is_err());

        let mut cfg = MouseConfig::default();
        cfg.active_cpi_stage = 3;
        cfg.cpi_stage_count = 2;
        assert!(cfg.validate().is_err());
    }
}
