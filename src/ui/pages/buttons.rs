//! Buttons page: action remapping, debounce / SPDT and keyboard bindings.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use libadwaita::prelude::*;

use crate::app::{self, AppState, SharedState};
use crate::i18n::{t, tf};
use crate::protocol::{
    modifiers, quantize_cpi, ButtonAction, ButtonBinding, Debounce, BUTTON_SLOT_LABELS,
    CPI_ACTIONS, CPI_MAX, CPI_MIN, HID_KEY_TABLE, MEDIA_ACTIONS, MOUSE_ACTIONS, SCROLL_ACTIONS,
    SYSTEM_ACTIONS,
};
use crate::ui::pages::{describe_action, keyboard_display_name};
use crate::ui::widgets;
use crate::ui::UiHandles;

pub struct ButtonsPage {
    pub root: libadwaita::PreferencesPage,
    syncing: Rc<Cell<bool>>,
    rows: Vec<ButtonRow>,
}

struct ButtonRow {
    action_label: gtk::Label,
    debounce_label: gtk::Label,
    debounce_button: gtk::MenuButton,
    debounce_spin: libadwaita::SpinRow,
}

impl ButtonsPage {
    pub fn build(_state: &SharedState, syncing: Rc<Cell<bool>>) -> Self {
        let page = libadwaita::PreferencesPage::new();

        let buttons_group = widgets::preferences_group("buttons.title");
        buttons_group.set_description(Some(t("buttons.desc")));

        let mut rows = Vec::new();
        for slot in 0..8usize {
            let row = libadwaita::ActionRow::builder()
                .title(t(slot_title_key(slot)))
                .build();

            let action_label = gtk::Label::builder()
                .label("")
                .css_classes(["dim-label", "caption"])
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(26)
                .build();
            let action_icon = widgets::icon("pan-down-symbolic", 12);
            let action_box = widgets::hbox(6);
            action_box.append(&action_label);
            action_box.append(&action_icon);
            let action_button = gtk::MenuButton::builder()
                .child(&action_box)
                .css_classes(["flat"])
                .tooltip_text(t("buttons.change"))
                .build();
            let action_popover = build_action_popover(slot, syncing.clone(), &action_button);
            action_button.set_popover(Some(&action_popover));
            row.add_suffix(&action_button);

            let debounce_label = gtk::Label::builder()
                .label("")
                .css_classes(["dim-label", "caption"])
                .build();
            let debounce_icon = widgets::icon("pan-down-symbolic", 12);
            let debounce_box = widgets::hbox(6);
            debounce_box.append(&debounce_label);
            debounce_box.append(&debounce_icon);
            let debounce_button = gtk::MenuButton::builder()
                .child(&debounce_box)
                .css_classes(["flat"])
                .tooltip_text(t("buttons.debounce"))
                .build();
            let (debounce_popover, debounce_spin) =
                build_debounce_popover(slot, syncing.clone(), &debounce_button);
            debounce_button.set_popover(Some(&debounce_popover));
            row.add_suffix(&debounce_button);

            buttons_group.add(&row);
            rows.push(ButtonRow {
                action_label,
                debounce_label,
                debounce_button,
                debounce_spin,
            });
        }
        page.add(&buttons_group);

        // ---- advanced ----------------------------------------------------
        let advanced_group = widgets::preferences_group("settings.behavior");
        let swap_row = libadwaita::ActionRow::builder()
            .title(t("buttons.swap"))
            .subtitle(t("buttons.swap_desc"))
            .build();
        let swap_button = gtk::Button::with_label(t("buttons.swap_action"));
        swap_button.add_css_class("flat");
        {
            let syncing = syncing.clone();
            swap_button.connect_clicked(move |_| {
                if syncing.get() {
                    return;
                }
                app::with_state(|state| {
                    state.draft.buttons.swap(0, 1);
                    state.draft_changed();
                });
                crate::ui::refresh();
            });
        }
        swap_row.add_suffix(&swap_button);
        advanced_group.add(&swap_row);

        let unlock_row = libadwaita::SwitchRow::builder()
            .title(t("buttons.mcf_unlock"))
            .subtitle(t("buttons.mcf_unlock_desc"))
            .build();
        {
            let syncing = syncing.clone();
            unlock_row.connect_active_notify(move |row| {
                if syncing.get() {
                    return;
                }
                let active = row.is_active();
                app::with_state(|state| {
                    state.draft.mcf_unlock = active;
                    state.draft_changed();
                });
                crate::ui::refresh();
            });
        }
        advanced_group.add(&unlock_row);
        page.add(&advanced_group);

        Self {
            root: page,
            syncing,
            rows,
        }
    }

