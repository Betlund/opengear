//! Settings page: appearance, language, behaviour, device diagnostics and about.

use std::rc::Rc;

use gtk::prelude::*;
use libadwaita::prelude::*;

use crate::app::{self, AppState, SharedState};
use crate::i18n::{t, tf};
use crate::settings::{Language, ThemeMode};
use crate::ui::{dialogs, widgets, UiHandles};

pub struct SettingsPage {
    pub root: libadwaita::PreferencesPage,
    syncing: Rc<std::cell::Cell<bool>>,
    theme_combo: libadwaita::ComboRow,
    language_combo: libadwaita::ComboRow,
    apply_switch: libadwaita::SwitchRow,
    interval_spin: libadwaita::SpinRow,
    devnode_value: gtk::Label,
    version_value: gtk::Label,
    simulation_banner: libadwaita::Banner,
    update_status_row: libadwaita::ActionRow,
    update_check_button: gtk::Button,
    update_progress: gtk::ProgressBar,
    update_progress_label: gtk::Label,
    update_progress_box: gtk::Box,
    update_available_box: gtk::Box,
    update_available_label: gtk::Label,
    update_notes_label: gtk::Label,
    update_install_button: gtk::Button,
    update_result_box: gtk::Box,
    update_result_label: gtk::Label,
    update_manual_row: libadwaita::ActionRow,
    update_restart_button: gtk::Button,
}

impl SettingsPage {
    pub fn build(_state: &SharedState, syncing: Rc<std::cell::Cell<bool>>) -> Self {
        let page = libadwaita::PreferencesPage::new();

        let simulation_banner = libadwaita::Banner::builder()
            .title(t("settings.simulation"))
            .build();
        simulation_banner.set_revealed(false);

        // ---- appearance --------------------------------------------------
        let appearance = widgets::preferences_group("settings.appearance");
        let theme_combo = widgets::combo_row("settings.theme", Some("settings.theme_desc"));
        theme_combo.set_model(Some(&gtk::StringList::new(&[
            t("settings.theme.system"),
            t("settings.theme.light"),
            t("settings.theme.dark"),
        ])));
        {
            let syncing = syncing.clone();
            theme_combo.connect_selected_notify(move |combo| {
                if syncing.get() {
                    return;
                }
                let theme = match combo.selected() {
                    1 => ThemeMode::Light,
                    2 => ThemeMode::Dark,
                    _ => ThemeMode::System,
                };
                app::set_theme(theme);
            });
        }
        appearance.add(&theme_combo);

        let language_combo =
            widgets::combo_row("settings.language", Some("settings.language_desc"));
        language_combo.set_model(Some(&gtk::StringList::new(&[
            t("settings.language.system"),
            t("settings.language.en"),
            t("settings.language.zh"),
        ])));
        {
            let syncing = syncing.clone();
            language_combo.connect_selected_notify(move |combo| {
                if syncing.get() {
                    return;
                }
                let language = match combo.selected() {
                    1 => Language::English,
                    2 => Language::Chinese,
                    _ => Language::System,
                };
                app::set_language(language);
            });
        }
        appearance.add(&language_combo);
        page.add(&appearance);

        // ---- behaviour ---------------------------------------------------
        let behavior = widgets::preferences_group("settings.behavior");
        let apply_switch = libadwaita::SwitchRow::builder()
            .title(t("settings.apply_on_switch"))
            .subtitle(t("settings.apply_on_switch_desc"))
            .build();
        {
            let syncing = syncing.clone();
            apply_switch.connect_active_notify(move |row| {
                if syncing.get() {
                    return;
                }
                app::set_apply_on_switch(row.is_active());
            });
        }
        behavior.add(&apply_switch);

        let interval_adjustment = gtk::Adjustment::new(
            1500.0,
            crate::settings::MIN_POLL_INTERVAL_MS as f64,
            crate::settings::MAX_POLL_INTERVAL_MS as f64,
            100.0,
            500.0,
            0.0,
        );
        let interval_spin = libadwaita::SpinRow::builder()
            .title(t("settings.poll_interval"))
            .subtitle(t("settings.poll_interval_desc"))
            .adjustment(&interval_adjustment)
            .digits(0)
            .numeric(true)
            .build();
        {
            let syncing = syncing.clone();
            interval_spin.connect_value_notify(move |row| {
                if syncing.get() {
                    return;
                }
                let value = row.value().round().clamp(
                    crate::settings::MIN_POLL_INTERVAL_MS as f64,
                    crate::settings::MAX_POLL_INTERVAL_MS as f64,
                ) as u64;
                app::set_scan_interval(value);
            });
        }
        behavior.add(&interval_spin);
        page.add(&behavior);

        // ---- device ------------------------------------------------------
        let device = widgets::preferences_group("settings.device");
        let devnode_row = libadwaita::ActionRow::builder()
            .title(t("device.devnode"))
            .build();
        let devnode_value = gtk::Label::builder()
            .label("—")
            .css_classes(["dim-label", "monospace", "caption"])
            .build();
        devnode_row.add_suffix(&devnode_value);
        device.add(&devnode_row);

        let vid_row = libadwaita::ActionRow::builder()
            .title(t("device.vid_pid"))
            .build();
        vid_row.add_suffix(
            &gtk::Label::builder()
                .label("3367:1978")
                .css_classes(["dim-label", "monospace", "caption"])
                .build(),
        );
        device.add(&vid_row);

        let version_row = libadwaita::ActionRow::builder()
            .title(t("device.version"))
            .build();
        let version_value = gtk::Label::builder()
            .label("—")
            .css_classes(["dim-label", "monospace", "caption"])
            .build();
        version_row.add_suffix(&version_value);
        device.add(&version_row);

        let rescan_row = libadwaita::ActionRow::builder()
            .title(t("device.reconnect"))
            .build();
        rescan_row.add_prefix(&widgets::icon("view-refresh-symbolic", 16));
        rescan_row.set_activatable(true);
        rescan_row.connect_activated(|_| app::reconnect_device());
        device.add(&rescan_row);

        let udev_command = udev_install_command();
        let udev_row = libadwaita::ActionRow::builder()
            .title(t("settings.udev_rule"))
            .subtitle(t("settings.udev_hint_long"))
            .build();
        let copy_button = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text(t("settings.copy"))
            .css_classes(["flat"])
            .build();
        {
            let udev_command = udev_command.clone();
            copy_button.connect_clicked(move |_| {
                if let Some(display) = gtk::gdk::Display::default() {
                    display.clipboard().set_text(&udev_command);
                    crate::ui::toast(t("settings.copied"));
                }
            });
        }
        udev_row.add_suffix(&copy_button);
        device.add(&udev_row);

        let command_row = libadwaita::ActionRow::builder()
            .title(t("settings.udev_install"))
            .subtitle(escape_markup(&udev_command))
            .build();
        command_row.set_subtitle_lines(2);
        device.add(&command_row);

        let config_row = libadwaita::ActionRow::builder()
            .title(t("settings.config_dir"))
            .subtitle(app::config_directory().display().to_string())
            .build();
        let open_button = gtk::Button::builder()
            .icon_name("folder-open-symbolic")
            .tooltip_text(t("settings.open"))
            .css_classes(["flat"])
            .build();
        open_button.connect_clicked(|_| {
            let uri = format!("file://{}", app::config_directory().display());
            if let Err(err) =
                gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>)
            {
                log::warn!("could not open config directory: {err}");
            }
        });
        config_row.add_suffix(&open_button);
        device.add(&config_row);
        page.add(&device);

