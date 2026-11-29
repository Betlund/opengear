//! Profiles page: multiple locally stored configuration profiles, with the
//! mouse holding only the profile that was applied last.

use std::rc::Rc;

use gtk::prelude::*;

use crate::app::{self, AppState, SharedState};
use crate::i18n::{t, tf};
use crate::ui::pages::{format_active_cpi, format_hz};
use crate::ui::widgets;
use crate::ui::UiHandles;

pub struct ProfilesPage {
    pub root: gtk::ScrolledWindow,
    list: gtk::Box,
    header_actions: gtk::Box,
}

impl ProfilesPage {
    pub fn build(_state: &SharedState, _syncing: Rc<std::cell::Cell<bool>>) -> Self {
        let (root, content) = widgets::page_container();

        let header_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .build();
        header_row.append(&widgets::page_header("profiles.title", "profiles.desc"));

        let spacer = gtk::Box::builder().hexpand(true).build();
        header_row.append(&spacer);

        let header_actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .valign(gtk::Align::Start)
            .build();

        let import_button = gtk::Button::with_label(t("profiles.import_device"));
        import_button.add_css_class("flat");
        import_button.connect_clicked(|_| {
            let Some(window) = crate::ui::main_window() else {
                return;
            };
            let default_name = format!("{} {}", t("profiles.new_name"), "OP1");
            crate::ui::dialogs::prompt_text(
                &window,
                t("profiles.import_device"),
                t("profiles.name_label"),
                &default_name,
                t("profiles.import_device"),
                move |value| app::import_profile_from_device(&value),
            );
        });
        header_actions.append(&import_button);

        let new_button = gtk::Button::with_label(t("profiles.new"));
        new_button.add_css_class("suggested-action");
        new_button.connect_clicked(|_| {
            let Some(window) = crate::ui::main_window() else {
                return;
            };
            let count = crate::ui::with_state(|state| state.profiles.profiles().len());
            let default_name = format!("{} {}", t("profiles.new_name"), count + 1);
            crate::ui::dialogs::prompt_text(
                &window,
                t("profiles.new"),
                t("profiles.name_label"),
                &default_name,
                t("profiles.new"),
                move |value| app::create_profile(&value),
            );
        });
        header_actions.append(&new_button);
        header_row.append(&header_actions);
        content.append(&header_row);

        let list = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .build();
        content.append(&list);

        Self {
            root,
            list,
            header_actions,
        }
    }