    pub fn refresh(&self, _ui: &Rc<UiHandles>, state: &AppState) {
        let config = &state.draft;
        crate::ui::without_signals(&self.syncing, || {
            for (slot, row_widgets) in self.rows.iter().enumerate() {
                let binding = &config.buttons[slot];
                let action_text = describe_action(&binding.action);
                row_widgets.action_label.set_label(&action_text);
                row_widgets
                    .debounce_label
                    .set_label(&debounce_text(binding.debounce));
                if let Debounce::Ms(milliseconds) = binding.debounce {
                    if row_widgets.debounce_spin.value().round() as u8 != milliseconds {
                        row_widgets.debounce_spin.set_value(f64::from(milliseconds));
                    }
                }
                row_widgets.debounce_button.set_sensitive(config.mcf_unlock);
                row_widgets
                    .debounce_button
                    .set_tooltip_text(Some(if config.mcf_unlock {
                        t("buttons.debounce")
                    } else {
                        t("buttons.debounce_locked_hint")
                    }));
            }
        });
    }
}

fn slot_title_key(slot: usize) -> &'static str {
    match slot {
        0 => "buttons.slot.left",
        1 => "buttons.slot.right",
        2 => "buttons.slot.middle",
        3 => "buttons.slot.forward",
        4 => "buttons.slot.back",
        5 => "buttons.slot.cpi_bottom",
        6 => "buttons.slot.scroll_up",
        _ => "buttons.slot.scroll_down",
    }
}

fn debounce_text(debounce: Debounce) -> String {
    match debounce {
        Debounce::Ms(ms) => tf("buttons.ms", &[("n", &ms.to_string())]),
        Debounce::GxSpeed => t("buttons.gx_speed").to_string(),
        Debounce::GxSafe => t("buttons.gx_safe").to_string(),
    }
}

fn set_action(slot: usize, action: ButtonAction) {
    app::with_state(|state| {
        state.draft.buttons[slot].action = action;
        state.draft_changed();
    });
    crate::ui::refresh();
}

fn set_debounce(slot: usize, debounce: Debounce) {
    app::with_state(|state| {
        state.draft.buttons[slot].debounce = debounce;
        state.draft_changed();
    });
    crate::ui::refresh();
}

fn build_action_popover(
    slot: usize,
    _syncing: Rc<Cell<bool>>,
    _button: &gtk::MenuButton,
) -> gtk::Popover {
    let popover = gtk::Popover::new();
    popover.add_css_class("og-action-popover");
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(6)
        .margin_end(6)
        .width_request(260)
        .build();

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .max_content_height(420)
        .propagate_natural_height(true)
        .child(&content)
        .build();
    popover.set_child(Some(&scroller));

    let add_section = |title: &str, actions: &[ButtonAction]| {
        let header = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .margin_top(6)
            .margin_bottom(2)
            .margin_start(10)
            .build();
        content.append(&header);
        for action in actions {
            let button = gtk::Button::builder()
                .child(
                    &gtk::Label::builder()
                        .label(describe_action(action))
                        .xalign(0.0)
                        .build(),
                )
                .css_classes(["flat"])
                .build();
            let popover = popover.clone();
            let action = action.clone();
            button.connect_clicked(move |_| {
                set_action(slot, action.clone());
                popover.popdown();
            });
            content.append(&button);
        }
    };

    add_section(t("buttons.group.mouse"), MOUSE_ACTIONS);
    add_section(t("buttons.group.scroll"), SCROLL_ACTIONS);
    add_section(t("buttons.group.media"), MEDIA_ACTIONS);
    add_section(t("buttons.group.system"), SYSTEM_ACTIONS);
    add_section(t("buttons.group.cpi"), CPI_ACTIONS);

    content.append(&widgets::separator());

    // Keyboard binding.
    let keyboard_button = gtk::Button::builder()
        .child(
            &gtk::Label::builder()
                .label(t("buttons.group.keyboard"))
                .xalign(0.0)
                .build(),
        )
        .css_classes(["flat"])
        .build();
    {
        let popover = popover.clone();
        keyboard_button.connect_clicked(move |_| {
            popover.popdown();
            open_keyboard_dialog(slot);
        });
    }
    content.append(&keyboard_button);

    // Fixed CPI.
    let fixed_cpi_button = gtk::Button::builder()
        .child(
            &gtk::Label::builder()
                .label(t("buttons.group.fixed_cpi"))
                .xalign(0.0)
                .build(),
        )
        .css_classes(["flat"])
        .build();
    {
        let popover = popover.clone();
        fixed_cpi_button.connect_clicked(move |_| {
            popover.popdown();
            open_fixed_cpi_dialog(slot);
        });
    }
    content.append(&fixed_cpi_button);

    content.append(&widgets::separator());

    let disabled_button = gtk::Button::builder()
        .child(
            &gtk::Label::builder()
                .label(t("buttons.action.disabled"))
                .xalign(0.0)
                .build(),
        )
        .css_classes(["flat"])
        .build();
    {
        let popover = popover.clone();
        disabled_button.connect_clicked(move |_| {
            set_action(slot, ButtonAction::Disabled);
            popover.popdown();
        });
    }
    content.append(&disabled_button);

    popover
}

