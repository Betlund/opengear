//! Overview page: device hero, key statistics, active profile and quick actions.

use std::rc::Rc;

use gtk::prelude::*;
use libadwaita::prelude::*;

use crate::app::{self, AppState, PageId, SharedState};
use crate::i18n::t;
use crate::ui::pages::{format_active_cpi, format_hz, format_lod};
use crate::ui::widgets;
use crate::ui::UiHandles;

pub struct OverviewPage {
    pub root: gtk::ScrolledWindow,
    connection_chip: gtk::Label,
    firmware_chip: gtk::Label,
    simulated_chip: gtk::Label,
    polling_value: gtk::Label,
    cpi_value: gtk::Label,
    lod_value: gtk::Label,
    profile_name: gtk::Label,
    profile_state: gtk::Label,
    profile_icon: gtk::Box,
    banner: libadwaita::Banner,
    device_version_value: gtk::Label,
    device_vid_pid_value: gtk::Label,
    device_node_value: gtk::Label,
    manage_button: gtk::Button,
}

impl OverviewPage {
    pub fn build(_state: &SharedState, _syncing: Rc<std::cell::Cell<bool>>) -> Self {
        let (root, content) = widgets::page_container();

        let banner = libadwaita::Banner::builder()
            .title(t("device.not_found"))
            .build();
        banner.set_revealed(false);
        content.append(&banner);

        // ---- hero -------------------------------------------------------
        let hero = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(18)
            .css_classes(["og-hero"])
            .build();

        let hero_text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let title = gtk::Label::builder()
            .label(t("overview.hero_title"))
            .xalign(0.0)
            .css_classes(["og-hero-title"])
            .build();
        let subtitle = gtk::Label::builder()
            .label(t("overview.hero_subtitle"))
            .xalign(0.0)
            .css_classes(["dim-label", "body"])
            .build();
        hero_text.append(&title);
        hero_text.append(&subtitle);

        let chips = widgets::hbox(8);
        chips.set_margin_top(8);
        let connection_chip = widgets::chip(t("device.disconnected"));
        connection_chip.add_css_class("off");
        let firmware_chip = widgets::chip(t("device.unknown_version"));
        let simulated_chip = widgets::chip(t("device.simulated"));
        simulated_chip.add_css_class("accent");
        simulated_chip.set_visible(false);
        chips.append(&connection_chip);
        chips.append(&firmware_chip);
        chips.append(&simulated_chip);
        hero_text.append(&chips);
        hero.append(&hero_text);

        let art = gtk::Image::builder()
            .pixel_size(168)
            .css_classes(["og-mouse-art"])
            .valign(gtk::Align::Center)
            .build();
        if let Some(paintable) = mouse_art() {
            art.set_paintable(Some(&paintable));
        }
        hero.append(&art);
        content.append(&hero);

        // ---- statistics -------------------------------------------------
        let stats = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .homogeneous(true)
            .build();
        let (polling_box, polling_value) = widgets::stat(t("overview.current_polling"), "—");
        let (cpi_box, cpi_value) = widgets::stat(t("overview.current_cpi"), "—");
        let (lod_box, lod_value) = widgets::stat(t("overview.current_lod"), "—");
        for stat in [&polling_box, &cpi_box, &lod_box] {
            stat.add_css_class("card");
            stats.append(stat);
        }
        content.append(&stats);

        // ---- profile card ------------------------------------------------
        let profile_card = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(14)
            .css_classes(["card", "og-profile-card"])
            .build();
        let profile_icon = widgets::icon_avatar(
            widgets::resolve_icon(&["emblem-documents-symbolic", "folder-documents-symbolic"]),
            40,
        );
        profile_card.append(&profile_icon);
        let profile_text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let profile_caption = gtk::Label::builder()
            .label(t("overview.profile_card"))
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build();
        let profile_name = gtk::Label::builder()
            .label("—")
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        let profile_state = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build();
        profile_text.append(&profile_caption);
        profile_text.append(&profile_name);
        profile_text.append(&profile_state);
        profile_card.append(&profile_text);
        let manage_button = gtk::Button::with_label(t("overview.manage"));
        manage_button.add_css_class("flat");
        manage_button.connect_clicked(|_| app::open_page(PageId::Profiles));
        profile_card.append(&manage_button);
        content.append(&profile_card);

        // ---- quick actions ----------------------------------------------
        let actions_group = widgets::preferences_group("overview.quick");
        let read_row = libadwaita::ActionRow::builder()
            .title(t("overview.read_device"))
            .build();
        read_row.add_prefix(&widgets::icon("view-refresh-symbolic", 16));
        read_row.set_activatable(true);
        {
            let row = read_row.clone();
            row.connect_activated(|_| app::read_from_device());
        }
        let reset_row = libadwaita::ActionRow::builder()
            .title(t("overview.factory_reset"))
            .build();
        reset_row.add_prefix(&widgets::icon("edit-clear-symbolic", 16));
        reset_row.add_css_class("error");
        reset_row.set_activatable(true);
        reset_row.connect_activated(|_| app::request_factory_reset());
        actions_group.add(&read_row);
        actions_group.add(&reset_row);

        // ---- device details ---------------------------------------------
        let device_group = widgets::preferences_group("overview.device_card");
        let (version_row, device_version_value) =
            value_row(t("device.version"), t("device.unknown_version"));
        // Icon-theme-neutral device rows: only title + value, so the page looks
        // identical with Adwaita, Breeze and other icon themes.
        let (vid_row, device_vid_pid_value) = value_row(t("device.vid_pid"), "3367:1978");
        let (node_row, device_node_value) = value_row(t("device.devnode"), "—");
        node_row.add_prefix(&widgets::icon("drive-harddisk-usb-symbolic", 16));
        device_group.add(&version_row);
        device_group.add(&vid_row);
        device_group.add(&node_row);

        let groups = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .build();
        groups.append(&actions_group);
        groups.append(&device_group);
        content.append(&groups);

        Self {
            root,
            connection_chip,
            firmware_chip,
            simulated_chip,
            polling_value,
            cpi_value,
            lod_value,
            profile_name,
            profile_state,
            profile_icon,
            banner,
            device_version_value,
            device_vid_pid_value,
            device_node_value,
            manage_button,
        }
    }

