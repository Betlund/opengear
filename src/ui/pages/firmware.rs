//! Firmware page.
//!
//! The updater is opt-in at build time (`--features firmware-updater`). The
//! default build shows a notice and contains no bootloader code path. When the
//! feature is enabled, this page checks the official Endgame Gear download page,
//! downloads the official updater archive, extracts the embedded firmware image,
//! and only then offers the (explicitly confirmed) update.

use std::rc::Rc;

use gtk::prelude::*;

#[cfg(feature = "firmware-updater")]
use crate::app::FirmwareStatus;
use crate::app::{AppState, SharedState};
use crate::i18n::t;
use crate::ui::widgets;
use crate::ui::UiHandles;

pub struct FirmwarePage {
    pub root: gtk::ScrolledWindow,
    current_value: gtk::Label,
    source_label: gtk::Label,
    #[cfg(feature = "firmware-updater")]
    feature: FeatureWidgets,
}

#[cfg(feature = "firmware-updater")]
struct FeatureWidgets {
    check_button: gtk::Button,
    status_label: gtk::Label,
    progress: gtk::ProgressBar,
    progress_label: gtk::Label,
    progress_box: gtk::Box,
    reinstall_box: gtk::Box,
    reinstall_button: gtk::Button,
    available_box: gtk::Box,
    available_label: gtk::Label,
    install_button: gtk::Button,
    details_label: gtk::Label,
}

impl FirmwarePage {
    #[allow(clippy::needless_return)]
    pub fn build(_state: &SharedState, _syncing: Rc<std::cell::Cell<bool>>) -> Self {
        let (root, content) = widgets::page_container();
        content.append(&widgets::page_header(
            "firmware.title",
            "firmware.page_hint",
        ));

        // ---- installed firmware -----------------------------------------
        let current_card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["card"])
            .build();
        let current_caption = gtk::Label::builder()
            .label(t("firmware.current"))
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build();
        let current_value = gtk::Label::builder()
            .label("—")
            .xalign(0.0)
            .css_classes(["title-1"])
            .build();
        let source_label = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .build();
        current_card.append(&current_caption);
        current_card.append(&current_value);
        current_card.append(&source_label);
        content.append(&current_card);

        #[cfg(feature = "firmware-updater")]
        {
            let update_card = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(12)
                .css_classes(["card"])
                .build();
            let action_row = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(12)
                .build();
            let status_label = gtk::Label::builder()
                .label(t("firmware.check"))
                .xalign(0.0)
                .hexpand(true)
                .wrap(true)
                .css_classes(["dim-label"])
                .build();
            let check_button = gtk::Button::with_label(t("firmware.check"));
            check_button.add_css_class("suggested-action");
            check_button.set_valign(gtk::Align::Center);
            check_button.connect_clicked(|_| crate::app::firmware_check_for_update());
            action_row.append(&status_label);
            action_row.append(&check_button);
            update_card.append(&action_row);

            let reinstall_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(10)
                .build();
            let reinstall_hint = gtk::Label::builder()
                .label(t("firmware.reinstall_hint"))
                .xalign(0.0)
                .wrap(true)
                .hexpand(true)
                .css_classes(["dim-label", "caption"])
                .build();
            let reinstall_button = gtk::Button::with_label(t("firmware.reinstall"));
            reinstall_button.add_css_class("flat");
            reinstall_button.connect_clicked(|_| crate::app::firmware_request_reinstall());
            reinstall_box.append(&reinstall_hint);
            reinstall_box.append(&reinstall_button);
            reinstall_box.set_visible(false);
            update_card.append(&reinstall_box);

            let progress_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(6)
                .build();
            let progress = gtk::ProgressBar::builder()
                .show_text(true)
                .fraction(0.0)
                .build();
            progress.add_css_class("og-flash-progress");
            let progress_label = gtk::Label::builder()
                .label("")
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label", "caption"])
                .build();
            progress_box.append(&progress);
            progress_box.append(&progress_label);
            progress_box.set_visible(false);
            update_card.append(&progress_box);
            content.append(&update_card);

            // ---- update available --------------------------------------
            let available_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(10)
                .css_classes(["og-firmware-available"])
                .build();
            let available_label = gtk::Label::builder()
                .label("")
                .xalign(0.0)
                .wrap(true)
                .css_classes(["heading"])
                .build();
            let details_label = gtk::Label::builder()
                .label("")
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label", "caption"])
                .build();
            let install_button = gtk::Button::with_label(t("firmware.download"));
            install_button.add_css_class("destructive-action");
            install_button.set_halign(gtk::Align::Start);
            install_button.connect_clicked(|_| crate::app::firmware_request_install());
            available_box.append(&available_label);
            available_box.append(&details_label);
            available_box.append(&install_button);
            available_box.set_visible(false);
            content.append(&available_box);

            let safety = gtk::Label::builder()
                .label(t("firmware.safety"))
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label", "caption"])
                .build();
            content.append(&safety);

            return Self {
                root,
                current_value,
                source_label,
                feature: FeatureWidgets {
                    check_button,
                    status_label,
                    progress,
                    progress_label,
                    progress_box,
                    reinstall_box,
                    reinstall_button,
                    available_box,
                    available_label,
                    install_button,
                    details_label,
                },
            };
        }