fn build_debounce_popover(
    slot: usize,
    syncing: Rc<Cell<bool>>,
    _button: &gtk::MenuButton,
) -> (gtk::Popover, libadwaita::SpinRow) {
    let popover = gtk::Popover::new();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(6)
        .margin_end(6)
        .width_request(280)
        .build();

    let adjustment = gtk::Adjustment::new(8.0, 0.0, 25.0, 1.0, 5.0, 0.0);
    let spin = libadwaita::SpinRow::builder()
        .title(t("buttons.debounce"))
        .subtitle(t("buttons.debounce_desc"))
        .adjustment(&adjustment)
        .digits(0)
        .numeric(true)
        .build();
    // AdwSpinRow may only be added to a GtkListBox, so host it in one.
    let row_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    {
        let syncing = syncing.clone();
        spin.connect_value_notify(move |row| {
            if syncing.get() {
                return;
            }
            let value = row.value().round().clamp(0.0, 25.0) as u8;
            set_debounce(slot, Debounce::Ms(value));
        });
    }
    row_list.append(&spin);
    content.append(&row_list);

    if slot <= 1 {
        content.append(&widgets::separator());
        let gx_speed = gtk::Button::with_label(t("buttons.gx_speed"));
        gx_speed.add_css_class("flat");
        {
            let popover = popover.clone();
            gx_speed.connect_clicked(move |_| {
                set_debounce(slot, Debounce::GxSpeed);
                popover.popdown();
            });
        }
        content.append(&gx_speed);
        let gx_safe = gtk::Button::with_label(t("buttons.gx_safe"));
        gx_safe.add_css_class("flat");
        {
            let popover = popover.clone();
            gx_safe.connect_clicked(move |_| {
                set_debounce(slot, Debounce::GxSafe);
                popover.popdown();
            });
        }
        content.append(&gx_safe);
    }

    popover.set_child(Some(&content));
    (popover, spin)
}

// ---------------------------------------------------------------------------
// Dialogs
// ---------------------------------------------------------------------------