        // ---- software update --------------------------------------------
        let update_group = widgets::preferences_group("settings.su_section");
        update_group.set_description(Some(t("settings.su_desc")));

        let update_current_row = libadwaita::ActionRow::builder()
            .title(t("settings.su_current"))
            .subtitle(env!("CARGO_PKG_VERSION"))
            .build();
        update_group.add(&update_current_row);

        let update_repo_row = libadwaita::ActionRow::builder()
            .title(t("settings.su_repo"))
            .subtitle("Betlund/opengear")
            .build();
        let repo_link = gtk::LinkButton::builder()
            .label(t("settings.su_open_release"))
            .uri("https://github.com/Betlund/opengear/releases")
            .css_classes(["flat"])
            .build();
        update_repo_row.add_suffix(&repo_link);
        update_group.add(&update_repo_row);

        let update_status_row = libadwaita::ActionRow::builder()
            .title(t("settings.su_prompt"))
            .build();
        update_status_row.set_subtitle_lines(3);
        let update_check_button = gtk::Button::with_label(t("settings.su_check"));
        update_check_button.add_css_class("suggested-action");
        update_check_button.set_valign(gtk::Align::Center);
        update_check_button.connect_clicked(|_| {
            crate::app::software_update::check_for_updates();
        });
        update_status_row.add_suffix(&update_check_button);
        update_group.add(&update_status_row);

        let update_progress_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        let update_progress = gtk::ProgressBar::builder()
            .show_text(true)
            .fraction(0.0)
            .build();
        update_progress.add_css_class("og-flash-progress");
        let update_progress_label = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .build();
        update_progress_box.append(&update_progress);
        update_progress_box.append(&update_progress_label);
        update_progress_box.set_visible(false);
        update_group.add(&update_progress_box);

