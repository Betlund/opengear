//! Page modules: one struct per page, each owning its widgets and a `refresh`
//! method that re-renders values from [`AppState`].

pub mod buttons;
pub mod firmware;
pub mod overview;
pub mod performance;
pub mod profiles;
pub mod settings;

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;

use crate::app::{AppState, PageId};
use crate::protocol::{CpiStage, MouseConfig};
use crate::ui::UiHandles;

pub struct Pages {
    overview: overview::OverviewPage,
    performance: performance::PerformancePage,
    buttons: buttons::ButtonsPage,
    profiles: profiles::ProfilesPage,
    firmware: firmware::FirmwarePage,
    settings: settings::SettingsPage,
}

impl Pages {
    pub fn build(state: &crate::app::SharedState, syncing: Rc<Cell<bool>>) -> Self {
        Self {
            overview: overview::OverviewPage::build(state, syncing.clone()),
            performance: performance::PerformancePage::build(state, syncing.clone()),
            buttons: buttons::ButtonsPage::build(state, syncing.clone()),
            profiles: profiles::ProfilesPage::build(state, syncing.clone()),
            firmware: firmware::FirmwarePage::build(state, syncing.clone()),
            settings: settings::SettingsPage::build(state, syncing),
        }
    }

    pub fn root(&self, page: PageId) -> gtk::Widget {
        match page {
            PageId::Overview => self.overview.root.clone().upcast(),
            PageId::Performance => self.performance.root.clone().upcast(),
            PageId::Buttons => self.buttons.root.clone().upcast(),
            PageId::Profiles => self.profiles.root.clone().upcast(),
            PageId::Firmware => self.firmware.root.clone().upcast(),
            PageId::Settings => self.settings.root.clone().upcast(),
        }
    }

    /// Development-only hook (see `--ui-test`).
    pub fn debug_select_polling(&self, index: u32) -> bool {
        self.performance.debug_select_polling(index)
    }

    pub fn refresh(&self, ui: &Rc<UiHandles>, state: &AppState) {
        self.overview.refresh(ui, state);
        self.performance.refresh(ui, state);
        self.buttons.refresh(ui, state);
        self.profiles.refresh(ui, state);
        self.firmware.refresh(ui, state);
        self.settings.refresh(ui, state);
    }
}

/// Format a polling rate for display.
pub fn format_hz(hz: u32) -> String {
    format!("{hz} Hz")
}

/// Format one CPI stage, honouring split X/Y values.
pub fn format_cpi_stage(stage: &CpiStage) -> String {
    if stage.is_split() {
        format!("{} × {}", stage.cpi_x, stage.effective_y())
    } else {
        format!("{}", stage.cpi_x)
    }
}

/// Format the active CPI of a configuration.
pub fn format_active_cpi(config: &MouseConfig) -> String {
    let index = (config.active_cpi_stage as usize).min(config.cpi_stages.len() - 1);
    format_cpi_stage(&config.cpi_stages[index])
}

/// Format the lift-off distance in millimetres.
pub fn format_lod(config: &MouseConfig) -> String {
    format!("{:.1} mm", config.lod_mm())
}

/// Format the sensor angle.
pub fn format_angle(degrees: i8) -> String {
    crate::i18n::tf("perf.degrees", &[("n", &degrees.to_string())])
}

/// Human-readable description of a button action for the current language.
pub fn describe_action(action: &crate::protocol::ButtonAction) -> String {
    use crate::i18n::{t, tf};
    use crate::protocol::ButtonAction;

    match action {
        ButtonAction::FixedCpi { x, y } => {
            if x == y {
                tf("buttons.action.fixed_cpi", &[("x", &x.to_string())])
            } else {
                tf(
                    "buttons.action.fixed_cpi_xy",
                    &[("x", &x.to_string()), ("y", &y.to_string())],
                )
            }
        }
        ButtonAction::Keyboard { modifiers, key } => {
            let name = keyboard_display_name(*modifiers, *key);
            tf("buttons.action.keyboard", &[("name", &name)])
        }
        ButtonAction::Raw { .. } => t("buttons.action.raw").to_string(),
        other => t(&format!("buttons.action.{}", other.catalog_id())).to_string(),
    }
}

/// Human readable `Ctrl+A` style key name for a keyboard binding.
pub fn keyboard_display_name(modifiers: u8, key: u8) -> String {
    let mut parts: Vec<String> = Vec::new();
    if modifiers & crate::protocol::modifiers::CTRL != 0 {
        parts.push("Ctrl".into());
    }
    if modifiers & crate::protocol::modifiers::SHIFT != 0 {
        parts.push("Shift".into());
    }
    if modifiers & crate::protocol::modifiers::ALT != 0 {
        parts.push("Alt".into());
    }
    if modifiers & crate::protocol::modifiers::WIN != 0 {
        parts.push("Win".into());
    }
    let key_name = crate::protocol::hid_key_name(key)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("0x{key:02X}"));
    parts.push(pretty_key_name(&key_name));
    parts.join("+")
}

fn pretty_key_name(name: &str) -> String {
    match name {
        "lctrl" | "rctrl" => "Ctrl".into(),
        "lshift" | "rshift" => "Shift".into(),
        "lalt" | "ralt" => "Alt".into(),
        "lwin" | "rwin" => "Win".into(),
        "enter" => "Enter".into(),
        "esc" => "Esc".into(),
        "space" => "Space".into(),
        "backspace" => "Backspace".into(),
        "tab" => "Tab".into(),
        "delete" => "Delete".into(),
        "pageup" => "Page Up".into(),
        "pagedown" => "Page Down".into(),
        "capslock" => "Caps Lock".into(),
        "kp_0" => "Num 0".into(),
        "kp_1" => "Num 1".into(),
        "kp_2" => "Num 2".into(),
        "kp_3" => "Num 3".into(),
        "kp_4" => "Num 4".into(),
        "kp_5" => "Num 5".into(),
        "kp_6" => "Num 6".into(),
        "kp_7" => "Num 7".into(),
        "kp_8" => "Num 8".into(),
        "kp_9" => "Num 9".into(),
        _ => {
            let mut chars = name.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        }
    }
}
