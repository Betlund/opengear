//! Main window shell: header bar, sidebar, page stack and their callbacks.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use libadwaita::prelude::*;

use crate::app::{self, AppState, PageId, SharedState};
use crate::i18n::{self, t};
use crate::ui::pages::Pages;
use crate::ui::{dialogs, widgets, UiHandles};

/// Build the main window and return its widget handles.
pub fn build(application: &gtk::Application, state: SharedState) -> Rc<UiHandles> {
    register_actions(application);

    // Development/testing hook: OPGEAR_WINDOW_SIZE=900x620 lets the
    // screenshot pipeline verify narrow layouts; production uses the default.
    let (default_width, default_height) = std::env::var("OPGEAR_WINDOW_SIZE")
        .ok()
        .and_then(|spec| {
            let (width, height) = spec.split_once('x')?;
            Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
        })
        .unwrap_or((1120, 780));

    let window = libadwaita::ApplicationWindow::builder()
        .application(application)
        .title("OpenGear")
        .default_width(default_width)
        .default_height(default_height)
        .width_request(760)
        .height_request(560)
        .build();

    let split_view = libadwaita::OverlaySplitView::builder()
        .min_sidebar_width(232.0)
        .max_sidebar_width(232.0)
        .sidebar_position(gtk::PackType::Start)
        .build();

    // ---- sidebar --------------------------------------------------------
    let sidebar = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .css_classes(["og-sidebar"])
        .build();

    let nav_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .css_classes(["navigation-sidebar"])
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    nav_list.set_activate_on_single_click(true);

    let mut sidebar_rows = Vec::new();
    for page in PageId::ALL {
        if page == PageId::Firmware && !cfg!(feature = "firmware-updater") {
            // Firmware page stays visible but explains that this build has it
            // disabled; keep the sidebar layout stable.
        }
        let row_box = widgets::hbox(10);
        row_box.append(&widgets::icon(
            widgets::resolve_icon(page.icon_candidates()),
            17,
        ));
        row_box.append(
            &gtk::Label::builder()
                .label(t(page.title_key()))
                .xalign(0.0)
                .build(),
        );
        let row = gtk::ListBoxRow::builder().child(&row_box).build();
        row.set_activatable(true);
        nav_list.append(&row);
        sidebar_rows.push(row);
    }

    let branding = widgets::hbox(8);
    branding.set_margin_top(12);
    branding.set_margin_bottom(6);
    branding.set_margin_start(14);
    branding.set_margin_end(14);
    if let Some(paintable) = app_icon() {
        let image = gtk::Image::builder().pixel_size(22).build();
        image.set_paintable(Some(&paintable));
        branding.append(&image);
    }
    branding.append(
        &gtk::Label::builder()
            .label("OpenGear")
            .xalign(0.0)
            .css_classes(["heading"])
            .build(),
    );
    sidebar.append(&branding);

    let nav_scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .child(&nav_list)
        .vexpand(true)
        .build();
    sidebar.append(&nav_scroller);

    // Device status footer.
    let status_dot = widgets::status_dot();
    let status_label = gtk::Label::builder()
        .label(t("device.disconnected"))
        .xalign(0.0)
        .css_classes(["caption"])
        .build();
    let status_sub_label = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .max_width_chars(22)
        .css_classes(["dim-label", "caption"])
        .build();
    let status_text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(0)
        .hexpand(true)
        .build();
    status_text.append(&status_label);
    status_text.append(&status_sub_label);
    let status_box = widgets::hbox(8);
    status_box.set_margin_top(10);
    status_box.set_margin_bottom(12);
    status_box.set_margin_start(14);
    status_box.set_margin_end(14);
    status_box.append(&status_dot);
    status_box.append(&status_text);

    let rescan_button = gtk::Button::builder()
        .icon_name("view-refresh-symbolic")
        .tooltip_text(t("device.reconnect"))
        .css_classes(["flat"])
        .build();
    rescan_button.connect_clicked(|_| app::reconnect_device());
    status_box.append(&rescan_button);
    sidebar.append(&widgets::separator());
    sidebar.append(&status_box);
    split_view.set_sidebar(Some(&sidebar));

    // ---- content stack --------------------------------------------------
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(150)
        .hexpand(true)
        .vexpand(true)
        .build();

    let syncing = Rc::new(Cell::new(false));
    let pages = Pages::build(&state, Rc::clone(&syncing));
    for page in PageId::ALL {
        stack.add_named(&pages.root(page), Some(page.id()));
    }
    split_view.set_content(Some(&stack));

    // ---- header bar -----------------------------------------------------
    let toasts = libadwaita::ToastOverlay::new();
    toasts.set_child(Some(&split_view));

    let header = libadwaita::HeaderBar::new();
    let title = libadwaita::WindowTitle::new("OpenGear", "");
    header.set_title_widget(Some(&title));

    let sidebar_toggle = gtk::ToggleButton::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text(t("sidebar.toggle"))
        .active(true)
        .build();
    sidebar_toggle.add_css_class("flat");
    let sidebar_binding = sidebar_toggle
        .bind_property("active", &split_view, "show-sidebar")
        .sync_create()
        .bidirectional()
        .build();
    header.pack_start(&sidebar_toggle);

    let busy_spinner = gtk::Spinner::new();
    busy_spinner.set_visible(false);
    header.pack_end(&busy_spinner);

    let apply_button = gtk::Button::with_label(t("header.apply"));
    apply_button.add_css_class("suggested-action");
    apply_button.set_sensitive(false);
    apply_button.set_tooltip_text(Some(t("device.unsynced")));
    apply_button.connect_clicked(|_| app::apply_to_device());
    header.pack_end(&apply_button);

    // Profile quick-switch menu button.
    let profile_button = gtk::MenuButton::builder()
        .tooltip_text(t("header.profile"))
        .css_classes(["flat"])
        .build();
    let profile_box = widgets::hbox(6);
    let profile_label = gtk::Label::new(Some(""));
    profile_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    profile_label.set_max_width_chars(18);
    profile_box.append(&profile_label);
    profile_box.append(&widgets::icon("pan-down-symbolic", 12));
    profile_button.set_child(Some(&profile_box));
    let profile_popover = gtk::Popover::builder().has_arrow(true).build();
    profile_button.set_popover(Some(&profile_popover));
    header.pack_end(&profile_button);

    // Main menu.
    let menu_button = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text(t("header.menu"))
        .css_classes(["flat"])
        .build();
    let menu = gio::Menu::new();
    menu.append(Some(t("menu.about")), Some("app.about"));
    menu.append(Some(t("menu.reconnect")), Some("app.rescan"));
    menu.append(Some(t("menu.quit")), Some("app.quit"));
    menu_button.set_menu_model(Some(&menu));
    header.pack_end(&menu_button);

    let toolbar_view = libadwaita::ToolbarView::builder().content(&toasts).build();
    toolbar_view.add_top_bar(&header);
    window.set_content(Some(&toolbar_view));

    let handles = Rc::new(UiHandles {
        window: window.clone(),
        title,
        apply_button,
        busy_spinner,
        split_view: split_view.clone(),
        sidebar_list: nav_list.clone(),
        stack,
        toasts,
        profile_button,
        profile_popover,
        status_dot,
        status_label,
        status_sub_label,
        pages,
        syncing: Rc::clone(&syncing),
        _sidebar_binding: sidebar_binding,
    });

    // Keep a weak handle for the profile label so bottom callbacks can update it.
    {
        let profile_label = profile_label.clone();
        PROFILE_LABEL.with(|slot| *slot.borrow_mut() = Some(profile_label));
    }

    // ---- callbacks ------------------------------------------------------
    {
        let syncing = handles.syncing.clone();
        nav_list.connect_row_selected(move |_, row| {
            if syncing.get() {
                return;
            }
            let Some(row) = row else { return };
            let index = row.index();
            if let Some(page) = PageId::ALL.get(index as usize) {
                app::open_page(*page);
            }
        });
    }

    window.connect_close_request(move |_| {
        if app::with_state(|state| state.firmware.status.is_in_progress()) {
            crate::ui::toast(crate::i18n::t("firmware.flash_do_not_close"));
            return glib::Propagation::Stop;
        }
        app::with_state(|state| state.save_now());
        glib::Propagation::Proceed
    });

    window.present();
    handles
}