        #[cfg(not(feature = "firmware-updater"))]
        {
            let disabled_card = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(6)
                .css_classes(["card"])
                .build();
            let disabled_label = gtk::Label::builder()
                .label(t("firmware.disabled"))
                .xalign(0.0)
                .css_classes(["heading"])
                .build();
            let hint = gtk::Label::builder()
                .label(t("firmware.build_hint"))
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label", "caption"])
                .build();
            disabled_card.append(&disabled_label);
            disabled_card.append(&hint);
            content.append(&disabled_card);

            let safety = gtk::Label::builder()
                .label(t("firmware.safety"))
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label", "caption"])
                .build();
            content.append(&safety);

            return Self {
                root,
                current_value,
                source_label,
            };
        }
    }

    pub fn refresh(&self, _ui: &Rc<UiHandles>, state: &AppState) {
        let version = state
            .version_string()
            .unwrap_or_else(|| t("firmware.unknown_version").to_string());
        self.current_value.set_label(&version);
        self.source_label
            .set_label(if cfg!(feature = "firmware-updater") {
                t("firmware.source_official")
            } else {
                ""
            });

        #[cfg(feature = "firmware-updater")]
        self.refresh_feature(state);
    }

    #[cfg(feature = "firmware-updater")]
    fn refresh_feature(&self, state: &AppState) {
        let feature = &self.feature;
        let busy = state.busy || state.firmware.status.is_in_progress();
        feature
            .check_button
            .set_sensitive(state.device.connected && !state.firmware.checking && !busy);

        let status_text = match &state.firmware.status {
            FirmwareStatus::Idle => {
                if let Some(error) = &state.firmware.error {
                    crate::i18n::tf("firmware.check_failed", &[("error", error)])
                } else {
                    t("firmware.check").to_string()
                }
            }
            FirmwareStatus::UpToDate => t("firmware.up_to_date").to_string(),
            FirmwareStatus::Available => match &state.firmware.target_version {
                Some(version) => crate::i18n::tf("firmware.available", &[("version", version)]),
                None => t("firmware.check").to_string(),
            },
            FirmwareStatus::Downloading => t("firmware.downloading").to_string(),
            FirmwareStatus::Verifying => t("firmware.verifying_image").to_string(),
            FirmwareStatus::Flashing { phase, .. } => phase.clone(),
            FirmwareStatus::Finished { .. } => t("firmware.done_title").to_string(),
            FirmwareStatus::Failed { message } => {
                crate::i18n::tf("firmware.failed_body", &[("error", message)])
            }
        };
        let status_text = if state.device.bootloader_detected {
            t("device.bootloader_hint").to_string()
        } else {
            status_text
        };
        feature.status_label.set_label(&status_text);
        feature.status_label.remove_css_class("error");
        if matches!(state.firmware.status, FirmwareStatus::Failed { .. }) {
            feature.status_label.add_css_class("error");
        }

        let downloading = matches!(
            state.firmware.status,
            FirmwareStatus::Downloading | FirmwareStatus::Verifying
        );
        let flashing = matches!(state.firmware.status, FirmwareStatus::Flashing { .. });
        feature.progress_box.set_visible(downloading || flashing);
        if downloading {
            feature.progress.pulse();
            feature.progress_label.set_label(t("firmware.downloading"));
        } else if let FirmwareStatus::Flashing {
            percent,
            phase,
            message,
        } = &state.firmware.status
        {
            feature
                .progress
                .set_fraction((percent / 100.0).clamp(0.0, 1.0));
            feature
                .progress
                .set_text(Some(&format!("{}%", percent.round() as i64)));
            feature
                .progress_label
                .set_label(&format!("{phase} {message}"));
        }

        // Reinstall is offered when the device already runs the newest firmware
        // (the common case for validating the updater on a real mouse).
        let up_to_date = matches!(state.firmware.status, FirmwareStatus::UpToDate);
        feature.reinstall_box.set_visible(up_to_date);
        if up_to_date {
            feature
                .reinstall_button
                .set_sensitive(state.device.connected && !busy && !state.firmware.checking);
        }

        let available = matches!(state.firmware.status, FirmwareStatus::Available);
        feature.available_box.set_visible(available);
        if available {
            let version = state
                .firmware
                .target_version
                .clone()
                .unwrap_or_else(|| t("firmware.unknown_version").to_string());
            feature.available_label.set_label(&crate::i18n::tf(
                "firmware.available",
                &[("version", &version)],
            ));
            feature.details_label.set_label(t("firmware.page_hint"));
            feature
                .install_button
                .set_sensitive(state.device.connected && !busy);
        }
    }
}