    pub fn refresh(&self, _ui: &Rc<UiHandles>, state: &AppState) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }

        let active_id = state.profiles.active_id().map(str::to_string);
        let profiles: Vec<crate::profiles::Profile> = state.profiles.profiles().to_vec();
        if profiles.is_empty() {
            let empty = gtk::Label::builder()
                .label(t("profiles.empty"))
                .css_classes(["dim-label"])
                .margin_top(24)
                .build();
            self.list.append(&empty);
        }
        for profile in profiles {
            let card = self.build_profile_card(state, &profile, active_id.as_deref());
            self.list.append(&card);
        }
        let _ = &self.header_actions;
    }

    fn build_profile_card(
        &self,
        state: &AppState,
        profile: &crate::profiles::Profile,
        active_id: Option<&str>,
    ) -> gtk::Box {
        let is_active = active_id == Some(profile.id.as_str());
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(14)
            .css_classes(["card", "og-profile-card"])
            .build();
        if is_active {
            card.add_css_class("active");
        }

        let icon_name = if is_active {
            widgets::resolve_icon(&["object-select-symbolic", "emblem-ok-symbolic"])
        } else {
            widgets::resolve_icon(&["emblem-documents-symbolic", "folder-documents-symbolic"])
        };
        let avatar = widgets::icon_avatar(icon_name, 40);
        if is_active {
            avatar.add_css_class("accent");
        }
        card.append(&avatar);

        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let name_row = widgets::hbox(8);
        let name_label = gtk::Label::builder()
            .label(&profile.name)
            .xalign(0.0)
            .css_classes(["heading"])
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        name_row.append(&name_label);
        if is_active {
            name_row.append(&widgets::chip(t("profiles.applied")));
        }
        text.append(&name_row);

        let config = &profile.config;
        let summary = tf(
            "profiles.stage_summary",
            &[
                ("cpi", &format_active_cpi(config)),
                ("hz", &format_hz(config.polling_hz)),
            ],
        );
        let subtitle = gtk::Label::builder()
            .label(summary)
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build();
        text.append(&subtitle);
        if profile.validate().is_err() {
            let invalid = widgets::chip(t("profiles.invalid"));
            invalid.add_css_class("error");
            invalid.set_halign(gtk::Align::Start);
            text.append(&invalid);
        } else if profile.updated_unix > 0 {
            let updated = gtk::Label::builder()
                .label(tf(
                    "profiles.updated_at",
                    &[("when", &format_timestamp(profile.updated_unix))],
                ))
                .xalign(0.0)
                .css_classes(["dim-label", "caption"])
                .build();
            text.append(&updated);
        }
        if !profile.notes.is_empty() {
            let notes = gtk::Label::builder()
                .label(&profile.notes)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["dim-label", "caption"])
                .build();
            text.append(&notes);
        }
        card.append(&text);

        let apply_button = gtk::Button::with_label(t("profiles.activate"));
        if is_active {
            apply_button.add_css_class("flat");
        } else {
            apply_button.add_css_class("suggested-action");
        }
        apply_button.set_sensitive(state.can_apply() || !state.device.connected);
        {
            let profile_id = profile.id.clone();
            apply_button.connect_clicked(move |_| {
                app::apply_profile_now(&profile_id);
            });
        }
        card.append(&apply_button);

        let menu_button = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .css_classes(["flat"])
            .build();
        let menu = gio::Menu::new();
        menu.append(Some(t("profiles.rename")), Some("profile.rename"));
        menu.append(Some(t("profiles.duplicate")), Some("profile.duplicate"));
        menu.append(Some(t("common.delete")), Some("profile.delete"));
        menu_button.set_menu_model(Some(&menu));

        let action_group = gio::SimpleActionGroup::new();
        let profile_id = profile.id.clone();
        let profile_name = profile.name.clone();

        let rename_action = gio::SimpleAction::new("rename", None);
        {
            let profile_id = profile_id.clone();
            let profile_name = profile_name.clone();
            rename_action.connect_activate(move |_, _| {
                let Some(window) = crate::ui::main_window() else {
                    return;
                };
                let profile_id = profile_id.clone();
                crate::ui::dialogs::prompt_text(
                    &window,
                    t("profiles.rename"),
                    t("profiles.name_label"),
                    &profile_name,
                    t("common.save"),
                    move |value| app::rename_profile(&profile_id, &value),
                );
            });
        }
        action_group.add_action(&rename_action);

        let duplicate_action = gio::SimpleAction::new("duplicate", None);
        {
            let profile_id = profile_id.clone();
            duplicate_action.connect_activate(move |_, _| {
                app::duplicate_profile(&profile_id);
            });
        }
        action_group.add_action(&duplicate_action);

        let delete_action = gio::SimpleAction::new("delete", None);
        {
            let profile_id = profile_id.clone();
            let profile_name = profile_name.clone();
            delete_action.connect_activate(move |_, _| {
                if let Some(window) = crate::ui::main_window() {
                    let body = tf("profiles.delete_confirm_body", &[("name", &profile_name)]);
                    let profile_id = profile_id.clone();
                    crate::ui::dialogs::confirm(
                        &window,
                        t("profiles.delete_confirm_title"),
                        &body,
                        t("common.delete"),
                        true,
                        move || app::delete_profile(&profile_id),
                    );
                }
            });
        }
        action_group.add_action(&delete_action);

        menu_button.insert_action_group("profile", Some(&action_group));
        card.append(&menu_button);
        card
    }
}

/// Format a unix timestamp for display in the profile list.
fn format_timestamp(unix: i64) -> String {
    if unix <= 0 {
        return t("common.never").to_string();
    }
    match glib::DateTime::from_unix_utc(unix) {
        Ok(datetime) => match datetime.to_local() {
            Ok(local) => local
                .format("%Y-%m-%d %H:%M")
                .map(|s| s.to_string())
                .unwrap_or_default(),
            Err(_) => String::new(),
        },
        Err(_) => String::new(),
    }
}
