//! Modal firmware update dialog.
//!
//! While an update is running the main window is made insensitive and this
//! dialog holds the only interactive controls. It cannot be closed until the
//! state machine has finished (successfully or not) and the result page is
//! shown. Only after the user acknowledges the result is the main window
//! re-enabled, so the application never releases the UI while the device is
//! still in an unknown state.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use crate::i18n::t;

#[derive(Clone)]
struct DialogWidgets {
    window: gtk::Window,
    progress: gtk::ProgressBar,
    status: gtk::Label,
    spinner: gtk::Spinner,
    phase: gtk::Label,
    target: gtk::Label,
    warning: gtk::Label,
    header_title: gtk::Label,
    result_area: gtk::Box,
    result_title: gtk::Label,
    result_label: gtk::Label,
    close_button: gtk::Button,
}

thread_local! {
    static DIALOG: RefCell<Option<Rc<DialogWidgets>>> = const { RefCell::new(None) };
    static FINISHED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Show the modal update dialog and disable the main window.
pub fn show(target_version: &str) {
    let Some(parent) = crate::ui::main_window() else {
        return;
    };
    parent.set_sensitive(false);
    FINISHED.with(|flag| flag.set(false));

    let window = gtk::Window::builder()
        .transient_for(&parent)
        .modal(true)
        .resizable(false)
        .deletable(false)
        .default_width(540)
        .build();
    window.set_title(Some(t("firmware.flash_title")));

    let header = libadwaita::HeaderBar::new();
    header.set_show_end_title_buttons(false);
    header.set_show_start_title_buttons(false);
    let header_title = gtk::Label::builder()
        .label(t("firmware.flash_title"))
        .build();
    header.set_title_widget(Some(&header_title));

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(28)
        .margin_end(28)
        .build();

    let spinner = gtk::Spinner::new();
    spinner.set_size_request(40, 40);
    spinner.start();
    spinner.set_halign(gtk::Align::Center);
    content.append(&spinner);

    let target_label = gtk::Label::builder()
        .label(crate::i18n::tf(
            "firmware.flash_target",
            &[("version", target_version.trim_start_matches(['v', 'V']))],
        ))
        .css_classes(["title-4"])
        .wrap(true)
        .build();
    content.append(&target_label);

    let phase = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .css_classes(["dim-label", "caption"])
        .build();
    content.append(&phase);

    let progress = gtk::ProgressBar::builder()
        .show_text(true)
        .fraction(0.0)
        .build();
    progress.add_css_class("og-flash-progress");
    content.append(&progress);

    let status = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label", "caption"])
        .build();
    content.append(&status);

    let warning_label = gtk::Label::builder()
        .label(t("firmware.flash_do_not_close"))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["og-flash-warning", "caption"])
        .build();
    content.append(&warning_label);

    let result_area = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .build();
    let result_title = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .wrap(true)
        .css_classes(["title-3"])
        .build();
    let result_label = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .wrap(true)
        .css_classes(["body"])
        .build();
    result_area.append(&result_title);
    result_area.append(&result_label);
    result_area.set_visible(false);
    content.append(&result_area);

    let close_button = gtk::Button::with_label(t("firmware.close"));
    close_button.add_css_class("suggested-action");
    close_button.set_halign(gtk::Align::End);
    close_button.set_visible(false);
    content.append(&close_button);

    let toolbar_view = libadwaita::ToolbarView::builder().content(&content).build();
    toolbar_view.add_top_bar(&header);
    window.set_child(Some(&toolbar_view));

    // Never close the dialog while the update is in flight. Once finished, a
    // close cleans up the modal state (the window itself stays hidden until the
    // widget tree is dropped, so the cleanup happens here rather than in
    // `destroy`).
    window.connect_close_request(|_| {
        if FINISHED.with(|flag| flag.get()) {
            cleanup();
            glib::Propagation::Proceed
        } else {
            glib::Propagation::Stop
        }
    });

    let widgets = Rc::new(DialogWidgets {
        window: window.clone(),
        progress,
        status,
        spinner,
        phase,
        target: target_label.clone(),
        warning: warning_label.clone(),
        header_title,
        result_area,
        result_title,
        result_label,
        close_button: close_button.clone(),
    });
    DIALOG.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&widgets)));

    {
        let widgets = Rc::clone(&widgets);
        close_button.connect_clicked(move |_| {
            FINISHED.with(|flag| flag.set(true));
            widgets.window.close();
        });
    }
    window.connect_destroy(|_| cleanup());

    window.present();
}

