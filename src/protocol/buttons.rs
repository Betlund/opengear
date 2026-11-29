//! Button action catalogs, wiring tables and HID keyboard usage mappings.
//!
//! The numeric values are copied from the official Configuration Tool's
//! action menu (see `docs/02-op1-8k-v2-hid-protocol.md` §3.5).

use super::constants::{MCF_MAX_MS, SPDT_GX_SAFE, SPDT_GX_SPEED};
use super::model::{quantize_cpi, ButtonAction, ButtonBinding, Debounce};

/// Stable identifiers of the eight remappable button slots, in wire order.
pub const BUTTON_SLOT_NAMES: [&str; 8] = [
    "left",
    "right",
    "middle",
    "forward",
    "back",
    "cpi_bottom",
    "scroll_up",
    "scroll_down",
];

/// English display names for the button slots (i18n fallback).
pub const BUTTON_SLOT_LABELS: [&str; 8] = [
    "Left button",
    "Right button",
    "Middle button",
    "Forward button",
    "Back button",
    "Bottom CPI button",
    "Scroll up",
    "Scroll down",
];

/// Mouse / scroll actions offered by the action picker.
pub const MOUSE_ACTIONS: &[ButtonAction] = &[
    ButtonAction::LeftClick,
    ButtonAction::RightClick,
    ButtonAction::MiddleClick,
    ButtonAction::Forward,
    ButtonAction::Back,
];

/// Scroll actions offered by the action picker.
pub const SCROLL_ACTIONS: &[ButtonAction] = &[ButtonAction::ScrollUp, ButtonAction::ScrollDown];

/// Media / consumer actions offered by the action picker.
pub const MEDIA_ACTIONS: &[ButtonAction] = &[
    ButtonAction::PlayPause,
    ButtonAction::Next,
    ButtonAction::Previous,
    ButtonAction::Mute,
    ButtonAction::VolumeUp,
    ButtonAction::VolumeDown,
];

/// System application actions offered by the action picker.
pub const SYSTEM_ACTIONS: &[ButtonAction] = &[ButtonAction::Browser, ButtonAction::Explorer];

/// CPI related actions offered by the action picker.
pub const CPI_ACTIONS: &[ButtonAction] = &[ButtonAction::CpiLoop];

/// Default factory button bindings of firmware V1.10 (0x413db0).
pub fn default_buttons() -> [ButtonBinding; 8] {
    [
        ButtonBinding {
            action: ButtonAction::LeftClick,
            debounce: Debounce::Ms(8),
        },
        ButtonBinding {
            action: ButtonAction::RightClick,
            debounce: Debounce::Ms(8),
        },
        ButtonBinding {
            action: ButtonAction::MiddleClick,
            debounce: Debounce::Ms(8),
        },
        ButtonBinding {
            action: ButtonAction::Forward,
            debounce: Debounce::Ms(8),
        },
        ButtonBinding {
            action: ButtonAction::Back,
            debounce: Debounce::Ms(8),
        },
        ButtonBinding {
            action: ButtonAction::CpiLoop,
            debounce: Debounce::Ms(8),
        },
        ButtonBinding {
            action: ButtonAction::ScrollUp,
            debounce: Debounce::Ms(8),
        },
        ButtonBinding {
            action: ButtonAction::ScrollDown,
            debounce: Debounce::Ms(8),
        },
    ]
}

