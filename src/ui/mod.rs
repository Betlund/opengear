//! GTK4 / libadwaita user interface.
//!
//! The UI is rebuilt when the language changes; otherwise widgets are kept and
//! [`refresh`] re-renders their values from [`crate::app::AppState`].

pub mod dialogs;
#[cfg(feature = "firmware-updater")]
pub mod firmware_dialog;
pub mod pages;
pub mod widgets;
pub mod window;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;

use crate::app::{self, AppState, Options, PageId, SharedState};
use crate::i18n;

/// Handles to the widgets that [`refresh`] updates. Rendering is centralised
/// here instead of scattering update calls across callbacks.
pub struct UiHandles {
    pub window: libadwaita::ApplicationWindow,
    pub title: libadwaita::WindowTitle,
    pub apply_button: gtk::Button,
    pub busy_spinner: gtk::Spinner,
    pub split_view: libadwaita::OverlaySplitView,
    pub sidebar_list: gtk::ListBox,
    pub stack: gtk::Stack,
    pub toasts: libadwaita::ToastOverlay,
    pub profile_button: gtk::MenuButton,
    pub profile_popover: gtk::Popover,
    pub status_dot: gtk::Label,
    pub status_label: gtk::Label,
    pub status_sub_label: gtk::Label,
    pub pages: pages::Pages,
    pub syncing: Rc<Cell<bool>>,
    /// Keeps the sidebar visibility binding alive (dropping it unbinds).
    pub _sidebar_binding: glib::Binding,
}

thread_local! {
    /// Strong reference keeps the widget handle tree (and therefore the window
    /// and its callbacks) alive for the lifetime of the process / UI generation.
    static HANDLES: RefCell<Option<Rc<UiHandles>>> = const { RefCell::new(None) };
    static CSS_LOADED: Cell<bool> = const { Cell::new(false) };
}