    pub fn refresh(&self, _ui: &Rc<UiHandles>, state: &AppState) {
        let connected = state.device.connected;
        let config = state
            .device_config
            .as_ref()
            .map(|readback| readback.config.clone())
            .unwrap_or_else(|| state.draft.clone());

        if connected {
            let version = state
                .version_string()
                .unwrap_or_else(|| t("device.unknown_version").to_string());
            self.connection_chip.set_label(t("device.connected"));
            self.connection_chip.remove_css_class("off");
            self.connection_chip.add_css_class("on");
            self.firmware_chip
                .set_label(&format!("{} {version}", t("device.version")));
            self.firmware_chip.set_visible(true);
        } else {
            self.connection_chip.set_label(t("device.disconnected"));
            self.connection_chip.remove_css_class("on");
            self.connection_chip.add_css_class("off");
            self.firmware_chip.set_visible(false);
        }
        self.simulated_chip.set_visible(state.is_simulated());

        self.polling_value.set_label(&format_hz(config.polling_hz));
        self.cpi_value.set_label(&format_active_cpi(&config));
        self.lod_value.set_label(&format_lod(&config));

        let profile_name = state.active_profile_name();
        self.profile_name.set_label(&profile_name);
        let sync_text = if !connected {
            t("overview.no_device").to_string()
        } else if state.is_dirty() {
            t("overview.unsaved_edits").to_string()
        } else {
            t("device.synced").to_string()
        };
        self.profile_state.set_label(&sync_text);
        if !connected || state.is_dirty() {
            self.profile_icon.remove_css_class("accent");
        } else {
            self.profile_icon.add_css_class("accent");
        }

        self.banner.set_revealed(!connected);
        self.banner.set_title(if state.device.bootloader_detected {
            t("device.bootloader_hint")
        } else if state.device.permission_denied {
            t("device.no_permission_hint")
        } else {
            t("device.not_found_hint")
        });

        let version = state
            .version_string()
            .unwrap_or_else(|| t("device.unknown_version").to_string());
        self.device_version_value.set_label(&version);
        self.device_vid_pid_value.set_label("3367:1978");
        self.device_node_value.set_label(
            &state
                .device
                .devnode
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "—".to_string()),
        );

        let _ = &self.manage_button;
    }
}

fn value_row(title: &str, initial: &str) -> (libadwaita::ActionRow, gtk::Label) {
    let row = libadwaita::ActionRow::builder().title(title).build();
    let value = gtk::Label::builder()
        .label(initial)
        .css_classes(["dim-label", "monospace", "caption"])
        .valign(gtk::Align::Center)
        .build();
    row.add_suffix(&value);
    (row, value)
}

fn mouse_art() -> Option<gtk::gdk::Texture> {
    let bytes = glib::Bytes::from_static(include_bytes!("../../../assets/op1-mouse.png"));
    match gtk::gdk::Texture::from_bytes(&bytes) {
        Ok(texture) => Some(texture),
        Err(err) => {
            log::warn!("could not load mouse illustration: {err}");
            None
        }
    }
}
