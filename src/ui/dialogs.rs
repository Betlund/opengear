//! Dialog helpers: text prompts, destructive confirmations and the About window.

use gtk::prelude::*;
use libadwaita::prelude::*;

use crate::i18n::t;

/// Show a modal single-line text prompt.
pub fn prompt_text(
    parent: &impl IsA<gtk::Window>,
    title: &str,
    label: &str,
    initial: &str,
    accept_label: &str,
    on_accept: impl Fn(String) + 'static,
) -> gtk::Window {
    let (window, toolbar_view, _header, confirm_button) =
        super::widgets::dialog_shell(parent, title, accept_label, false);

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    let field_label = gtk::Label::builder()
        .label(label)
        .xalign(0.0)
        .css_classes(["dim-label", "caption"])
        .build();
    let entry = gtk::Entry::builder()
        .text(initial)
        .activates_default(true)
        .build();
    content.append(&field_label);
    content.append(&entry);
    toolbar_view.set_content(Some(&content));

    let window_for_confirm = window.clone();
    let entry_for_confirm = entry.clone();
    let on_accept = std::rc::Rc::new(std::cell::RefCell::new(Some(on_accept)));
    confirm_button.connect_clicked(move |_| {
        let text = entry_for_confirm.text().to_string().trim().to_string();
        if text.is_empty() {
            return;
        }
        if let Some(callback) = on_accept.borrow_mut().take() {
            callback(text);
        }
        window_for_confirm.close();
    });
    let window_for_activate = window.clone();
    let confirm_for_activate = confirm_button.clone();
    entry.connect_activate(move |_| {
        confirm_for_activate.emit_clicked();
        let _ = &window_for_activate;
    });

    window.present();
    entry.grab_focus();
    window
}

/// Show a modal confirmation dialog. `on_confirm` runs only when accepted.
pub fn confirm(
    parent: &impl IsA<gtk::Window>,
    heading: &str,
    body: &str,
    action_label: &str,
    destructive: bool,
    on_confirm: impl Fn() + 'static,
) {
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", t("common.cancel"));
    dialog.add_response("confirm", action_label);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance(
        "confirm",
        if destructive {
            libadwaita::ResponseAppearance::Destructive
        } else {
            libadwaita::ResponseAppearance::Suggested
        },
    );
    let window: &gtk::Window = parent.as_ref();
    let parent_widget: gtk::Widget = window.clone().upcast();
    dialog.choose(
        Some(&parent_widget),
        None::<&gio::Cancellable>,
        move |response: glib::GString| {
            if response == "confirm" {
                on_confirm();
            }
        },
    );
}

/// Show the About window.
pub fn show_about(parent: &impl IsA<gtk::Window>) -> libadwaita::AboutWindow {
    let about = libadwaita::AboutWindow::builder()
        .transient_for(parent)
        .modal(true)
        .application_name("OpenGear")
        .application_icon("input-mouse-symbolic")
        .developer_name(t("about.developer"))
        .developers(vec!["OpenGear contributors".to_string()])
        .version(env!("CARGO_PKG_VERSION"))
        .comments(t("about.comments"))
        .license_type(gtk::License::MitX11)
        .copyright("© 2026 OpenGear contributors")
        .build();
    about.present();
    about
}

/// Confirmation dialog for firmware updates. The destructive action stays
/// disabled until the user ticks the risk acknowledgement checkbox.
#[cfg(feature = "firmware-updater")]
pub fn confirm_firmware_update(
    parent: &impl IsA<gtk::Window>,
    version: &str,
    on_confirm: impl Fn() + 'static,
) -> gtk::Window {
    let (window, toolbar_view, _header, confirm_button) = super::widgets::dialog_shell(
        parent,
        t("firmware.confirm_title"),
        t("firmware.start"),
        true,
    );
    window.set_default_width(520);

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    let body = gtk::Label::builder()
        .label(t("firmware.confirm_body"))
        .wrap(true)
        .xalign(0.0)
        .css_classes(["body"])
        .build();
    let warning = gtk::Label::builder()
        .label(t("firmware.enter_bootloader_warning"))
        .wrap(true)
        .xalign(0.0)
        .css_classes(["og-flash-warning", "caption"])
        .build();
    let version_label = gtk::Label::builder()
        .label(crate::i18n::tf(
            "firmware.available",
            &[("version", version)],
        ))
        .wrap(true)
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let acknowledge = gtk::CheckButton::builder()
        .label(t("firmware.confirm_checkbox"))
        .build();
    content.append(&version_label);
    content.append(&body);
    content.append(&warning);
    content.append(&acknowledge);
    toolbar_view.set_content(Some(&content));

    confirm_button.set_sensitive(false);
    {
        let confirm_button = confirm_button.clone();
        acknowledge.connect_toggled(move |check| {
            confirm_button.set_sensitive(check.is_active());
        });
    }

    {
        let window = window.clone();
        let on_confirm = std::rc::Rc::new(std::cell::RefCell::new(Some(on_confirm)));
        confirm_button.connect_clicked(move |_| {
            if let Some(callback) = on_confirm.borrow_mut().take() {
                callback();
            }
            window.close();
        });
    }

    window.present();
    window
}