/// Load the stylesheet once per process.
pub fn load_css() {
    if CSS_LOADED.with(|loaded| loaded.replace(true)) {
        return;
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("../../assets/style.css"));
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

pub fn set_handles(handles: &Rc<UiHandles>) {
    HANDLES.with(|slot| {
        *slot.borrow_mut() = Some(Rc::clone(handles));
    });
}

pub fn handles() -> Option<Rc<UiHandles>> {
    HANDLES.with(|slot| slot.borrow().clone())
}

pub fn main_window() -> Option<libadwaita::ApplicationWindow> {
    handles().map(|handles| handles.window.clone())
}

/// Build the main window. Called on startup and when the language changes.
pub fn build_main_window(application: &gtk::Application, state: SharedState) {
    let built = window::build(application, state);
    set_handles(&built);
    refresh_with(&built);
}

/// Rebuild the UI (used after switching the interface language).
pub fn rebuild_window() {
    let Some(old) = handles() else {
        return;
    };
    let state = app::state();
    let Some(application) = app::application() else {
        return;
    };
    old.window.close();
    clear_handles();
    drop(old);
    let new_handles = window::build(&application, state);
    set_handles(&new_handles);
    apply_theme_to_window(&new_handles.window);
    refresh_with(&new_handles);
}

fn clear_handles() {
    HANDLES.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

/// Development/testing hook: open the header profile menu.
pub fn popup_profile_menu() -> bool {
    match handles() {
        Some(handles) => {
            handles.profile_button.popup();
            true
        }
        None => false,
    }
}

/// Development/testing hook: close the header profile menu.
pub fn close_profile_menu() {
    if let Some(handles) = handles() {
        handles.profile_popover.popdown();
    }
}

/// Development/testing hook: capture the header profile menu to a PNG.
pub fn capture_profile_menu(path: &std::path::Path) -> Result<(), String> {
    let handles = handles().ok_or("window is not available")?;
    capture_widget(&handles.profile_popover, path)
}

/// Development-only: programmatically change the performance polling-rate combo,
/// exercising the same callbacks a mouse click would.
pub fn debug_select_polling(index: u32) -> bool {
    match handles() {
        Some(handles) => handles.pages.debug_select_polling(index),
        None => false,
    }
}

/// Development-only: whether the header "Apply to Mouse" button is enabled.
pub fn debug_apply_enabled() -> bool {
    handles()
        .map(|handles| handles.apply_button.is_sensitive())
        .unwrap_or(false)
}

/// Re-render all dynamic UI state.
pub fn refresh() {
    if let Some(handles) = handles() {
        refresh_with(&handles);
    }
}

fn refresh_with(handles: &Rc<UiHandles>) {
    let state = app::state();
    // Defensive: never panic from a callback if a refresh somehow re-enters.
    let Ok(state) = state.try_borrow() else {
        log::warn!("ui refresh skipped: application state is already borrowed");
        return;
    };
    let previous = handles.syncing.replace(true);
    window::refresh_shell(handles, &state);
    handles.pages.refresh(handles, &state);
    handles.syncing.set(previous);
}

pub fn toast(message: &str) {
    if let Some(handles) = handles() {
        let toast = libadwaita::Toast::new(message);
        toast.set_timeout(3);
        handles.toasts.add_toast(toast);
    } else {
        log::info!("{message}");
    }
}

fn apply_theme_to_window(window: &libadwaita::ApplicationWindow) {
    // libadwaita handles the color scheme globally via AdwStyleManager; the
    // window itself only needs a redraw so custom CSS variables settle.
    window.queue_draw();
}

/// Development helper: walk through pages/themes, capture each rendered window
/// to PNG files inside the requested directory, then quit.
pub fn run_screenshot_sequence(options: Options) {
    let Some(dir) = options.screenshot_dir.clone() else {
        return;
    };
    let base = if dir.is_absolute() {
        dir
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(dir)
    };
    if let Err(err) = std::fs::create_dir_all(&base) {
        log::error!(
            "cannot create screenshot directory {}: {err}",
            base.display()
        );
        return;
    }

    glib::spawn_future_local(async move {
        glib::timeout_future(Duration::from_millis(900)).await;
        let themes = [
            ("light", libadwaita::ColorScheme::ForceLight),
            ("dark", libadwaita::ColorScheme::ForceDark),
        ];
        let pages_to_capture = [
            PageId::Overview,
            PageId::Performance,
            PageId::Buttons,
            PageId::Profiles,
            PageId::Settings,
            PageId::Firmware,
        ];
        let style_manager = libadwaita::StyleManager::default();
        for (theme_name, scheme) in themes {
            style_manager.set_color_scheme(scheme);
            for page in pages_to_capture {
                app::open_page(page);
                refresh();
                glib::timeout_future(Duration::from_millis(450)).await;
                let path = base.join(format!("{}-{}.png", page.id(), theme_name));
                match capture_window(&path) {
                    Ok(()) => log::info!("captured {}", path.display()),
                    Err(err) => log::error!("screenshot failed: {err}"),
                }
            }
        }
        glib::timeout_future(Duration::from_millis(300)).await;
        if let Some(application) = app::application() {
            application.quit();
        }
    });
}

/// Capture the application window itself (never the user's screen) to a PNG.
fn capture_window(path: &std::path::Path) -> Result<(), String> {
    let handles = handles().ok_or("window is not available")?;
    capture_widget(&handles.window, path)
}

/// Render any widget (a window included) to a PNG using GTK's own snapshotting.
pub fn capture_widget<T: IsA<gtk::Widget>>(
    widget: &T,
    path: &std::path::Path,
) -> Result<(), String> {
    let window = widget;
    let width = window.width() as f64;
    let height = window.height() as f64;
    if width < 1.0 || height < 1.0 {
        return Err("window has no size yet".into());
    }
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let snapshot = gtk::Snapshot::new();
    use gtk::gdk::prelude::PaintableExt;
    paintable.snapshot(&snapshot, width, height);
    let node = snapshot.to_node().ok_or("could not build render node")?;
    let native = window.native().ok_or("window is not realized")?;
    let renderer = native.renderer().ok_or("no GSK renderer")?;
    let viewport = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let texture = renderer.render_texture(&node, Some(&viewport));
    use gtk::gdk::prelude::TextureExt;
    texture
        .save_to_png(path)
        .map_err(|err| format!("failed to save {}: {err}", path.display()))
}

/// Convert a [`ThemeMode`](crate::settings::ThemeMode) into a libadwaita color scheme.
pub fn color_scheme_for(theme: crate::settings::ThemeMode) -> libadwaita::ColorScheme {
    match theme {
        crate::settings::ThemeMode::System => libadwaita::ColorScheme::Default,
        crate::settings::ThemeMode::Light => libadwaita::ColorScheme::ForceLight,
        crate::settings::ThemeMode::Dark => libadwaita::ColorScheme::ForceDark,
    }
}

/// Localized title for a page.
pub fn page_title(page: PageId) -> &'static str {
    i18n::t(page.title_key())
}

/// Access the app state from UI code.
pub fn state() -> SharedState {
    app::state()
}

/// Helper for pages: temporarily disable signal handlers while refreshing.
pub fn without_signals<T>(syncing: &Cell<bool>, f: impl FnOnce() -> T) -> T {
    let previous = syncing.replace(true);
    let result = f();
    syncing.set(previous);
    result
}

/// Convenience wrapper around [`AppState`] used by pages for read-only access.
pub fn with_state<T>(f: impl FnOnce(&AppState) -> T) -> T {
    let state = app::state();
    let borrowed = state.borrow();
    f(&borrowed)
}

/// Mutable state access from UI callbacks. The borrow is always released before
/// the caller refreshes the UI, avoiding re-entrant borrow panics.
pub fn with_state_mut<T>(f: impl FnOnce(&mut AppState) -> T) -> T {
    let state = app::state();
    let mut borrowed = state.borrow_mut();
    f(&mut borrowed)
}

// ---------------------------------------------------------------------------
// Firmware update UI entry points (opt-in feature only)
// ---------------------------------------------------------------------------

/// Called by the app layer when the worker reports flash progress.
#[cfg(feature = "firmware-updater")]
pub fn firmware_update_progress(percent: f64, phase: &str, message: &str) {
    if firmware_dialog::is_open() {
        firmware_dialog::update(percent, phase, message);
    }
}

/// Called by the app layer when the firmware update finished or failed.
#[cfg(feature = "firmware-updater")]
pub fn firmware_update_finished(result: Result<String, String>) {
    firmware_dialog::finish(result);
}