thread_local! {
    static PROFILE_LABEL: std::cell::RefCell<Option<gtk::Label>> = const { std::cell::RefCell::new(None) };
}

fn register_actions(application: &gtk::Application) {
    if application.lookup_action("about").is_none() {
        let about_action = gio::SimpleAction::new("about", None);
        let application_weak = application.downgrade();
        about_action.connect_activate(move |_, _| {
            let Some(application) = application_weak.upgrade() else {
                return;
            };
            if let Some(window) = application.active_window() {
                dialogs::show_about(&window);
            }
        });
        application.add_action(&about_action);
    }
    if application.lookup_action("rescan").is_none() {
        let rescan_action = gio::SimpleAction::new("rescan", None);
        rescan_action.connect_activate(|_, _| app::reconnect_device());
        application.add_action(&rescan_action);
    }
    if application.lookup_action("quit").is_none() {
        let quit_action = gio::SimpleAction::new("quit", None);
        let application_weak = application.downgrade();
        quit_action.connect_activate(move |_, _| {
            if let Some(application) = application_weak.upgrade() {
                application.quit();
            }
        });
        application.add_action(&quit_action);
    }
}

/// Update header, sidebar selection and device status widgets.
pub fn refresh_shell(handles: &Rc<UiHandles>, state: &AppState) {
    // Page selection.
    handles.stack.set_visible_child_name(state.page.id());
    if let Some(row) = handles.sidebar_list.row_at_index(page_index(state.page)) {
        if handles.sidebar_list.selected_row().as_ref() != Some(&row) {
            handles.sidebar_list.select_row(Some(&row));
        }
    }

    // Header: page title + device subtitle.
    handles.title.set_title(t(state.page.title_key()));

    // Header subtitle and apply button.
    let subtitle = if state.is_simulated() {
        format!("{} · {}", t("overview.hero_title"), t("device.simulated"))
    } else if state.device.connected {
        let version = state
            .version_string()
            .unwrap_or_else(|| t("device.unknown_version").to_string());
        format!(
            "{} · {} · {}",
            t("overview.hero_title"),
            version,
            t("device.connected")
        )
    } else {
        format!(
            "{} · {}",
            t("overview.hero_title"),
            t("device.disconnected")
        )
    };
    handles.title.set_subtitle(&subtitle);

    let draft_valid = state.draft.validate().is_ok();
    let can_apply = state.can_apply() && state.is_dirty() && draft_valid;
    log::debug!(
        "refresh: connected={} dirty={} busy={} can_apply={} device_config={}",
        state.device.connected,
        state.is_dirty(),
        state.busy,
        can_apply,
        state.device_config.is_some()
    );
    handles.apply_button.set_sensitive(can_apply);
    if !draft_valid {
        handles
            .apply_button
            .set_tooltip_text(Some(t("device.invalid_config")));
    } else {
        handles
            .apply_button
            .set_tooltip_text(Some(t("device.unsynced")));
    }
    if can_apply {
        handles.apply_button.add_css_class("suggested-action");
        handles.apply_button.remove_css_class("flat");
    } else {
        handles.apply_button.remove_css_class("suggested-action");
        handles.apply_button.add_css_class("flat");
    }
    handles.apply_button.set_label(if state.busy {
        t("header.busy")
    } else {
        t("header.apply")
    });
    handles.busy_spinner.set_visible(state.busy);
    if state.busy {
        handles.busy_spinner.start();
    } else {
        handles.busy_spinner.stop();
    }

    // Sidebar status.
    if state.device.connected {
        handles.status_dot.add_css_class("on");
        handles.status_dot.remove_css_class("off");
        handles.status_label.set_label(&format!(
            "{} · {}",
            t("device.connected"),
            state
                .version_string()
                .unwrap_or_else(|| t("device.unknown_version").to_string())
        ));
        let devnode = state
            .device
            .devnode
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        handles.status_sub_label.set_label(&devnode);
    } else {
        handles.status_dot.remove_css_class("on");
        handles.status_dot.add_css_class("off");
        handles.status_label.set_label(t("device.disconnected"));
        let sub = if state.device.bootloader_detected {
            t("device.bootloader")
        } else if state.device.permission_denied {
            t("device.no_permission")
        } else {
            t("device.not_found")
        };
        handles.status_sub_label.set_label(sub);
        handles
            .status_sub_label
            .set_tooltip_text(Some(&devnode_hint(&state.device)));
    }

    // Profile menu button.
    let profile_name = state.active_profile_name();
    PROFILE_LABEL.with(|slot| {
        if let Some(label) = slot.borrow().as_ref() {
            label.set_label(&profile_name);
        }
    });
    handles.profile_button.set_tooltip_text(Some(&format!(
        "{}: {}",
        t("header.profile"),
        profile_name
    )));
    rebuild_profile_popover(handles, state);
}