        let update_available_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .build();
        let update_available_label = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["heading"])
            .build();
        let update_notes_label = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["dim-label", "caption"])
            .build();
        let update_install_button = gtk::Button::with_label(t("settings.su_download"));
        update_install_button.add_css_class("suggested-action");
        update_install_button.set_halign(gtk::Align::Start);
        update_install_button.connect_clicked(|_| {
            crate::app::software_update::install_update();
        });
        update_available_box.append(&update_available_label);
        update_available_box.append(&update_notes_label);
        update_available_box.append(&update_install_button);
        update_available_box.set_visible(false);
        update_group.add(&update_available_box);

        let update_result_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .build();
        let update_result_label = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        let update_manual_row = libadwaita::ActionRow::builder()
            .title(t("settings.su_manual_cmd"))
            .build();
        update_manual_row.set_subtitle_lines(2);
        let update_copy_button = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text(t("settings.su_copy_cmd"))
            .css_classes(["flat"])
            .build();
        {
            let update_manual_row = update_manual_row.clone();
            update_copy_button.connect_clicked(move |_| {
                if let Some(display) = gtk::gdk::Display::default() {
                    if let Some(command) = update_manual_row.subtitle() {
                        display.clipboard().set_text(&command);
                        crate::ui::toast(t("settings.copied"));
                    }
                }
            });
        }
        update_manual_row.add_suffix(&update_copy_button);
        update_manual_row.set_visible(false);
        let update_restart_button = gtk::Button::with_label(t("settings.su_restart"));
        update_restart_button.add_css_class("suggested-action");
        update_restart_button.set_halign(gtk::Align::Start);
        update_restart_button.set_visible(false);
        update_restart_button.connect_clicked(|_| {
            crate::app::software_update::restart_application();
        });
        update_result_box.append(&update_result_label);
        update_result_box.append(&update_restart_button);
        update_result_box.set_visible(false);
        update_group.add(&update_result_box);
        update_group.add(&update_manual_row);
        page.add(&update_group);

        // ---- about -------------------------------------------------------
        let about_group = widgets::preferences_group("settings.about_section");
        let about_row = libadwaita::ActionRow::builder()
            .title(t("settings.about_open"))
            .subtitle(format!("OpenGear {}", env!("CARGO_PKG_VERSION")))
            .build();
        about_row.add_prefix(&widgets::icon("help-about-symbolic", 16));
        about_row.set_activatable(true);
        about_row.connect_activated(|_| {
            if let Some(window) = crate::ui::main_window() {
                dialogs::show_about(&window);
            }
        });
        about_group.add(&about_row);

        let license_row = libadwaita::ActionRow::builder()
            .title(t("settings.license"))
            .build();
        license_row.add_suffix(
            &gtk::Label::builder()
                .label("MIT")
                .css_classes(["dim-label", "caption"])
                .build(),
        );
        about_group.add(&license_row);
        page.add(&about_group);

        let outer = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        outer.append(&simulation_banner);
        let clamp = libadwaita::Clamp::builder()
            .maximum_size(860)
            .child(&page)
            .build();
        // PreferencesPage already scrolls; keep the banner above it.
        let _ = clamp;

        Self {
            root: page,
            syncing,
            theme_combo,
            language_combo,
            apply_switch,
            interval_spin,
            devnode_value,
            version_value,
            simulation_banner,
            update_status_row,
            update_check_button,
            update_progress,
            update_progress_label,
            update_progress_box,
            update_available_box,
            update_available_label,
            update_notes_label,
            update_install_button,
            update_result_box,
            update_result_label,
            update_manual_row,
            update_restart_button,
        }
    }

    pub fn refresh(&self, _ui: &Rc<UiHandles>, state: &AppState) {
        let settings = &state.settings;
        crate::ui::without_signals(&self.syncing, || {
            self.theme_combo.set_selected(match settings.theme {
                ThemeMode::System => 0,
                ThemeMode::Light => 1,
                ThemeMode::Dark => 2,
            });
            self.language_combo.set_selected(match settings.language {
                Language::System => 0,
                Language::English => 1,
                Language::Chinese => 2,
            });
            self.apply_switch
                .set_active(settings.apply_profile_immediately);
            self.interval_spin
                .set_value(settings.device_poll_interval_ms as f64);
        });

        let devnode = state
            .device
            .devnode
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "—".to_string());
        self.devnode_value.set_label(&devnode);
        let version = state
            .version_string()
            .unwrap_or_else(|| t("device.unknown_version").to_string());
        self.version_value.set_label(&version);

        // ---- software update state --------------------------------------
        let update = &state.app_update;
        let busy = update.status.is_busy();
        self.update_check_button.set_sensitive(!busy);
        self.update_install_button.set_sensitive(!busy);
        let status_text = match &update.status {
            crate::app::software_update::AppUpdateStatus::Idle => {
                if let Some(install) = &update.install {
                    match install {
                        crate::app_update::InstallOutcome::Installed { version, .. } => {
                            tf("settings.su_installed", &[("version", version)])
                        }
                        crate::app_update::InstallOutcome::SavedForManualInstall { .. } => {
                            t("settings.su_manual_saved").to_string()
                        }
                    }
                } else {
                    t("settings.su_prompt").to_string()
                }
            }
            crate::app::software_update::AppUpdateStatus::Checking => {
                t("settings.su_checking").to_string()
            }
            crate::app::software_update::AppUpdateStatus::UpToDate => {
                t("settings.su_up_to_date").to_string()
            }
            crate::app::software_update::AppUpdateStatus::NoPublishedRelease => {
                t("settings.su_no_release").to_string()
            }
            crate::app::software_update::AppUpdateStatus::Available => update
                .release
                .as_ref()
                .map(|release| tf("settings.su_available", &[("version", &release.version)]))
                .unwrap_or_else(|| t("settings.su_prompt").to_string()),
            crate::app::software_update::AppUpdateStatus::Downloading => {
                t("settings.su_downloading").to_string()
            }
            crate::app::software_update::AppUpdateStatus::Failed(error) => {
                tf("settings.su_failed", &[("error", error)])
            }
        };
        self.update_status_row.set_title(&status_text);
        self.update_check_button.set_label(t("settings.su_check"));

        let downloading = matches!(
            update.status,
            crate::app::software_update::AppUpdateStatus::Downloading
        );
        self.update_progress_box.set_visible(downloading);
        if downloading {
            let (done, total) = update.progress.unwrap_or((0, 0));
            if total > 0 {
                self.update_progress
                    .set_fraction((done as f64 / total as f64).clamp(0.0, 1.0));
            } else {
                self.update_progress.pulse();
            }
            self.update_progress_label.set_label(&tf(
                "settings.su_progress",
                &[
                    ("done", &(done / 1024).to_string()),
                    ("total", &(total / 1024).to_string()),
                ],
            ));
        }

        let show_available = update.release.is_some()
            && !downloading
            && update.install.is_none()
            && matches!(
                update.status,
                crate::app::software_update::AppUpdateStatus::Available
            );
        self.update_available_box.set_visible(show_available);
        if let Some(release) = update.release.as_ref().filter(|_| show_available) {
            self.update_available_label.set_label(&tf(
                "settings.su_available",
                &[("version", &release.version)],
            ));
            let size_kib = release.asset_size.div_ceil(1024);
            let mut notes = String::new();
            if !release.published_at.is_empty() {
                notes.push_str(&tf(
                    "settings.su_published",
                    &[(
                        "date",
                        &release.published_at.chars().take(10).collect::<String>(),
                    )],
                ));
                notes.push('\n');
            }
            notes.push_str(&tf("settings.su_size", &[("size", &size_kib.to_string())]));
            if !release.notes.trim().is_empty() {
                notes.push_str("\n\n");
                notes.push_str(t("settings.su_notes"));
                notes.push_str(":\n");
                notes.push_str(release.notes.trim());
            }
            self.update_notes_label.set_label(&notes);
        }

        let show_result = update.install.is_some() && !downloading;
        self.update_result_box.set_visible(show_result);
        if show_result {
            let install = update.install.as_ref().expect("checked above");
            let (text, command, installed) = match install {
                crate::app_update::InstallOutcome::Installed { version, .. } => (
                    tf("settings.su_installed", &[("version", version)]),
                    None,
                    true,
                ),
                crate::app_update::InstallOutcome::SavedForManualInstall { .. } => {
                    let command = crate::app_update::manual_install_command(install);
                    (t("settings.su_manual_saved").to_string(), command, false)
                }
            };
            self.update_result_label.set_label(&text);
            self.update_manual_row.set_visible(command.is_some());
            if let Some(command) = command {
                self.update_manual_row.set_subtitle(&command);
                self.update_manual_row.set_tooltip_text(Some(&command));
            }
            self.update_restart_button.set_visible(installed);
        }

        self.simulation_banner.set_revealed(state.is_simulated());
    }
}

/// Escape a plain string so it can be passed to libadwaita rows, which parse
/// their title/subtitle as Pango markup.
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn udev_install_command() -> String {
    let candidates = [
        "/usr/local/share/opengear/60-opengear.rules",
        concat!(env!("CARGO_MANIFEST_DIR"), "/data/60-opengear.rules"),
    ];
    let rule_path = candidates
        .iter()
        .find(|path| std::path::Path::new(path).exists())
        .copied()
        .unwrap_or(candidates[1]);
    format!(
        "sudo install -m 644 {rule_path} /etc/udev/rules.d/60-opengear.rules && sudo udevadm control --reload-rules && sudo udevadm trigger"
    )
}

/// Keep the compiler aware of `tf` usage for future localisation of this page.
#[allow(dead_code)]
fn unused() {
    let _ = tf("settings.version", &[]);
}
