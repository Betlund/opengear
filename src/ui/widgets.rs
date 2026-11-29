//! Small reusable GTK/libadwaita widget helpers shared by the pages.

use gtk::prelude::*;
use libadwaita::prelude::*;

/// Scrollable page with a centred content column, the idiomatic libadwaita
/// layout for preference-style pages.
pub fn page_container() -> (gtk::ScrolledWindow, gtk::Box) {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(24)
        .margin_top(24)
        .margin_bottom(36)
        .margin_start(18)
        .margin_end(18)
        .build();

    let clamp = libadwaita::Clamp::builder()
        .maximum_size(860)
        .tightening_threshold(700)
        .child(&content)
        .build();

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_width(false)
        .child(&clamp)
        .vexpand(true)
        .build();
    (scroller, content)
}

/// Page title + description block used at the top of custom pages.
pub fn page_header(title_key: &str, description_key: &str) -> gtk::Box {
    let title = gtk::Label::builder()
        .label(crate::i18n::t(title_key))
        .xalign(0.0)
        .css_classes(["title-1"])
        .build();
    let description = gtk::Label::builder()
        .label(crate::i18n::t(description_key))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label", "body"])
        .build();
    let bx = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    bx.append(&title);
    bx.append(&description);
    bx
}

/// A rounded "card" container with standard Adwaita card styling.
pub fn card(child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let bx = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build();
    bx.add_css_class("card");
    bx.append(child);
    bx
}

/// Medium-emphasis card with a custom CSS class (e.g. hero / stat).
pub fn styled_card(class: &str, child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let bx = card(child);
    bx.add_css_class(class);
    bx
}

/// Small pill chip.
pub fn chip(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes(["og-chip"])
        .build()
}

/// Two-line stat widget: big value on top of a dim label.
pub fn stat(label: &str, value: &str) -> (gtk::Box, gtk::Label) {
    let value_label = gtk::Label::builder()
        .label(value)
        .xalign(0.0)
        .css_classes(["title-2", "og-stat-value"])
        .build();
    let label = gtk::Label::builder()
        .label(label)
        .xalign(0.0)
        .css_classes(["dim-label", "caption", "og-stat-label"])
        .build();
    let bx = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    bx.append(&value_label);
    bx.append(&label);
    bx.add_css_class("og-stat");
    (bx, value_label)
}

/// A small coloured status dot.
pub fn status_dot() -> gtk::Label {
    gtk::Label::builder()
        .label("●")
        .css_classes(["og-status-dot"])
        .valign(gtk::Align::Center)
        .build()
}

/// Horizontal spacing helper.
pub fn hbox(spacing: i32) -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(spacing)
        .valign(gtk::Align::Center)
        .build()
}

/// Vertical spacing helper.
pub fn vbox(spacing: i32) -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(spacing)
        .build()
}

/// Resolve the first installed icon from a list of theme candidates.
///
/// Different icon themes (Adwaita, Breeze, ...) ship different sets of GNOME
/// symbolic icons. Pages pass a primary name plus fallbacks so the sidebar never
/// renders a broken-image icon on an unfamiliar theme.
pub fn resolve_icon(candidates: &'static [&'static str]) -> &'static str {
    if let Some(display) = gtk::gdk::Display::default() {
        let theme = gtk::IconTheme::for_display(&display);
        for name in candidates {
            if theme.has_icon(name) {
                return name;
            }
        }
    }
    candidates[0]
}

/// A symbolic icon with standard sizing.
pub fn icon(name: &str, size: i32) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(name)
        .pixel_size(size)
        .valign(gtk::Align::Center)
        .build()
}

/// Round icon "avatar" used in rows and headers.
pub fn icon_avatar(name: &str, size: i32) -> gtk::Box {
    let image = icon(name, (size as f64 * 0.5) as i32);
    let bx = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .width_request(size)
        .height_request(size)
        .css_classes(["og-avatar"])
        .build();
    bx.append(&image);
    bx
}

/// Simple horizontal separator.
pub fn separator() -> gtk::Separator {
    gtk::Separator::builder()
        .orientation(gtk::Orientation::Horizontal)
        .build()
}

