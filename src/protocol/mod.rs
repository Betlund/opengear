//! OP1 8k v2 HID protocol: constants, data model, codecs and framing.
//!
//! This module is a faithful Rust port of the reference Python implementation
//! in `../EndGameGear鼠标驱动逆向/src/op1_8k_v2_driver`, which was itself
//! derived from the official Windows tools. It is pure, synchronous and has no
//! I/O side effects, which makes it fully unit-testable without hardware.

pub mod buttons;
pub mod codec;
pub mod constants;
pub mod model;

pub use buttons::{
    absorb_wire_action, debounce_from_wire, default_buttons, hid_key_name, hid_key_usage,
    BUTTON_SLOT_LABELS, BUTTON_SLOT_NAMES, CPI_ACTIONS, HID_KEY_TABLE, MEDIA_ACTIONS,
    MOUSE_ACTIONS, SCROLL_ACTIONS, SYSTEM_ACTIONS,
};
pub use codec::{
    build_factory_reset_request, build_get_version_request, build_read_config_request,
    build_short_command, build_write_config_report, decode_config_payload, default_payload,
    format_bcd_version, parse_event_report, parse_get_version_response, parse_read_config_response,
    parse_short_status, patch_payload, ConfigReadback, DeviceEvent, FwVersionInfo,
};
pub use constants::*;
pub use model::{
    modifiers, quantize_cpi, ButtonAction, ButtonBinding, CpiStage, Debounce, DownshiftMode,
    MouseConfig, ProtocolError, SmoothingMode,
};