/// Rebuild a [`ButtonAction`] from the raw wire tuple while preserving unknown
/// combinations verbatim.
pub fn absorb_wire_action(action_type: u8, param: u8, value_x: u16, value_y: u16) -> ButtonAction {
    match (action_type, param, value_x, value_y) {
        (0x00, 0x01, 0, 0) => ButtonAction::LeftClick,
        (0x00, 0x02, 0, 0) => ButtonAction::RightClick,
        (0x00, 0x04, 0, 0) => ButtonAction::MiddleClick,
        (0x00, 0x10, 0, 0) => ButtonAction::Forward,
        (0x00, 0x08, 0, 0) => ButtonAction::Back,
        (0x01, 0x01, 0, 0) => ButtonAction::ScrollUp,
        (0x01, 0xFF, 0, 0) => ButtonAction::ScrollDown,
        (0x09, 0xF1, 0, 0) => ButtonAction::CpiLoop,
        (0x20, 0xCD, 0, 0) => ButtonAction::PlayPause,
        (0x20, 0xB5, 0, 0) => ButtonAction::Next,
        (0x20, 0xB6, 0, 0) => ButtonAction::Previous,
        (0x20, 0xE2, 0, 0) => ButtonAction::Mute,
        (0x20, 0xE9, 0, 0) => ButtonAction::VolumeUp,
        (0x20, 0xEA, 0, 0) => ButtonAction::VolumeDown,
        (0x18, 0x96, 1, 0) => ButtonAction::Browser,
        (0x18, 0x94, 1, 0) => ButtonAction::Explorer,
        (0xFF, 0x00, 0, 0) => ButtonAction::Disabled,
        (0x0C, _, x, y) if x >= 10 && y >= 10 => ButtonAction::FixedCpi {
            x: quantize_cpi(x),
            y: quantize_cpi(y),
        },
        (0x02, mods, key, 0) if key <= 0xFF => ButtonAction::Keyboard {
            modifiers: mods,
            key: key as u8,
        },
        (action_type, param, value_x, value_y) => ButtonAction::Raw {
            action_type,
            param,
            value_x,
            value_y,
        },
    }
}

/// Decode the wire debounce byte into a [`Debounce`] value, falling back to
/// the factory default for bytes the firmware should never emit.
pub fn debounce_from_wire(byte: u8) -> Debounce {
    match byte {
        SPDT_GX_SPEED => Debounce::GxSpeed,
        SPDT_GX_SAFE => Debounce::GxSafe,
        0..=MCF_MAX_MS => Debounce::Ms(byte),
        _ => Debounce::Ms(Debounce::DEFAULT_MS),
    }
}

/// HID keyboard usage names and IDs (boot keyboard page 0x07).
pub const HID_KEY_TABLE: &[(&str, u8)] = &[
    ("a", 0x04),
    ("b", 0x05),
    ("c", 0x06),
    ("d", 0x07),
    ("e", 0x08),
    ("f", 0x09),
    ("g", 0x0A),
    ("h", 0x0B),
    ("i", 0x0C),
    ("j", 0x0D),
    ("k", 0x0E),
    ("l", 0x0F),
    ("m", 0x10),
    ("n", 0x11),
    ("o", 0x12),
    ("p", 0x13),
    ("q", 0x14),
    ("r", 0x15),
    ("s", 0x16),
    ("t", 0x17),
    ("u", 0x18),
    ("v", 0x19),
    ("w", 0x1A),
    ("x", 0x1B),
    ("y", 0x1C),
    ("z", 0x1D),
    ("1", 0x1E),
    ("2", 0x1F),
    ("3", 0x20),
    ("4", 0x21),
    ("5", 0x22),
    ("6", 0x23),
    ("7", 0x24),
    ("8", 0x25),
    ("9", 0x26),
    ("0", 0x27),
    ("enter", 0x28),
    ("esc", 0x29),
    ("backspace", 0x2A),
    ("tab", 0x2B),
    ("space", 0x2C),
    ("minus", 0x2D),
    ("equal", 0x2E),
    ("lbracket", 0x2F),
    ("rbracket", 0x30),
    ("backslash", 0x31),
    ("semicolon", 0x33),
    ("apostrophe", 0x34),
    ("grave", 0x35),
    ("comma", 0x36),
    ("period", 0x37),
    ("slash", 0x38),
    ("capslock", 0x39),
    ("f1", 0x3A),
    ("f2", 0x3B),
    ("f3", 0x3C),
    ("f4", 0x3D),
    ("f5", 0x3E),
    ("f6", 0x3F),
    ("f7", 0x40),
    ("f8", 0x41),
    ("f9", 0x42),
    ("f10", 0x43),
    ("f11", 0x44),
    ("f12", 0x45),
    ("printscreen", 0x46),
    ("scrolllock", 0x47),
    ("pause", 0x48),
    ("insert", 0x49),
    ("home", 0x4A),
    ("pageup", 0x4B),
    ("delete", 0x4C),
    ("end", 0x4D),
    ("pagedown", 0x4E),
    ("right", 0x4F),
    ("left", 0x50),
    ("down", 0x51),
    ("up", 0x52),
    ("numlock", 0x53),
    ("kp_slash", 0x54),
    ("kp_asterisk", 0x55),
    ("kp_minus", 0x56),
    ("kp_plus", 0x57),
    ("kp_1", 0x59),
    ("kp_2", 0x5A),
    ("kp_3", 0x5B),
    ("kp_4", 0x5C),
    ("kp_5", 0x5D),
    ("kp_6", 0x5E),
    ("kp_7", 0x5F),
    ("kp_8", 0x60),
    ("kp_9", 0x61),
    ("kp_0", 0x62),
    ("kp_dot", 0x63),
    ("apps", 0x65),
    ("lctrl", 0xE0),
    ("lshift", 0xE1),
    ("lalt", 0xE2),
    ("lwin", 0xE3),
    ("rctrl", 0xE4),
    ("rshift", 0xE5),
    ("ralt", 0xE6),
    ("rwin", 0xE7),
];