/// Read-only monospace value label (device paths, versions, ...).
pub fn mono_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .selectable(true)
        .css_classes(["dim-label", "monospace", "caption"])
        .build()
}

/// Add an adwaita preferences group with a title.
pub fn preferences_group(title_key: &str) -> libadwaita::PreferencesGroup {
    libadwaita::PreferencesGroup::builder()
        .title(crate::i18n::t(title_key))
        .build()
}

/// Create an action row with title, optional subtitle and an arbitrary suffix.
pub fn action_row(
    title: &str,
    subtitle: Option<&str>,
    suffix: Option<&impl IsA<gtk::Widget>>,
) -> libadwaita::ActionRow {
    let row = libadwaita::ActionRow::builder().title(title).build();
    if let Some(subtitle) = subtitle {
        row.set_subtitle(subtitle);
    }
    if let Some(suffix) = suffix {
        row.add_suffix(suffix);
    }
    row
}

/// Combine a label and a suffix widget into a horizontal box, used as a suffix
/// in {@link action_row}.
pub fn label_with_suffix(label: &str, suffix: &impl IsA<gtk::Widget>) -> gtk::Box {
    let bx = hbox(8);
    bx.append(
        &gtk::Label::builder()
            .label(label)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    bx.append(suffix);
    bx
}

/// Wrap a widget in a window-level header bar with title and cancel/confirm
/// buttons. Used by custom dialogs.
pub fn dialog_shell(
    parent: &impl IsA<gtk::Window>,
    title: &str,
    confirm_label: &str,
    confirm_destructive: bool,
) -> (
    gtk::Window,
    libadwaita::ToolbarView,
    libadwaita::HeaderBar,
    gtk::Button,
) {
    let window = gtk::Window::builder()
        .transient_for(parent)
        .modal(true)
        .destroy_with_parent(true)
        .default_width(420)
        .build();
    window.set_title(Some(title));

    let header = libadwaita::HeaderBar::new();
    let cancel_button = gtk::Button::with_label(crate::i18n::t("common.cancel"));
    header.pack_start(&cancel_button);

    let confirm_button = gtk::Button::with_label(confirm_label);
    if confirm_destructive {
        confirm_button.add_css_class("destructive-action");
    } else {
        confirm_button.add_css_class("suggested-action");
    }
    header.pack_end(&confirm_button);

    let toolbar_view = libadwaita::ToolbarView::builder().build();
    toolbar_view.add_top_bar(&header);
    window.set_child(Some(&toolbar_view));
    (window, toolbar_view, header, confirm_button)
}

/// Convenience: create a `gtk::StringList` from string slices.
pub fn string_list(items: &[&str]) -> gtk::StringList {
    gtk::StringList::new(items)
}

/// Set the label of a combo row from a list of strings.
pub fn combo_row(title_key: &str, subtitle_key: Option<&str>) -> libadwaita::ComboRow {
    let row = libadwaita::ComboRow::builder()
        .title(crate::i18n::t(title_key))
        .build();
    if let Some(subtitle_key) = subtitle_key {
        row.set_subtitle(crate::i18n::t(subtitle_key));
    }
    row
}

/// Minimal modal dialog with a single Close button, used by editor dialogs that
/// apply changes live (no OK/Cancel semantics).
pub fn simple_dialog(
    parent: &impl IsA<gtk::Window>,
    title: &str,
    width: i32,
) -> (gtk::Window, libadwaita::ToolbarView) {
    let window = gtk::Window::builder()
        .transient_for(parent)
        .modal(true)
        .destroy_with_parent(true)
        .default_width(width)
        .build();
    window.set_title(Some(title));
    let header = libadwaita::HeaderBar::new();
    let close_button = gtk::Button::with_label(crate::i18n::t("common.close"));
    header.pack_end(&close_button);
    let toolbar_view = libadwaita::ToolbarView::builder().build();
    toolbar_view.add_top_bar(&header);
    window.set_child(Some(&toolbar_view));
    let window_for_close = window.clone();
    close_button.connect_clicked(move |_| window_for_close.close());
    (window, toolbar_view)
}