/// Update the running dialog with a progress event.
pub fn update(percent: f64, phase: &str, message: &str) {
    DIALOG.with(|slot| {
        if let Some(dialog) = slot.borrow().as_ref() {
            dialog
                .progress
                .set_fraction((percent / 100.0).clamp(0.0, 1.0));
            dialog
                .progress
                .set_text(Some(&format!("{}%", percent.round() as i64)));
            dialog.phase.set_label(phase);
            dialog.status.set_label(message);
        }
    });
}

/// Finish the dialog with either success or an error message.
pub fn finish(result: Result<String, String>) {
    FINISHED.with(|flag| flag.set(true));
    DIALOG.with(|slot| {
        let Some(dialog) = slot.borrow().clone() else {
            return;
        };
        dialog.spinner.stop();
        dialog.spinner.set_visible(false);
        dialog.result_area.set_visible(true);
        dialog.close_button.set_visible(true);
        dialog.phase.set_visible(false);
        dialog.status.set_visible(false);
        dialog.warning.set_visible(false);
        dialog.target.set_visible(false);
        match result {
            Ok(version) => {
                dialog.progress.set_fraction(1.0);
                dialog.progress.set_text(Some("100%"));
                dialog.result_title.set_label(t("firmware.done_title"));
                dialog.header_title.set_label(t("firmware.done_title"));
                dialog.result_label.set_label(&crate::i18n::tf(
                    "firmware.done_body",
                    &[("version", &version)],
                ));
                dialog.result_label.remove_css_class("error");
                dialog.result_title.remove_css_class("error");
            }
            Err(message) => {
                dialog.progress.set_visible(false);
                dialog.result_title.set_label(t("firmware.failed_title"));
                dialog.header_title.set_label(t("firmware.failed_title"));
                dialog.result_title.add_css_class("error");
                dialog.result_label.set_label(&message);
                dialog.result_label.add_css_class("error");
            }
        }
        dialog.close_button.grab_focus();
    });
}

/// Whether an update dialog is currently open.
pub fn is_open() -> bool {
    DIALOG.with(|slot| slot.borrow().is_some())
}

/// Test hook: close the dialog as if the user pressed Close (only meaningful
/// once the update has finished).
#[cfg(feature = "firmware-updater")]
pub fn close_now() {
    FINISHED.with(|flag| flag.set(true));
    let close_button = DIALOG.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|dialog| dialog.close_button.clone())
    });
    if let Some(close_button) = close_button {
        close_button.emit_clicked();
    }
}

/// Re-enable the main window and forget the dialog. Idempotent.
fn cleanup() {
    let had_dialog = DIALOG.with(|slot| {
        let had = slot.borrow().is_some();
        *slot.borrow_mut() = None;
        had
    });
    if !had_dialog {
        return;
    }
    if let Some(parent) = crate::ui::main_window() {
        parent.set_sensitive(true);
    }
    crate::app::reconnect_device();
}

/// Test hook: capture the dialog to a PNG (used by the simulated self-test).
#[cfg(feature = "firmware-updater")]
pub fn capture(path: &std::path::Path) -> Result<(), String> {
    let window = DIALOG.with(|slot| slot.borrow().as_ref().map(|dialog| dialog.window.clone()));
    match window {
        Some(window) => crate::ui::capture_widget(&window, path),
        None => Err("firmware dialog is not open".into()),
    }
}