fn open_keyboard_dialog(slot: usize) {
    let Some(window) = crate::ui::main_window() else {
        return;
    };
    let (dialog, toolbar_view, _header, confirm_button) = widgets::dialog_shell(
        &window,
        t("buttons.keyboard_title"),
        t("buttons.capture_apply"),
        false,
    );
    dialog.set_default_width(460);

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    let hint = gtk::Label::builder()
        .label(t("buttons.keyboard_hint"))
        .wrap(true)
        .xalign(0.0)
        .css_classes(["dim-label"])
        .build();
    let captured_label = gtk::Label::builder()
        .label(t("buttons.keyboard_waiting"))
        .css_classes(["title-2", "monospace"])
        .build();
    content.append(&hint);
    content.append(&captured_label);
    toolbar_view.set_content(Some(&content));

    let captured: Rc<RefCell<Option<(u8, u8)>>> = Rc::new(RefCell::new(None));
    confirm_button.set_sensitive(false);

    let key_controller = gtk::EventControllerKey::new();
    key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let captured = captured.clone();
        let captured_label = captured_label.clone();
        let confirm_button = confirm_button.clone();
        let dialog_weak = dialog.downgrade();
        key_controller.connect_key_pressed(move |_, key, _keycode, modifier_state| {
            if key == gtk::gdk::Key::Escape {
                if let Some(dialog) = dialog_weak.upgrade() {
                    dialog.close();
                }
                return glib::Propagation::Stop;
            }
            if is_modifier_key(key) {
                return glib::Propagation::Stop;
            }
            let Some(usage) = key_to_hid_usage(key) else {
                return glib::Propagation::Stop;
            };
            let mut mods = 0u8;
            if modifier_state.contains(gtk::gdk::ModifierType::CONTROL_MASK) {
                mods |= modifiers::CTRL;
            }
            if modifier_state.contains(gtk::gdk::ModifierType::SHIFT_MASK) {
                mods |= modifiers::SHIFT;
            }
            if modifier_state.contains(gtk::gdk::ModifierType::ALT_MASK) {
                mods |= modifiers::ALT;
            }
            if modifier_state.contains(gtk::gdk::ModifierType::SUPER_MASK) {
                mods |= modifiers::WIN;
            }
            *captured.borrow_mut() = Some((mods, usage));
            captured_label.set_label(&keyboard_display_name(mods, usage));
            confirm_button.set_sensitive(true);
            glib::Propagation::Stop
        });
    }
    dialog.add_controller(key_controller);

    {
        let captured = captured.clone();
        let dialog_for_confirm = dialog.clone();
        confirm_button.connect_clicked(move |_| {
            if let Some((mods, usage)) = *captured.borrow() {
                set_action(
                    slot,
                    ButtonAction::Keyboard {
                        modifiers: mods,
                        key: usage,
                    },
                );
            }
            dialog_for_confirm.close();
        });
    }

    dialog.present();
}

fn open_fixed_cpi_dialog(slot: usize) {
    let Some(window) = crate::ui::main_window() else {
        return;
    };
    let (dialog, toolbar_view, _header, confirm_button) =
        widgets::dialog_shell(&window, t("buttons.fixed_cpi_title"), t("common.ok"), false);
    dialog.set_default_width(460);

    let initial = app::with_state(|state| match state.draft.buttons[slot].action {
        ButtonAction::FixedCpi { x, y } => (x, y),
        _ => (800, 800),
    });

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    let hint = gtk::Label::builder()
        .label(t("buttons.fixed_cpi_hint"))
        .wrap(true)
        .xalign(0.0)
        .css_classes(["dim-label"])
        .build();
    let group = libadwaita::PreferencesGroup::new();
    let x_adjustment = gtk::Adjustment::new(
        quantize_cpi(initial.0) as f64,
        CPI_MIN as f64,
        CPI_MAX as f64,
        10.0,
        100.0,
        0.0,
    );
    let x_spin = libadwaita::SpinRow::builder()
        .title(t("buttons.fixed_cpi_x"))
        .adjustment(&x_adjustment)
        .digits(0)
        .numeric(true)
        .build();
    let split_row = libadwaita::SwitchRow::builder()
        .title(t("buttons.fixed_cpi_split"))
        .active(initial.0 != initial.1)
        .build();
    let y_adjustment = gtk::Adjustment::new(
        quantize_cpi(initial.1) as f64,
        CPI_MIN as f64,
        CPI_MAX as f64,
        10.0,
        100.0,
        0.0,
    );
    let y_spin = libadwaita::SpinRow::builder()
        .title(t("buttons.fixed_cpi_y"))
        .adjustment(&y_adjustment)
        .digits(0)
        .numeric(true)
        .build();
    y_spin.set_sensitive(initial.0 != initial.1);
    group.add(&x_spin);
    group.add(&split_row);
    group.add(&y_spin);
    content.append(&hint);
    content.append(&group);
    toolbar_view.set_content(Some(&content));

    {
        let y_spin = y_spin.clone();
        split_row.connect_active_notify(move |row| {
            y_spin.set_sensitive(row.is_active());
        });
    }

    let x_spin_confirm = x_spin.clone();
    let y_spin_confirm = y_spin.clone();
    let split_confirm = split_row.clone();
    let dialog_for_confirm = dialog.clone();
    confirm_button.connect_clicked(move |_| {
        let x = quantize_cpi(x_spin_confirm.value().round().clamp(10.0, 30000.0) as u16);
        let y = if split_confirm.is_active() {
            quantize_cpi(y_spin_confirm.value().round().clamp(10.0, 30000.0) as u16)
        } else {
            x
        };
        set_action(slot, ButtonAction::FixedCpi { x, y });
        dialog_for_confirm.close();
    });

    dialog.present();
}