fn page_index(page: PageId) -> i32 {
    PageId::ALL
        .iter()
        .position(|candidate| *candidate == page)
        .map(|index| index as i32)
        .unwrap_or(0)
}

fn rebuild_profile_popover(handles: &Rc<UiHandles>, state: &AppState) {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .width_request(240)
        .build();

    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["navigation-sidebar"])
        .build();
    for profile in state.profiles.profiles() {
        let row_box = widgets::hbox(8);
        let is_active = state.profiles.active_id() == Some(profile.id.as_str());
        let check = widgets::icon(
            if is_active {
                widgets::resolve_icon(&["object-select-symbolic", "emblem-ok-symbolic"])
            } else {
                widgets::resolve_icon(&["non-starred-symbolic", "starred-symbolic"])
            },
            14,
        );
        if !is_active {
            check.set_opacity(0.0);
        }
        row_box.append(&check);
        row_box.append(
            &gtk::Label::builder()
                .label(&profile.name)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build(),
        );
        let row = gtk::ListBoxRow::builder().child(&row_box).build();
        let profile_id = profile.id.clone();
        row.connect_activate(move |_| {
            app::activate_profile(&profile_id);
        });
        list.append(&row);
        if is_active {
            list.select_row(Some(&row));
        }
    }
    content.append(&list);
    content.append(&widgets::separator());

    let manage_box = widgets::hbox(8);
    manage_box.set_margin_top(6);
    manage_box.set_margin_bottom(6);
    manage_box.set_margin_start(10);
    manage_box.set_margin_end(10);
    manage_box.append(&widgets::icon("emblem-documents-symbolic", 15));
    manage_box.append(
        &gtk::Label::builder()
            .label(t("profiles.title"))
            .xalign(0.0)
            .build(),
    );
    let manage_button = gtk::Button::builder()
        .child(&manage_box)
        .css_classes(["flat"])
        .build();
    {
        let popover = handles.profile_popover.clone();
        manage_button.connect_clicked(move |_| {
            popover.popdown();
            app::open_page(PageId::Profiles);
        });
    }
    content.append(&manage_button);

    let new_box = widgets::hbox(8);
    new_box.set_margin_top(6);
    new_box.set_margin_bottom(6);
    new_box.set_margin_start(10);
    new_box.set_margin_end(10);
    new_box.append(&widgets::icon("list-add-symbolic", 15));
    new_box.append(
        &gtk::Label::builder()
            .label(t("profiles.new"))
            .xalign(0.0)
            .build(),
    );
    let new_button = gtk::Button::builder()
        .child(&new_box)
        .css_classes(["flat"])
        .build();
    {
        let popover = handles.profile_popover.clone();
        let window = handles.window.clone();
        let default_name = format!(
            "{} {}",
            t("profiles.new_name"),
            state.profiles.profiles().len() + 1
        );
        new_button.connect_clicked(move |_| {
            popover.popdown();
            let window = window.clone();
            let name = default_name.clone();
            dialogs::prompt_text(
                &window,
                t("profiles.new"),
                t("profiles.name_label"),
                &name,
                t("profiles.new"),
                move |value| app::create_profile(&value),
            );
        });
    }
    content.append(&new_button);

    handles.profile_popover.set_child(Some(&content));
}

/// Expose a localized header title for a page.
pub fn page_title(page: PageId) -> &'static str {
    i18n::t(page.title_key())
}

/// Embedded application icon used in the sidebar branding.
fn app_icon() -> Option<gtk::gdk::Texture> {
    let bytes = glib::Bytes::from_static(include_bytes!(
        "../../assets/io.github.opengear.OpenGear.png"
    ));
    match gtk::gdk::Texture::from_bytes(&bytes) {
        Ok(texture) => Some(texture),
        Err(err) => {
            log::warn!("could not load app icon: {err}");
            None
        }
    }
}

fn devnode_hint(device: &crate::app::worker::DeviceState) -> String {
    if device.bootloader_detected {
        return t("device.bootloader_hint").to_string();
    }
    device
        .devnode
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| t("device.not_found_hint").to_string())
}