/// Look up a HID keyboard usage ID by its printable name.
pub fn hid_key_usage(name: &str) -> Option<u8> {
    HID_KEY_TABLE
        .iter()
        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
        .map(|(_, usage)| *usage)
}

/// Look up the printable name for a HID keyboard usage ID.
pub fn hid_key_name(usage: u8) -> Option<&'static str> {
    HID_KEY_TABLE
        .iter()
        .find(|(_, candidate)| *candidate == usage)
        .map(|(name, _)| *name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_round_trip_through_wire() {
        let actions = MOUSE_ACTIONS
            .iter()
            .chain(SCROLL_ACTIONS)
            .chain(MEDIA_ACTIONS)
            .chain(SYSTEM_ACTIONS)
            .chain(CPI_ACTIONS)
            .cloned()
            .chain([
                ButtonAction::Disabled,
                ButtonAction::FixedCpi { x: 800, y: 600 },
            ]);
        for action in actions {
            let (t, p, x, y) = action.to_wire();
            assert_eq!(ButtonAction::from_wire(t, p, x, y), action);
        }
    }

    #[test]
    fn keyboard_round_trip() {
        let action = ButtonAction::Keyboard {
            modifiers: super::super::model::modifiers::CTRL | super::super::model::modifiers::SHIFT,
            key: hid_key_usage("a").unwrap(),
        };
        let (t, p, x, y) = action.to_wire();
        assert_eq!(t, 0x02);
        assert_eq!(ButtonAction::from_wire(t, p, x, y), action);
        assert_eq!(hid_key_name(0x04), Some("a"));
    }

    #[test]
    fn unknown_actions_are_preserved() {
        let action = ButtonAction::from_wire(0x33, 0x44, 0x1234, 0x5678);
        match action {
            ButtonAction::Raw {
                action_type,
                param,
                value_x,
                value_y,
            } => {
                assert_eq!(
                    (action_type, param, value_x, value_y),
                    (0x33, 0x44, 0x1234, 0x5678)
                );
            }
            other => panic!("expected Raw, got {other:?}"),
        }
    }

    #[test]
    fn default_bindings_match_factory() {
        let buttons = default_buttons();
        let wire: Vec<(u8, u8, u16, u16, u8)> = buttons
            .iter()
            .map(|b| {
                let (t, p, x, y) = b.action.to_wire();
                (t, p, x, y, b.debounce.wire_byte())
            })
            .collect();
        assert_eq!(
            wire,
            vec![
                (0x00, 0x01, 0, 0, 8),
                (0x00, 0x02, 0, 0, 8),
                (0x00, 0x04, 0, 0, 8),
                (0x00, 0x10, 0, 0, 8),
                (0x00, 0x08, 0, 0, 8),
                (0x09, 0xF1, 0, 0, 8),
                (0x01, 0x01, 0, 0, 8),
                (0x01, 0xFF, 0, 0, 8),
            ]
        );
    }
}