/// GDK does not expose `is_modifier()` on [`gdk::Key`]; match the X11 keysym
/// names instead.
fn is_modifier_key(key: gtk::gdk::Key) -> bool {
    matches!(
        key.name().as_deref(),
        Some(
            "Shift_L"
                | "Shift_R"
                | "Control_L"
                | "Control_R"
                | "Alt_L"
                | "Alt_R"
                | "Meta_L"
                | "Meta_R"
                | "Super_L"
                | "Super_R"
                | "Hyper_L"
                | "Hyper_R"
                | "Caps_Lock"
                | "Num_Lock"
                | "ISO_Level3_Shift"
        )
    )
}

/// Map a GDK key to a HID keyboard usage ID.
fn key_to_hid_usage(key: gtk::gdk::Key) -> Option<u8> {
    let name = key.name()?;
    let normalized = name.to_ascii_lowercase();
    let table_name = match normalized.as_str() {
        "escape" => "esc",
        "return" => "enter",
        "kp_enter" => "enter",
        "backspace" => "backspace",
        "tab" => "tab",
        "space" => "space",
        "caps_lock" => "capslock",
        "shift_l" => "lshift",
        "shift_r" => "rshift",
        "control_l" => "lctrl",
        "control_r" => "rctrl",
        "alt_l" => "lalt",
        "alt_r" => "ralt",
        "super_l" => "lwin",
        "super_r" => "rwin",
        "menu" => "apps",
        "print" | "print_screen" => "printscreen",
        "scroll_lock" => "scrolllock",
        "pause" => "pause",
        "insert" => "insert",
        "home" => "home",
        "end" => "end",
        "page_up" => "pageup",
        "page_down" => "pagedown",
        "delete" => "delete",
        "up" => "up",
        "down" => "down",
        "left" => "left",
        "right" => "right",
        "minus" => "minus",
        "equal" => "equal",
        "bracketleft" => "lbracket",
        "bracketright" => "rbracket",
        "backslash" => "backslash",
        "semicolon" => "semicolon",
        "apostrophe" => "apostrophe",
        "grave" => "grave",
        "comma" => "comma",
        "period" => "period",
        "slash" => "slash",
        "kp_1" => "kp_1",
        "kp_2" => "kp_2",
        "kp_3" => "kp_3",
        "kp_4" => "kp_4",
        "kp_5" => "kp_5",
        "kp_6" => "kp_6",
        "kp_7" => "kp_7",
        "kp_8" => "kp_8",
        "kp_9" => "kp_9",
        "kp_0" => "kp_0",
        "kp_decimal" => "kp_dot",
        "kp_add" => "kp_plus",
        "kp_subtract" => "kp_minus",
        "kp_multiply" => "kp_asterisk",
        "kp_divide" => "kp_slash",
        other => {
            if let Some(rest) = other.strip_prefix('f') {
                if let Ok(index) = rest.parse::<u8>() {
                    if (1..=12).contains(&index) {
                        return crate::protocol::hid_key_usage(&format!("f{index}"));
                    }
                }
            }
            ""
        }
    };
    if !table_name.is_empty() {
        return crate::protocol::hid_key_usage(table_name);
    }
    // Fall back to the Unicode character (handles layouts and digits).
    let character = key.to_unicode()?;
    let lowered = character.to_lowercase().next()?;
    if lowered.is_ascii_alphanumeric() {
        return crate::protocol::hid_key_usage(&lowered.to_string());
    }
    HID_KEY_TABLE
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&character.to_string()))
        .map(|(_, usage)| *usage)
}

/// Find the binding of a slot (used by tests and future diagnostics).
pub fn binding_for_slot(state: &AppState, slot: usize) -> ButtonBinding {
    state.draft.buttons[slot].clone()
}

/// The default eight bindings (factory defaults), exposed for the About page.
pub fn default_bindings() -> [ButtonBinding; 8] {
    crate::protocol::default_buttons()
}

/// Slot labels, exposed for tests/tooltips.
pub fn slot_labels() -> &'static [&'static str; 8] {
    &BUTTON_SLOT_LABELS
}
