//! Application wiring: global state, message pump, persistence and UI lifecycle.
//!
//! The GTK main thread owns [`AppState`]; all blocking device I/O happens on a
//! worker thread. UI callbacks mutate the state and then call [`crate::ui::refresh`],
//! which re-renders widget values from the state. This keeps rendering
//! declarative and avoids partially-updated widgets.

pub mod worker;

#[cfg(feature = "firmware-updater")]
pub mod flash;
pub mod software_update;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gtk::prelude::*;
use libadwaita::prelude::*;

use crate::i18n::{self, Lang};
use crate::profiles::{Profile, ProfileStore};
use crate::protocol::{ConfigReadback, DeviceEvent, MouseConfig};
use crate::settings::{Language, Settings, ThemeMode};

use worker::{DeviceCommand, DeviceMessage, DeviceState, DeviceWorker};

/// Page identifiers of the main window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageId {
    Overview,
    Performance,
    Buttons,
    Profiles,
    Firmware,
    Settings,
}

impl PageId {
    pub const ALL: [PageId; 6] = [
        PageId::Overview,
        PageId::Performance,
        PageId::Buttons,
        PageId::Profiles,
        PageId::Firmware,
        PageId::Settings,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Performance => "performance",
            Self::Buttons => "buttons",
            Self::Profiles => "profiles",
            Self::Firmware => "firmware",
            Self::Settings => "settings",
        }
    }

    pub fn title_key(self) -> &'static str {
        match self {
            Self::Overview => "nav.overview",
            Self::Performance => "nav.performance",
            Self::Buttons => "nav.buttons",
            Self::Profiles => "nav.profiles",
            Self::Firmware => "nav.firmware",
            Self::Settings => "nav.settings",
        }
    }

    /// Icon candidates for the sidebar, most specific first. The UI resolves
    /// the first one that exists in the current icon theme.
    pub fn icon_candidates(self) -> &'static [&'static str] {
        match self {
            Self::Overview => &["go-home-symbolic"],
            Self::Performance => &[
                "speedometer-symbolic",
                "power-profile-performance-symbolic",
                "system-run-symbolic",
            ],
            Self::Buttons => &["input-mouse-symbolic"],
            Self::Profiles => &["emblem-documents-symbolic", "folder-documents-symbolic"],
            Self::Firmware => &[
                "system-software-update-symbolic",
                "software-update-available-symbolic",
                "system-reboot-symbolic",
            ],
            Self::Settings => &["emblem-system-symbolic"],
        }
    }

    pub fn icon_name(self) -> &'static str {
        self.icon_candidates()[0]
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|page| page.id() == id)
    }
}

/// Parsed command line options.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub simulate: bool,
    pub page: Option<PageId>,
    pub theme: Option<ThemeMode>,
    pub language: Option<Language>,
    pub screenshot_dir: Option<PathBuf>,
    pub exit_after_ms: Option<u64>,
    /// Read-only hardware diagnostic mode; prints device state and exits.
    pub diagnose: bool,
    /// Read-only raw HID report probe (development aid for transport bugs).
    pub probe_config: bool,
    /// Read-only: dump raw input reports from the vendor interface for a few seconds.
    pub probe_events: bool,
    /// Development: exercise the performance page widgets programmatically.
    pub ui_test: bool,
    /// Development: check GitHub for a newer app release and exit.
    pub check_app_update: bool,
    /// Development: download and install the newest app release, then exit.
    pub install_app_update: bool,
    /// Hidden development mode: exercise core UI flows against the simulator.
    pub self_test: bool,
    /// Hidden development mode: exercise the firmware update flow end-to-end
    /// against the simulator (requires the `firmware-updater` feature).
    pub firmware_self_test: bool,
    /// Hidden development mode: run one live update check and report the result.
    pub firmware_check_test: bool,
    /// Hidden development mode: exercise the firmware failure path (simulated).
    pub firmware_failure_test: bool,
    /// Hidden development mode: stress page switches, theme/language rebuilds,
    /// profile switches and applies, then report memory growth.
    pub stress_test: bool,
    /// Hidden development mode: render the modal dialogs for visual inspection.
    pub dialog_preview: bool,
}

impl Options {
    pub fn parse() -> Self {
        let mut options = Self::default();
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--simulate" | "--sim" => options.simulate = true,
                "--page" => {
                    if let Some(value) = args.next() {
                        options.page = PageId::from_id(&value);
                    }
                }
                "--theme" => {
                    options.theme = args.next().and_then(|value| match value.as_str() {
                        "light" => Some(ThemeMode::Light),
                        "dark" => Some(ThemeMode::Dark),
                        "system" => Some(ThemeMode::System),
                        _ => None,
                    });
                }
                "--language" | "--lang" => {
                    options.language = args.next().and_then(|value| match value.as_str() {
                        "en" | "english" => Some(Language::English),
                        "zh" | "zh-cn" | "chinese" => Some(Language::Chinese),
                        "system" => Some(Language::System),
                        _ => None,
                    });
                }
                "--screenshot" => {
                    options.screenshot_dir = args.next().map(PathBuf::from);
                }
                "--exit-after" => {
                    options.exit_after_ms = args.next().and_then(|value| value.parse().ok());
                }
                "--diagnose" => options.diagnose = true,
                "--probe-config" => options.probe_config = true,
                "--probe-events" => options.probe_events = true,
                "--ui-test" => options.ui_test = true,
                "--check-app-update" => options.check_app_update = true,
                "--install-app-update" => options.install_app_update = true,
                "--self-test" => options.self_test = true,
                "--firmware-self-test" => options.firmware_self_test = true,
                "--firmware-check-test" => options.firmware_check_test = true,
                "--firmware-failure-test" => options.firmware_failure_test = true,
                "--stress-test" => options.stress_test = true,
                "--dialog-preview" => options.dialog_preview = true,
                "--version" | "-V" => {
                    println!("OpenGear {}", env!("CARGO_PKG_VERSION"));
                    std::process::exit(0);
                }
                "--help" | "-h" => {
                    println!(
                        "OpenGear {}\n\nUSAGE:\n    opengear [OPTIONS]\n\nOPTIONS:\n    --simulate             Run against a simulated mouse (no hardware access)\n    --page <id>            Open a specific page: overview|performance|buttons|profiles|firmware|settings\n    --theme <mode>         Override the theme: system|light|dark\n    --language <lang>      Override the language: system|en|zh\n    --diagnose             Print the detected device and its configuration, then exit (read-only)\n    --replace              Replace a running OpenGear instance (after rebuilding)\n    --probe-config         Development: dump the raw configuration-read report framing\n    --probe-events         Read-only: dump raw vendor input reports for 8 seconds\n    --ui-test              Development: programmatically exercise the polling-rate combo + apply\n    --check-app-update     Development: check GitHub Releases for a newer app build and exit\n    --install-app-update   Development: download/verify/install the newest app release and exit\n    --screenshot <dir>     Development: capture each page to <dir> and exit\n    --dialog-preview       Development: capture the modal dialogs to the screenshot directory\n    --self-test            Development: scripted simulator checks for the core flows\n    --firmware-self-test   Development: simulated firmware update end-to-end (updater build)\n    --firmware-failure-test Development: simulated firmware failure/recovery path (updater build)\n    --firmware-check-test  Development: one live update check against the vendor page\n    --stress-test          Development: UI rebuild/page-switch stress test\n    --exit-after <ms>      Development: quit after N milliseconds\n    -h, --help             Print help\n    -V, --version          Print version",
                        env!("CARGO_PKG_VERSION")
                    );
                    std::process::exit(0);
                }
                _ => log::warn!("unknown command line option: {arg}"),
            }
        }
        options
    }
}

/// Firmware updater UI state (kept here so the page can render from state).
#[derive(Debug, Default)]
pub struct FirmwareUi {
    pub checking: bool,
    /// Newest firmware release found on the official download page.
    #[cfg(feature = "firmware-updater")]
    pub latest: Option<crate::firmware::release::ReleaseInfo>,
    pub error: Option<String>,
    pub status: FirmwareStatus,
    /// Version the running update targets, used for the post-update check.
    pub target_version: Option<String>,
    /// Latest flash progress in percent.
    pub progress_percent: f64,
    /// Latest flash status message (English; shown as-is for diagnostics).
    pub progress_message: String,
}

#[derive(Debug, Default, Clone)]
pub enum FirmwareStatus {
    #[default]
    Idle,
    UpToDate,
    Available,
    Downloading,
    Verifying,
    Flashing {
        percent: f64,
        phase: String,
        message: String,
    },
    /// Update finished; waiting for the user to acknowledge the result.
    Finished {
        version: String,
    },
    Failed {
        message: String,
    },
}

impl FirmwareStatus {
    pub fn is_in_progress(&self) -> bool {
        matches!(
            self,
            Self::Downloading | Self::Verifying | Self::Flashing { .. }
        )
    }
}

/// Global application state (GTK main thread only).
pub struct AppState {
    pub settings: Settings,
    pub profiles: ProfileStore,
    pub lang: Lang,
    pub draft: MouseConfig,
    pub device_config: Option<ConfigReadback>,
    pub device: DeviceState,
    pub page: PageId,
    pub busy: bool,
    pub worker: Option<DeviceWorker>,
    pub firmware: FirmwareUi,
    pub app_update: software_update::AppUpdateUi,
    /// Set while an explicit "import from mouse" is in flight.
    pub pending_import: bool,
    /// When set, the next device configuration readback is saved as a new
    /// profile with this name instead of replacing the current draft.
    pub import_new_profile_name: Option<String>,
    /// Set while the worker is writing our draft to the device.
    pub pending_apply: bool,
    pub last_applied_profile: Option<String>,
    pub screenshot_mode: bool,
    /// Directory for development screenshots (also used by the simulated
    /// firmware self-test to capture the update dialog).
    pub screenshot_dir: Option<PathBuf>,
}

pub type SharedState = Rc<RefCell<AppState>>;

thread_local! {
    static APP_STATE: RefCell<Option<SharedState>> = const { RefCell::new(None) };
    static APP_HANDLE: RefCell<Option<gtk::Application>> = const { RefCell::new(None) };
    static SAVE_GEN: AtomicU64 = const { AtomicU64::new(0) };
}

impl AppState {
    fn new(options: &Options) -> Self {
        let mut settings = Settings::load();
        if let Some(theme) = options.theme {
            settings.theme = theme;
        }
        if let Some(language) = options.language {
            settings.language = language;
        }
        let lang = resolve_lang(&settings);
        i18n::set_language(lang);

        let profiles = ProfileStore::load();
        let draft = profiles
            .active_profile()
            .map(|profile| profile.config.clone())
            .unwrap_or_default();

        let firmware = FirmwareUi::default();

        let worker = match DeviceWorker::spawn(options.simulate, settings.device_poll_interval_ms) {
            Ok(worker) => {
                worker.set_scan_interval(settings.device_poll_interval_ms);
                Some(worker)
            }
            Err(error) => {
                log::error!("could not start the device worker thread: {error}");
                None
            }
        };

        Self {
            settings,
            profiles,
            lang,
            draft,
            device_config: None,
            device: DeviceState {
                simulated: options.simulate,
                ..Default::default()
            },
            page: options.page.unwrap_or(PageId::Overview),
            busy: false,
            worker,
            firmware,
            app_update: software_update::AppUpdateUi::default(),
            pending_import: false,
            import_new_profile_name: None,
            pending_apply: false,
            last_applied_profile: None,
            screenshot_mode: options.screenshot_dir.is_some(),
            screenshot_dir: options.screenshot_dir.clone(),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.device.connected && self.device_config.is_some()
    }

    pub fn is_simulated(&self) -> bool {
        self.device.simulated
    }

    pub fn active_profile(&self) -> Option<&Profile> {
        self.profiles.active_profile()
    }

    /// True when the mouse's stored configuration differs from the draft.
    pub fn is_dirty(&self) -> bool {
        match &self.device_config {
            Some(readback) => readback.config != self.draft,
            None => false,
        }
    }

    pub fn can_apply(&self) -> bool {
        self.device.connected && !self.busy && !self.firmware.status.is_in_progress()
    }

    pub fn version_string(&self) -> Option<String> {
        self.device
            .version
            .as_ref()
            .map(|version| version.version.clone())
    }

    pub fn device_display_name(&self) -> String {
        self.device
            .product_name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Endgame Gear OP1 8k v2".to_string())
    }

    pub fn active_profile_name(&self) -> String {
        self.active_profile()
            .map(|profile| profile.name.clone())
            .unwrap_or_else(|| i18n::t("profiles.default_name").to_string())
    }

    /// Persist the current draft into the active profile (debounced by caller).
    pub fn store_draft_in_active_profile(&mut self) {
        if let Some(active_id) = self.profiles.active_id().map(str::to_string) {
            if let Err(err) = self.profiles.update_config(&active_id, &self.draft) {
                log::warn!("could not update active profile: {err}");
            }
        }
    }

    pub fn draft_changed(&mut self) {
        self.store_draft_in_active_profile();
        schedule_profile_save();
    }

    pub fn save_now(&self) {
        if let Err(err) = self.profiles.save() {
            log::warn!("failed to save profiles: {err}");
        }
        if let Err(err) = self.settings.save() {
            log::warn!("failed to save settings: {err}");
        }
    }
}

fn schedule_profile_save() {
    // Coalesce rapid edits (spin button drags) into a single disk write.
    let generation = SAVE_GEN.with(|gen| gen.fetch_add(1, Ordering::Relaxed) + 1);
    glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || {
        let latest = SAVE_GEN.with(|gen| gen.load(Ordering::Relaxed));
        if latest != generation {
            return;
        }
        with_state(|state| {
            let _ = state.profiles.save();
        });
    });
}

pub fn resolve_lang(settings: &Settings) -> Lang {
    match settings.language {
        Language::English => Lang::English,
        Language::Chinese => Lang::Chinese,
        Language::System => i18n::detect_system_language(),
    }
}

// ---------------------------------------------------------------------------
// Global state accessors
// ---------------------------------------------------------------------------

pub fn init_state(options: &Options) -> SharedState {
    let state = Rc::new(RefCell::new(AppState::new(options)));
    APP_STATE.with(|slot| {
        *slot.borrow_mut() = Some(Rc::clone(&state));
    });
    state
}

pub fn state() -> SharedState {
    APP_STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .cloned()
            .expect("application state is not initialised")
    })
}

pub fn with_state<T>(f: impl FnOnce(&mut AppState) -> T) -> T {
    let state = state();
    let mut borrowed = state.borrow_mut();
    f(&mut borrowed)
}

pub fn set_application(app: gtk::Application) {
    APP_HANDLE.with(|slot| *slot.borrow_mut() = Some(app));
}

pub fn application() -> Option<gtk::Application> {
    APP_HANDLE.with(|slot| slot.borrow().clone())
}

// ---------------------------------------------------------------------------
// Application entry point
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Termination signals
// ---------------------------------------------------------------------------

/// Set by SIGINT/SIGTERM when no firmware update is running.
static INTERRUPT_REQUESTED: AtomicBool = AtomicBool::new(false);
/// Set while the firmware update state machine owns the device.
static FLASH_ACTIVE: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_termination_signal(_signal: libc::c_int) {
    // Never terminate the process in the middle of a flash: a half-written
    // firmware image is the one failure mode that can leave the mouse unusable.
    if !FLASH_ACTIVE.load(Ordering::SeqCst) {
        INTERRUPT_REQUESTED.store(true, Ordering::SeqCst);
    }
}

/// Install SIGINT/SIGTERM handlers that quit gracefully instead of aborting.
/// Ctrl+C in a terminal or a session logout therefore does not interrupt a
/// firmware update.
fn install_signal_handlers() {
    unsafe {
        libc::signal(
            libc::SIGINT,
            handle_termination_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGTERM,
            handle_termination_signal as *const () as libc::sighandler_t,
        );
    }
}

pub fn run(options: Options) -> glib::ExitCode {
    if options.diagnose {
        return run_diagnose(options.simulate);
    }
    if options.probe_config {
        return run_probe_config();
    }
    if options.probe_events {
        return run_probe_events();
    }
    if options.check_app_update {
        return run_app_update_check();
    }
    if options.install_app_update {
        return run_app_update_install();
    }
    // Development/headless modes must never forward activation to an already
    // running desktop instance (GApplication is single-instance by default);
    // otherwise `--self-test` would silently activate the user's app and exit.
    let isolated_mode = options.simulate
        || options.self_test
        || options.stress_test
        || options.dialog_preview
        || options.screenshot_dir.is_some()
        || options.firmware_self_test
        || options.firmware_failure_test
        || options.firmware_check_test
        || options.ui_test;
    let flags = if isolated_mode {
        gio::ApplicationFlags::NON_UNIQUE
    } else {
        gio::ApplicationFlags::empty()
    };
    let app = gtk::Application::builder()
        .application_id("io.github.opengear.OpenGear")
        .flags(flags)
        .build();

    apply_theme_override(&options);

    app.connect_startup(|_| {
        // Initialise libadwaita (loads its stylesheet / Adwaita theme). Using a
        // plain GtkApplication would otherwise leave Adw widgets unstyled until
        // something happens to touch AdwStyleManager.
        if let Err(error) = libadwaita::init() {
            log::warn!("libadwaita initialisation failed: {error}");
        }
        // Optional icon-theme override for testing the fallback icon set on a
        // system whose default theme lacks some GNOME symbolic icons.
        if let Ok(theme_name) = std::env::var("OPGEAR_ICON_THEME") {
            if let Some(settings) = gtk::Settings::default() {
                settings.set_gtk_icon_theme_name(Some(&theme_name));
            }
        }
        crate::ui::load_css();
    });

    // Persist user data when the application is asked to quit.
    app.connect_shutdown(|_| {
        with_state(|state| state.save_now());
    });

    install_signal_handlers();

    let options_for_activate = options.clone();
    app.connect_activate(move |app| {
        set_application(app.clone());
        // GApplication can deliver activation again (for example when a second
        // launch forwards to this already-running instance). Only build the
        // application once; re-initialising state and rebuilding the window from
        // inside an activation callback corrupts GTK widget construction.
        let already_running = APP_STATE.with(|slot| slot.borrow().is_some());
        if already_running {
            if let Some(window) = crate::ui::main_window() {
                window.present();
            }
            return;
        }
        let state = init_state(&options_for_activate);
        let build_started = std::time::Instant::now();
        crate::ui::build_main_window(app, Rc::clone(&state));
        log::info!(
            "main window ready in {} ms",
            build_started.elapsed().as_millis()
        );
        start_message_pump(Rc::clone(&state));

        // Poll the async-signal-safe flag; terminating directly from a signal
        // handler is not safe in a GTK application.
        glib::timeout_add_local(std::time::Duration::from_millis(200), || {
            if INTERRUPT_REQUESTED.swap(false, Ordering::SeqCst) {
                log::info!("termination signal received, quitting");
                if let Some(application) = application() {
                    application.quit();
                }
            }
            glib::ControlFlow::Continue
        });
        if let Some(exit_ms) = options_for_activate.exit_after_ms {
            glib::timeout_add_local_once(std::time::Duration::from_millis(exit_ms), move || {
                if let Some(app) = application() {
                    app.quit();
                }
            });
        }
        #[cfg(feature = "firmware-updater")]
        let firmware_self_test = options_for_activate.firmware_self_test;
        #[cfg(not(feature = "firmware-updater"))]
        let firmware_self_test = false;
        #[cfg(feature = "firmware-updater")]
        let firmware_check_test = options_for_activate.firmware_check_test;
        #[cfg(not(feature = "firmware-updater"))]
        let firmware_check_test = false;
        #[cfg(feature = "firmware-updater")]
        let firmware_failure_test = options_for_activate.firmware_failure_test;
        #[cfg(not(feature = "firmware-updater"))]
        let firmware_failure_test = false;
        if firmware_check_test {
            #[cfg(feature = "firmware-updater")]
            run_firmware_check_test();
        } else if firmware_failure_test {
            #[cfg(feature = "firmware-updater")]
            run_firmware_failure_test();
        } else if options_for_activate.ui_test {
            run_ui_test();
        } else if options_for_activate.stress_test {
            run_stress_test();
        } else if options_for_activate.dialog_preview {
            run_dialog_preview();
        } else if firmware_self_test {
            #[cfg(feature = "firmware-updater")]
            run_firmware_self_test();
        } else if options_for_activate.self_test {
            run_self_test();
        } else if options_for_activate.screenshot_dir.is_some() {
            crate::ui::run_screenshot_sequence(options_for_activate.clone());
        }
    });

    // Parse command line options ourselves (see `Options::parse`); pass only the
    // program name to GApplication so GTK does not reject our custom flags.
    app.run_with_args(&["opengear"])
}

fn apply_theme_override(options: &Options) {
    if let Some(theme) = options.theme {
        let style_manager = libadwaita::StyleManager::default();
        style_manager.set_color_scheme(match theme {
            ThemeMode::System => libadwaita::ColorScheme::Default,
            ThemeMode::Light => libadwaita::ColorScheme::ForceLight,
            ThemeMode::Dark => libadwaita::ColorScheme::ForceDark,
        });
    }
}

/// Forward device-worker messages into the GTK main loop.
fn start_message_pump(state: SharedState) {
    let receiver = match state.borrow().worker.as_ref() {
        Some(worker) => worker.messages(),
        None => return,
    };
    glib::spawn_future_local(async move {
        while let Ok(message) = receiver.recv().await {
            handle_device_message(message);
        }
    });
}

#[cfg(feature = "firmware-updater")]
fn firmware_phase_label(phase: crate::firmware::bootloader::FlashPhase) -> String {
    use crate::firmware::bootloader::FlashPhase;
    let key = match phase {
        FlashPhase::Preparing => "firmware.phase.preparing",
        FlashPhase::EnteringBootloader => "firmware.phase.entering_bootloader",
        FlashPhase::WaitingForBootloader => "firmware.phase.waiting_bootloader",
        FlashPhase::Erasing => "firmware.phase.erasing",
        FlashPhase::Writing => "firmware.phase.writing",
        FlashPhase::Verifying => "firmware.phase.verifying",
        FlashPhase::FinalChecksum => "firmware.phase.final_checksum",
        FlashPhase::Committing => "firmware.phase.committing",
        FlashPhase::WaitingForDevice => "firmware.phase.waiting_device",
        FlashPhase::VerifyingFirmware => "firmware.phase.verifying_firmware",
        FlashPhase::FactoryReset => "firmware.phase.factory_reset",
        FlashPhase::Done => "firmware.phase.done",
        FlashPhase::Failed => "firmware.phase.failed",
    };
    i18n::t(key).to_string()
}

pub fn handle_device_message(message: DeviceMessage) {
    match message {
        DeviceMessage::State(device_state) => {
            let mut should_refresh = false;
            with_state(|state| {
                let was_connected = state.device.connected;
                let had_permission_denied = state.device.permission_denied;
                state.device = *device_state;
                if state.device.connected && !was_connected {
                    should_refresh = true;
                    state.pending_import = false;
                }
                if state.device.permission_denied && !had_permission_denied {
                    let hint = i18n::t("device.no_permission_hint").to_string();
                    crate::ui::toast(&hint);
                }
                if !state.device.connected && was_connected {
                    state.device_config = None;
                }
            });
            if should_refresh {
                send_command(DeviceCommand::Refresh);
            }
            crate::ui::refresh();
        }
        DeviceMessage::Config(readback) => {
            with_state(|state| {
                let config = readback.config.clone();
                state.device_config = Some(*readback);
                if let Some(name) = state.import_new_profile_name.take() {
                    match state.profiles.create(&name, &config) {
                        Ok(id) => {
                            state.profiles.set_active(&id);
                            state.draft = config.clone();
                            let _ = state.profiles.save();
                            crate::ui::toast(&i18n::tf("profiles.created", &[("name", &name)]));
                        }
                        Err(err) => log::warn!("could not import profile: {err}"),
                    }
                } else if state.pending_import {
                    state.draft = config;
                    state.pending_import = false;
                    state.store_draft_in_active_profile();
                    schedule_profile_save();
                }
            });
            crate::ui::refresh();
        }
        DeviceMessage::Applied(config) => {
            let mut applied_profile = None;
            with_state(|state| {
                state.pending_apply = false;
                state.draft = (*config).clone();
                if let Some(readback) = state.device_config.as_mut() {
                    readback.config = (*config).clone();
                }
                state.store_draft_in_active_profile();
                applied_profile = state.profiles.active_id().map(str::to_string);
            });
            let _ = applied_profile;
            schedule_profile_save();
            crate::ui::toast(i18n::t("device.apply_ok"));
            crate::ui::refresh();
        }
        DeviceMessage::FactoryResetDone => {
            crate::ui::toast(i18n::t("device.reset_ok"));
        }
        DeviceMessage::HardwareEvent(event) => {
            with_state(|state| {
                if let Some(readback) = state.device_config.as_mut() {
                    match event {
                        DeviceEvent::CpiStage(stage) => {
                            readback.config.active_cpi_stage = stage;
                        }
                        DeviceEvent::PollingRate(hz) => {
                            readback.config.polling_hz = hz;
                        }
                        _ => {}
                    }
                }
            });
            // Only well-understood events are surfaced as toasts. Unknown
            // vendor event codes are logged for diagnosis instead of alarming
            // the user with an "unknown event" notification — and they must not
            // trigger a UI refresh either, because the firmware can emit them
            // repeatedly (a refresh storm would close open dropdowns and make
            // the window feel unresponsive).
            let description = match event {
                DeviceEvent::CpiStage(stage) => Some(i18n::tf(
                    "device.hw_event_cpi",
                    &[("n", &(stage as u32 + 1).to_string())],
                )),
                DeviceEvent::PollingRate(hz) => Some(i18n::tf(
                    "device.hw_event_polling",
                    &[("hz", &hz.to_string())],
                )),
                other => {
                    log::debug!("ignoring hardware event: {}", other.description());
                    None
                }
            };
            if let Some(description) = description {
                crate::ui::toast(&description);
                crate::ui::refresh();
            }
        }
        DeviceMessage::Busy(busy) => {
            with_state(|state| state.busy = busy);
            crate::ui::refresh();
        }
        DeviceMessage::Error { context, message } => {
            log::warn!("device operation failed: {message}");
            with_state(|state| {
                state.pending_apply = false;
                if context == "device.apply_failed" {
                    state.device.last_error = Some(message.clone());
                }
            });
            crate::ui::toast(&format!("{}: {message}", i18n::t(context)));
            crate::ui::refresh();
        }
        #[cfg(feature = "firmware-updater")]
        DeviceMessage::FirmwareProgress(progress) => {
            FLASH_ACTIVE.store(true, Ordering::SeqCst);
            let percent = f64::from(progress.percent);
            log::debug!("firmware progress: {}", progress.message);
            let phase = firmware_phase_label(progress.phase);
            let message = match progress.phase {
                crate::firmware::bootloader::FlashPhase::Writing
                | crate::firmware::bootloader::FlashPhase::Verifying => i18n::tf(
                    "firmware.block_progress",
                    &[
                        ("block", &(progress.block_index + 1).to_string()),
                        ("total", &progress.block_count.to_string()),
                        ("percent", &format!("{:.0}", progress.percent)),
                    ],
                ),
                _ => String::new(),
            };
            with_state(|state| {
                state.firmware.progress_percent = percent;
                state.firmware.progress_message = message.clone();
                state.firmware.status = FirmwareStatus::Flashing {
                    percent,
                    phase: phase.clone(),
                    message: message.clone(),
                };
            });
            crate::ui::firmware_update_progress(percent, &phase, &message);
            crate::ui::refresh();
        }
        #[cfg(feature = "firmware-updater")]
        DeviceMessage::FirmwareDone(outcome) => {
            FLASH_ACTIVE.store(false, Ordering::SeqCst);
            let version = outcome.version_after.clone();
            with_state(|state| {
                state.firmware.status = FirmwareStatus::Finished {
                    version: version.clone(),
                };
                state.firmware.progress_percent = 100.0;
                state.firmware.target_version = Some(version.clone());
            });
            crate::ui::refresh();
            crate::ui::firmware_update_finished(Ok(version));
        }
        #[cfg(feature = "firmware-updater")]
        DeviceMessage::FirmwareFailed {
            message,
            has_recovery,
        } => {
            FLASH_ACTIVE.store(false, Ordering::SeqCst);
            let hint_key = if has_recovery {
                "firmware.failed_recovery"
            } else {
                "firmware.failed_retry"
            };
            let body = format!(
                "{}\n\n{}: {message}",
                i18n::t(hint_key),
                i18n::t("common.error")
            );
            with_state(|state| {
                state.firmware.status = FirmwareStatus::Failed {
                    message: body.clone(),
                };
            });
            crate::ui::refresh();
            crate::ui::firmware_update_finished(Err(body));
        }
        DeviceMessage::WorkerStopped(message) => {
            log::error!("device worker stopped: {message}");
            crate::ui::toast(&format!("{}: {message}", i18n::t("common.error")));
        }
    }
}

pub fn send_command(command: DeviceCommand) {
    let sender = with_state(|state| state.worker.as_ref().map(|worker| worker.command_sender()));
    if let Some(sender) = sender {
        if let Err(err) = sender.send(command) {
            log::warn!("device worker is not available: {err}");
        }
    }
}

// ---------------------------------------------------------------------------
// High level user actions
// ---------------------------------------------------------------------------

pub fn apply_to_device() {
    let draft = with_state(|state| {
        if !state.can_apply() {
            return None;
        }
        state.pending_apply = true;
        Some(state.draft.clone())
    });
    if let Some(draft) = draft {
        send_command(DeviceCommand::Apply(Box::new(draft)));
        crate::ui::refresh();
    } else {
        crate::ui::toast(i18n::t("profiles.no_device"));
    }
}

pub fn read_from_device() {
    with_state(|state| state.pending_import = true);
    send_command(DeviceCommand::Refresh);
    crate::ui::toast(i18n::t("device.reading"));
}

pub fn request_factory_reset() {
    let window = crate::ui::main_window();
    let Some(window) = window else {
        return;
    };
    let dialog = libadwaita::MessageDialog::builder()
        .transient_for(&window)
        .modal(true)
        .heading(i18n::t("device.reset_confirm_title"))
        .body(i18n::t("device.reset_confirm_body"))
        .build();
    dialog.add_response("cancel", i18n::t("common.cancel"));
    dialog.add_response("reset", i18n::t("device.reset"));
    dialog.set_response_appearance("reset", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, |dialog, response| {
        if response == "reset" {
            send_command(DeviceCommand::FactoryReset);
        }
        dialog.close();
    });
    dialog.present();
}

pub fn reconnect_device() {
    with_state(|state| {
        state.device.connected = false;
        state.device_config = None;
    });
    send_command(DeviceCommand::Reconnect);
    crate::ui::refresh();
}

pub fn open_page(page: PageId) {
    with_state(|state| state.page = page);
    crate::ui::refresh();
    // Pages inside a hidden GtkStack are measured with zero width; refresh once
    // more after the stack transition so widgets that build their models from
    // the state (combo rows) get a correct allocation.
    glib::timeout_add_local_once(std::time::Duration::from_millis(220), || {
        crate::ui::refresh();
    });
}

// ---------------------------------------------------------------------------
// Profiles
// ---------------------------------------------------------------------------

pub fn activate_profile(profile_id: &str) {
    let mut apply_after = None;
    with_state(|state| {
        let config = match state.profiles.get(profile_id) {
            Some(profile) => profile.config.clone(),
            None => return,
        };
        state.profiles.set_active(profile_id);
        state.draft = config.clone();
        let _ = state.profiles.save();
        if state.settings.apply_profile_immediately && state.device.connected && !state.busy {
            state.pending_apply = true;
            apply_after = Some(config);
        }
    });
    if let Some(config) = apply_after {
        send_command(DeviceCommand::Apply(Box::new(config)));
    }
    crate::ui::refresh();
}

/// Apply a profile to the mouse immediately (explicit "Apply" button).
pub fn apply_profile_now(profile_id: &str) {
    let mut apply_after = None;
    with_state(|state| {
        let config = match state.profiles.get(profile_id) {
            Some(profile) => profile.config.clone(),
            None => return,
        };
        state.profiles.set_active(profile_id);
        state.draft = config.clone();
        let _ = state.profiles.save();
        if state.device.connected && !state.busy {
            state.pending_apply = true;
            apply_after = Some(config);
        }
    });
    if let Some(config) = apply_after {
        send_command(DeviceCommand::Apply(Box::new(config)));
    } else if !with_state(|state| state.device.connected) {
        crate::ui::toast(i18n::t("profiles.no_device"));
    }
    crate::ui::refresh();
}

/// Import the mouse's current configuration as a new named profile.
pub fn import_profile_from_device(name: &str) {
    with_state(|state| {
        state.import_new_profile_name = Some(name.to_string());
        state.pending_import = false;
    });
    send_command(DeviceCommand::Refresh);
    crate::ui::toast(i18n::t("device.reading"));
}

pub fn create_profile(name: &str) {
    let draft = with_state(|state| state.draft.clone());
    let created = with_state(|state| match state.profiles.create(name, &draft) {
        Ok(id) => {
            state.profiles.set_active(&id);
            let _ = state.profiles.save();
            Some(id)
        }
        Err(err) => {
            log::warn!("could not create profile: {err}");
            None
        }
    });
    if created.is_some() {
        crate::ui::toast(&i18n::tf("profiles.created", &[("name", name)]));
    }
    crate::ui::refresh();
}

pub fn duplicate_profile(profile_id: &str) {
    let result = with_state(|state| {
        let result = state.profiles.duplicate(profile_id);
        if result.is_ok() {
            let _ = state.profiles.save();
        }
        result
    });
    if let Ok(id) = result {
        let _ = id;
        crate::ui::toast(i18n::t("profiles.saved"));
    }
    crate::ui::refresh();
}

pub fn rename_profile(profile_id: &str, name: &str) {
    let result = with_state(|state| {
        let result = state.profiles.rename(profile_id, name);
        if result.is_ok() {
            let _ = state.profiles.save();
        }
        result
    });
    match result {
        Ok(()) => crate::ui::toast(i18n::t("profiles.renamed")),
        Err(err) => log::warn!("could not rename profile: {err}"),
    }
    crate::ui::refresh();
}

pub fn delete_profile(profile_id: &str) {
    let result = with_state(|state| {
        let result = state.profiles.delete(profile_id);
        if result.is_ok() {
            let _ = state.profiles.save();
            if let Some(config) = state.profiles.active_profile() {
                state.draft = config.config.clone();
            }
        }
        result
    });
    match result {
        Ok(()) => crate::ui::toast(i18n::t("profiles.deleted")),
        Err(_) => crate::ui::toast(i18n::t("profiles.delete_last_error")),
    }
    crate::ui::refresh();
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

pub fn set_theme(theme: ThemeMode) {
    with_state(|state| {
        state.settings.theme = theme;
        let _ = state.settings.save();
    });
    apply_theme();
    crate::ui::refresh();
}

pub fn apply_theme() {
    let theme = with_state(|state| state.settings.theme);
    let style_manager = libadwaita::StyleManager::default();
    style_manager.set_color_scheme(match theme {
        ThemeMode::System => libadwaita::ColorScheme::Default,
        ThemeMode::Light => libadwaita::ColorScheme::ForceLight,
        ThemeMode::Dark => libadwaita::ColorScheme::ForceDark,
    });
}

pub fn set_language(language: Language) {
    with_state(|state| {
        state.settings.language = language;
        state.lang = resolve_lang(&state.settings);
        i18n::set_language(state.lang);
        let _ = state.settings.save();
    });
    crate::ui::rebuild_window();
}

pub fn set_apply_on_switch(enabled: bool) {
    with_state(|state| {
        state.settings.apply_profile_immediately = enabled;
        let _ = state.settings.save();
    });
}

pub fn set_scan_interval(interval_ms: u64) {
    with_state(|state| {
        state.settings.device_poll_interval_ms = interval_ms;
        let _ = state.settings.save();
        if let Some(worker) = state.worker.as_ref() {
            worker.set_scan_interval(interval_ms);
        }
    });
}

// ---------------------------------------------------------------------------
// Background helper for network/file work (used by app updates and the opt-in
// firmware updater)
// ---------------------------------------------------------------------------

/// Run a blocking closure on a helper thread and deliver its result on the GTK
/// main loop. Keeps network and file I/O off the UI thread.
fn spawn_blocking_task<T, F, D>(work: F, done: D)
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
    D: FnOnce(T) + 'static,
{
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("opengear-background".into())
        .spawn(move || {
            let value = work();
            let _ = sender.send_blocking(value);
        })
        .expect("failed to spawn firmware helper thread");
    glib::spawn_future_local(async move {
        if let Ok(value) = receiver.recv().await {
            done(value);
        }
    });
}

/// Check the official download page for a newer firmware release.
#[cfg(feature = "firmware-updater")]
pub fn firmware_check_for_update() {
    let current = with_state(|state| state.version_string()).unwrap_or_default();
    with_state(|state| {
        state.firmware.checking = true;
        state.firmware.error = None;
        state.firmware.latest = None;
        state.firmware.status = FirmwareStatus::Idle;
    });
    crate::ui::refresh();

    spawn_blocking_task(
        move || crate::firmware::release::check_for_update(&current),
        |result| {
            with_state(|state| state.firmware.checking = false);
            match result {
                Ok(Some(release)) => {
                    let version = release.display_version().unwrap_or_else(|| "?".to_string());
                    with_state(|state| {
                        state.firmware.latest = Some(release);
                        state.firmware.target_version = Some(version.clone());
                        state.firmware.status = FirmwareStatus::Available;
                    });
                    crate::ui::toast(&i18n::tf("firmware.available", &[("version", &version)]));
                }
                Ok(None) => {
                    with_state(|state| {
                        state.firmware.status = FirmwareStatus::UpToDate;
                    });
                }
                Err(error) => {
                    let message = error.to_string();
                    with_state(|state| {
                        state.firmware.error = Some(message.clone());
                        state.firmware.status = FirmwareStatus::Idle;
                    });
                    crate::ui::toast(&i18n::tf("firmware.check_failed", &[("error", &message)]));
                }
            }
            crate::ui::refresh();
        },
    );
}

/// Download the release, extract the verified firmware image and start flashing.
#[cfg(feature = "firmware-updater")]
pub fn firmware_install_latest() {
    let Some(release) = with_state(|state| state.firmware.latest.clone()) else {
        crate::ui::toast(i18n::t("firmware.offline"));
        return;
    };
    if !with_state(|state| state.device.connected && !state.busy) {
        crate::ui::toast(i18n::t("profiles.no_device"));
        return;
    }
    with_state(|state| {
        state.firmware.status = FirmwareStatus::Downloading;
        state.firmware.error = None;
    });
    crate::ui::refresh();

    spawn_blocking_task(
        move || -> Result<crate::firmware::FirmwareImage, String> {
            let archive = crate::firmware::release::download_bytes(&release.download_url, 16)
                .map_err(|error| error.to_string())?;
            let (_name, executable) =
                crate::firmware::release::extract_updater_exe_from_zip(&archive)
                    .map_err(|error| error.to_string())?;
            let image = crate::firmware::firmware_image_from_updater_exe(&executable)
                .map_err(|error| error.to_string())?;
            let image = match release.display_version() {
                Some(version) => image.with_version(version),
                None => image,
            };
            image.validate().map_err(|error| error.to_string())?;
            Ok(image)
        },
        |result| match result {
            Ok(image) => start_firmware_flash(image),
            Err(message) => {
                let message_for_toast = message.clone();
                with_state(|state| {
                    state.firmware.status = FirmwareStatus::Failed {
                        message: message.clone(),
                    };
                    state.firmware.error = Some(message);
                });
                crate::ui::refresh();
                crate::ui::toast(&i18n::tf(
                    "firmware.check_failed",
                    &[("error", &message_for_toast)],
                ));
            }
        },
    );
}

#[cfg(feature = "firmware-updater")]
fn start_firmware_flash(image: crate::firmware::FirmwareImage) {
    let target = image
        .version
        .clone()
        .unwrap_or_else(|| i18n::t("firmware.unknown_version").to_string());
    let sha = image.sha256.clone();
    let size = image.bytes.len();
    log::info!("starting firmware update: version={target}, size={size}, sha256={sha}");
    with_state(|state| {
        state.firmware.target_version = Some(target.clone());
        state.firmware.progress_percent = 0.0;
        state.firmware.progress_message = String::new();
        state.firmware.status = FirmwareStatus::Flashing {
            percent: 0.0,
            phase: i18n::t("firmware.phase.preparing").to_string(),
            message: String::new(),
        };
    });
    FLASH_ACTIVE.store(true, Ordering::SeqCst);
    crate::ui::firmware_dialog::show(&target);
    crate::ui::refresh();
    send_command(DeviceCommand::FlashFirmware(Box::new(image)));
}

/// Fetch the newest official firmware even when the device is already up to date,
/// then run the normal confirmation/download/flash flow (a re-install). This is
/// the safe path for validating the updater on a mouse that already has the
/// latest version.
#[cfg(feature = "firmware-updater")]
pub fn firmware_request_reinstall() {
    let current = with_state(|state| state.version_string()).unwrap_or_default();
    with_state(|state| {
        state.firmware.checking = true;
        state.firmware.error = None;
    });
    crate::ui::refresh();
    crate::ui::toast(i18n::t("firmware.reinstall_waiting"));
    spawn_blocking_task(
        move || -> Result<crate::firmware::release::ReleaseInfo, String> {
            let html = crate::firmware::release::fetch_downloads_page()
                .map_err(|error| error.to_string())?;
            let releases = crate::firmware::release::parse_downloads_page(
                &html,
                crate::firmware::release::DOWNLOADS_PAGE_URL,
            );
            let newest = releases
                .iter()
                .filter(|release| release.is_firmware())
                .filter(|release| release.parsed_version().is_some())
                .max_by_key(|release| release.parsed_version())
                .cloned()
                .ok_or_else(|| {
                    "no firmware updater found on the official download page".to_string()
                });
            let _ = current;
            newest
        },
        |result| {
            with_state(|state| state.firmware.checking = false);
            match result {
                Ok(release) => {
                    with_state(|state| {
                        state.firmware.target_version = release.display_version();
                        state.firmware.latest = Some(release);
                    });
                    firmware_request_install();
                }
                Err(message) => {
                    with_state(|state| {
                        state.firmware.error = Some(message.clone());
                    });
                    crate::ui::toast(&i18n::tf("firmware.check_failed", &[("error", &message)]));
                }
            }
            crate::ui::refresh();
        },
    );
}

/// Ask for confirmation and start the update. Called by the firmware page.
#[cfg(feature = "firmware-updater")]
pub fn firmware_request_install() {
    let Some(window) = crate::ui::main_window() else {
        return;
    };
    let version = with_state(|state| state.firmware.target_version.clone())
        .unwrap_or_else(|| i18n::t("firmware.unknown_version").to_string());
    crate::ui::dialogs::confirm_firmware_update(&window, &version, firmware_install_latest);
}

// ---------------------------------------------------------------------------
// Diagnostics helpers
// ---------------------------------------------------------------------------

pub fn config_directory() -> PathBuf {
    crate::profiles::config_dir()
}

// ---------------------------------------------------------------------------
// Development self-test (simulation only)
// ---------------------------------------------------------------------------

/// Scripted functional test of the core flows, run with `--simulate --self-test`.
///
/// It exercises the same code paths the UI uses (draft editing, apply, profile
/// creation/switching, factory reset) against the in-process simulator. Never
/// touches real hardware: the simulated worker is the only backend.
pub fn run_self_test() {
    glib::spawn_future_local(async move {
        use std::sync::atomic::AtomicUsize;
        static PASSED: AtomicUsize = AtomicUsize::new(0);
        PASSED.store(0, Ordering::Relaxed);
        let mut failures: Vec<String> = Vec::new();
        macro_rules! check {
            ($condition:expr, $name:expr) => {
                if $condition {
                    PASSED.fetch_add(1, Ordering::Relaxed);
                    println!("SELFTEST OK: {}", $name);
                } else {
                    println!("SELFTEST FAIL: {}", $name);
                    failures.push($name.to_string());
                }
            };
        }

        // 1. Connect and initial readback.
        let connected = wait_until(8000, || {
            with_state(|state| state.is_connected() && !state.busy)
        })
        .await;
        check!(connected, "device connects and config is read");
        let default_hz =
            with_state(|state| state.device_config.as_ref().map(|c| c.config.polling_hz));
        check!(default_hz == Some(8000), "factory polling rate is 8000 Hz");

        // 2. Editing the draft marks it dirty.
        with_state(|state| {
            state.draft.polling_hz = 4000;
            state.draft_changed();
        });
        check!(
            with_state(|state| state.is_dirty()),
            "editing marks draft dirty"
        );

        // 3. Apply writes and verifies the configuration on the device.
        apply_to_device();
        let applied = wait_until(8000, || {
            with_state(|state| {
                !state.busy
                    && state.device_config.as_ref().map(|c| c.config.polling_hz) == Some(4000)
            })
        })
        .await;
        check!(applied, "apply writes config to the device");
        check!(
            with_state(|state| !state.is_dirty()),
            "device matches draft after apply"
        );

        // 4. Profiles: create a second profile, edit it, apply and switch back.
        let first_id = with_state(|state| state.profiles.active_id().map(str::to_string));
        create_profile("SelfTest 4000");
        let second_id = with_state(|state| state.profiles.active_id().map(str::to_string));
        check!(
            first_id.is_some() && second_id.is_some() && first_id != second_id,
            "new profile is created and activated"
        );
        with_state(|state| {
            state.draft.polling_hz = 2000;
            state.draft.cpi_stages[0] = crate::protocol::CpiStage::split(1200, 900);
            state.draft_changed();
        });
        apply_to_device();
        let applied_second = wait_until(8000, || {
            with_state(|state| {
                !state.busy
                    && state
                        .device_config
                        .as_ref()
                        .map(|c| (c.config.polling_hz, c.config.cpi_stages[0].effective_y()))
                        == Some((2000, 900))
            })
        })
        .await;
        check!(applied_second, "second profile applied with split CPI");

        if let Some(first_id) = first_id.clone() {
            activate_profile(&first_id);
            let switched = wait_until(8000, || {
                with_state(|state| {
                    !state.busy
                        && state.device_config.as_ref().map(|c| c.config.polling_hz) == Some(4000)
                        && state.draft.polling_hz == 4000
                })
            })
            .await;
            check!(switched, "quick profile switch applies the stored config");
        }

        // 5. Factory reset clears the device config (draft stays as-is).
        send_command(DeviceCommand::FactoryReset);
        let reset = wait_until(8000, || {
            with_state(|state| {
                !state.busy
                    && state
                        .device_config
                        .as_ref()
                        .map(|c| c.config == MouseConfig::default())
                        == Some(true)
            })
        })
        .await;
        check!(reset, "factory reset restores default device config");

        // 6. Cleanup test profiles so the developer's config is untouched.
        if let Some(id) = second_id {
            delete_profile(&id);
        }
        if let Some(id) = first_id {
            delete_profile(&id);
        }

        // 6b. Button remapping round-trips through the worker and device read-back.
        with_state(|state| {
            state.draft.buttons[0].action = crate::protocol::ButtonAction::Keyboard {
                modifiers: crate::protocol::modifiers::CTRL,
                key: crate::protocol::hid_key_usage("a").unwrap_or(0x04),
            };
            state.draft.buttons[4].action =
                crate::protocol::ButtonAction::FixedCpi { x: 1200, y: 900 };
            state.draft.buttons[2].debounce = crate::protocol::Debounce::Ms(3);
            state.draft.mcf_unlock = true;
            state.draft_changed();
        });
        apply_to_device();
        let buttons_applied = wait_until(8000, || {
            with_state(|state| {
                state.device_config.as_ref().map(|readback| {
                    readback.config.buttons[0].action
                        == crate::protocol::ButtonAction::Keyboard {
                            modifiers: crate::protocol::modifiers::CTRL,
                            key: crate::protocol::hid_key_usage("a").unwrap_or(0x04),
                        }
                        && readback.config.buttons[4].action
                            == crate::protocol::ButtonAction::FixedCpi { x: 1200, y: 900 }
                        && readback.config.buttons[2].debounce == crate::protocol::Debounce::Ms(3)
                }) == Some(true)
                    && !state.busy
            })
        })
        .await;
        check!(buttons_applied, "button remapping applies and verifies");

        // 7. UI lifecycle: language change rebuilds the window, theme change
        //    reaches the libadwaita style manager.
        set_language(Language::Chinese);
        let chinese_ui = wait_until(4000, || {
            i18n::current_language() == i18n::Lang::Chinese && crate::ui::main_window().is_some()
        })
        .await;
        check!(chinese_ui, "language switch rebuilds the window");
        set_language(Language::English);
        let english_ui = wait_until(4000, || {
            i18n::current_language() == i18n::Lang::English && crate::ui::main_window().is_some()
        })
        .await;
        check!(english_ui, "switching back restores the English UI");
        set_theme(ThemeMode::Dark);
        let dark = libadwaita::StyleManager::default().color_scheme()
            == libadwaita::ColorScheme::ForceDark;
        set_theme(ThemeMode::Light);
        let light = libadwaita::StyleManager::default().color_scheme()
            == libadwaita::ColorScheme::ForceLight;
        check!(dark && light, "theme override reaches the style manager");

        // 8. Persistence: settings and profiles files are valid JSON.
        with_state(|state| state.save_now());
        let profiles_file = crate::profiles::profiles_path();
        check!(
            serde_json::from_slice::<serde_json::Value>(
                &std::fs::read(&profiles_file).unwrap_or_default()
            )
            .is_ok(),
            "profiles.json is valid JSON"
        );
        let settings_file = crate::profiles::settings_path();
        check!(
            serde_json::from_slice::<serde_json::Value>(
                &std::fs::read(&settings_file).unwrap_or_default()
            )
            .is_ok(),
            "settings.json is valid JSON"
        );

        with_state(|state| state.save_now());
        if failures.is_empty() {
            println!("SELFTEST PASS ({} checks)", PASSED.load(Ordering::Relaxed));
        } else {
            println!("SELFTEST FAILURES: {}", failures.join(", "));
            std::process::exit(1);
        }
        if let Some(application) = application() {
            application.quit();
        }
    });
}

async fn wait_until(timeout_ms: u64, predicate: impl Fn() -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    if predicate() {
        return true;
    }
    while std::time::Instant::now() < deadline {
        glib::timeout_future(std::time::Duration::from_millis(80)).await;
        if predicate() {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Development firmware self-test (simulator only, opt-in feature)
// ---------------------------------------------------------------------------

/// Exercise the complete firmware update flow (download steps skipped) against
/// the in-process simulator: worker command, progress reporting, modal dialog,
/// post-update version verification and UI re-enable.
#[cfg(feature = "firmware-updater")]
pub fn run_firmware_self_test() {
    glib::spawn_future_local(async move {
        let mut failures: Vec<String> = Vec::new();
        macro_rules! check {
            ($condition:expr, $name:expr) => {
                if $condition {
                    println!("SELFTEST OK: {}", $name);
                } else {
                    println!("SELFTEST FAIL: {}", $name);
                    failures.push($name.to_string());
                }
            };
        }

        let connected = wait_until(8000, || {
            with_state(|state| state.is_connected() && !state.busy)
        })
        .await;
        check!(connected, "device connects before firmware test");

        // Synthetic but structurally valid image: 65 KiB deterministic bytes.
        let bytes: Vec<u8> = (0..crate::firmware::image::FIRMWARE_SIZE)
            .map(|index| (index % 251) as u8)
            .collect();
        let image = crate::firmware::FirmwareImage::from_bytes(bytes)
            .expect("synthetic image must be valid")
            .with_version("V1.11");
        start_firmware_flash(image);

        let progress_seen = wait_until(5000, || {
            with_state(|state| state.firmware.progress_percent > 0.0)
        })
        .await;
        check!(progress_seen, "flash progress is reported to the UI");

        if let Some(dir) = with_state(|state| state.screenshot_dir.clone()) {
            if std::env::var_os("OPGEAR_SLOW_FLASH").is_some() {
                glib::timeout_future(std::time::Duration::from_millis(700)).await;
                let path = dir.join("firmware-progress.png");
                match crate::ui::firmware_dialog::capture(&path) {
                    Ok(()) => println!("SELFTEST captured {}", path.display()),
                    Err(error) => println!("SELFTEST capture failed: {error}"),
                }
            }
        }

        let finished = wait_until(15000, || {
            with_state(|state| {
                matches!(
                    state.firmware.status,
                    FirmwareStatus::Finished { .. } | FirmwareStatus::Failed { .. }
                )
            })
        })
        .await;
        check!(finished, "simulated flash completes");
        let status = with_state(|state| state.firmware.status.clone());
        check!(
            matches!(status, FirmwareStatus::Finished { .. }),
            "simulated flash reports success"
        );
        check!(
            crate::ui::firmware_dialog::is_open(),
            "modal progress dialog stays open until acknowledged"
        );

        // Device reconnects with the new (simulated) firmware version.
        let updated = wait_until(10000, || {
            with_state(|state| {
                state
                    .version_string()
                    .map(|version| version.eq_ignore_ascii_case("V1.11"))
                    == Some(true)
            })
        })
        .await;
        check!(updated, "mouse reconnects and reports the new firmware");

        if let Some(dir) = with_state(|state| state.screenshot_dir.clone()) {
            glib::timeout_future(std::time::Duration::from_millis(400)).await;
            let path = dir.join("firmware-dialog.png");
            match crate::ui::firmware_dialog::capture(&path) {
                Ok(()) => println!("SELFTEST captured {}", path.display()),
                Err(error) => println!("SELFTEST capture failed: {error}"),
            }
        }
        crate::ui::firmware_dialog::close_now();
        let reenabled = wait_until(3000, || {
            crate::ui::main_window()
                .map(|window| window.is_sensitive())
                .unwrap_or(false)
        })
        .await;
        check!(reenabled, "main window is re-enabled after acknowledging");

        with_state(|state| state.save_now());
        if failures.is_empty() {
            println!("SELFTEST PASS (firmware)");
        } else {
            println!("SELFTEST FAILURES: {}", failures.join(", "));
            std::process::exit(1);
        }
        if let Some(application) = application() {
            application.quit();
        }
    });
}

// ---------------------------------------------------------------------------
// Read-only diagnostic mode (`opengear --diagnose`)
// ---------------------------------------------------------------------------

/// Print detected hidraw interfaces and the current mouse configuration without
/// writing anything. This is the safe way to verify permissions and see what the
/// driver can read before using the GUI.
pub fn run_diagnose(simulate: bool) -> glib::ExitCode {
    println!(
        "OpenGear {} — read-only device diagnostics",
        env!("CARGO_PKG_VERSION")
    );
    let mut exit_code = glib::ExitCode::SUCCESS;

    if simulate {
        println!("mode: simulation (no hardware access)");
        let mut controller = crate::device::DeviceController::new_with_timing(
            crate::device::sim::SimulatedTransport::new(),
            crate::device::Timing::instant(),
        );
        print_controller_state(&mut controller);
        return glib::ExitCode::SUCCESS;
    }

    let devices = crate::device::discover();
    if devices.is_empty() {
        println!("No hidraw interfaces found for 3367:1978 or 3367:1977.");
        println!("  - is the mouse plugged in?");
        println!("  - is the hidraw kernel module available?");
        return glib::ExitCode::FAILURE;
    }

    println!("Detected interfaces:");
    for device in &devices {
        println!(
            "  {}: {:04x}:{:04x} {} (descriptor {} B, vendor config: {}, bootloader: {})",
            device.devnode.display(),
            device.vid,
            device.pid,
            device.product_name,
            device.report_descriptor_len,
            if device.is_vendor_config { "yes" } else { "no" },
            if device.is_bootloader { "yes" } else { "no" },
        );
    }

    let Some(info) = crate::device::find_vendor_interface() else {
        println!();
        if crate::device::find_bootloader_interface().is_some() {
            println!("The mouse is in bootloader (ISP) mode (USB PID 0x1977).");
            println!("Keep it connected and re-run the firmware update from OpenGear");
            println!("(or replug it) to return to normal working mode.");
        } else {
            println!("Found a device but not the vendor configuration interface (0xFF01:0x02).");
            println!("The mouse may be in bootloader mode, or this is a different model.");
        }
        return glib::ExitCode::FAILURE;
    };

    println!();
    println!("Using configuration interface: {}", info.devnode.display());
    match crate::device::HidrawTransport::open(&info.devnode) {
        Ok(transport) => {
            let mut controller = crate::device::DeviceController::new(transport);
            print_controller_state(&mut controller);
        }
        Err(error) => {
            println!("Cannot open {}: {error}", info.devnode.display());
            println!("Hint: install the bundled udev rule (data/60-opengear.rules) and");
            println!(
                "re-plug the mouse, or run this diagnostic as a user with access to the node."
            );
            exit_code = glib::ExitCode::FAILURE;
        }
    }
    exit_code
}

fn print_controller_state(
    controller: &mut crate::device::DeviceController<impl crate::device::FeatureTransport>,
) {
    match controller.get_version() {
        Ok(version) => println!("Firmware: {}", version.version),
        Err(error) => println!("Firmware: <read failed: {error}>"),
    }
    match controller.read_config() {
        Ok(readback) => {
            let config = &readback.config;
            println!(
                "Polling rate: {} Hz | active CPI stage: {} of {} | stages: {} / {} / {} / {}",
                config.polling_hz,
                u32::from(config.active_cpi_stage) + 1,
                config.cpi_stage_count,
                config.cpi_stages[0].cpi_x,
                config.cpi_stages[1].cpi_x,
                config.cpi_stages[2].cpi_x,
                config.cpi_stages[3].cpi_x,
            );
            println!(
                "LOD: {:.1} mm | glass mode: {} | angle snapping: {} | motion sync: {} | smoothing: {:?} | downshift: {:?}",
                config.lod_mm(),
                config.glass_mode,
                config.angle_snapping,
                config.motion_sync,
                config.smoothing,
                config.cpi_downshift,
            );
            for (slot, binding) in config.buttons.iter().enumerate() {
                println!(
                    "Button {slot}: {} — debounce {:.1?}",
                    binding.action.describe(),
                    binding.debounce,
                );
            }
            println!(
                "Reserved bytes preserved for read-modify-write: profile header 0x{:02X}, payload {} B",
                readback.payload[0],
                readback.payload.len(),
            );
        }
        Err(error) => println!("Configuration: <read failed: {error}>"),
    }
}

/// Development helper: perform one live update check against the official
/// downloads page and print the result. No download and no flashing happens.
#[cfg(feature = "firmware-updater")]
pub fn run_firmware_check_test() {
    glib::spawn_future_local(async move {
        let connected = wait_until(8000, || {
            with_state(|state| state.is_connected() && !state.busy)
        })
        .await;
        if !connected {
            println!("UPDATE_CHECK: no simulated device connected");
            if let Some(application) = application() {
                application.quit();
            }
            return;
        }
        firmware_check_for_update();
        let finished = wait_until(45_000, || with_state(|state| !state.firmware.checking)).await;
        let (status, version, error) = with_state(|state| {
            let status = format!("{:?}", state.firmware.status);
            let version = state
                .firmware
                .latest
                .as_ref()
                .and_then(|r| r.display_version());
            (status, version, state.firmware.error.clone())
        });
        println!(
            "UPDATE_CHECK: finished={finished} status={status} version={version:?} error={error:?}"
        );
        open_page(PageId::Firmware);
        crate::ui::refresh();
        glib::timeout_future(std::time::Duration::from_millis(400)).await;
        if let Some(dir) = with_state(|state| state.screenshot_dir.clone()) {
            if let Some(window) = crate::ui::main_window() {
                let path = dir.join("firmware-check.png");
                let _ = crate::ui::capture_widget(&window, &path);
            }
        }
        if let Some(application) = application() {
            application.quit();
        }
    });
}

/// Development helper: render the modal dialogs (profile rename, About and the
/// firmware confirmation) and capture each one to the screenshot directory.
pub fn run_dialog_preview() {
    let Some(dir) = with_state(|state| state.screenshot_dir.clone()) else {
        log::warn!("--dialog-preview requires --screenshot <dir>");
        return;
    };
    glib::spawn_future_local(async move {
        glib::timeout_future(std::time::Duration::from_millis(900)).await;
        let Some(parent) = crate::ui::main_window() else {
            return;
        };

        let rename = crate::ui::dialogs::prompt_text(
            &parent,
            i18n::t("profiles.rename"),
            i18n::t("profiles.name_label"),
            "Gaming",
            i18n::t("common.save"),
            |_| {},
        );
        glib::timeout_future(std::time::Duration::from_millis(450)).await;
        capture_to(&rename, &dir.join("dialog-rename.png"));
        rename.close();

        if crate::ui::popup_profile_menu() {
            glib::timeout_future(std::time::Duration::from_millis(450)).await;
            let path = dir.join("profile-menu.png");
            match crate::ui::capture_profile_menu(&path) {
                Ok(()) => println!("DIALOG_PREVIEW captured {}", path.display()),
                Err(error) => println!("DIALOG_PREVIEW failed for {}: {error}", path.display()),
            }
            crate::ui::close_profile_menu();
        }

        let about = crate::ui::dialogs::show_about(&parent);
        glib::timeout_future(std::time::Duration::from_millis(450)).await;
        capture_to(&about, &dir.join("about-window.png"));
        about.close();

        #[cfg(feature = "firmware-updater")]
        {
            let confirm = crate::ui::dialogs::confirm_firmware_update(&parent, "V1.10", || {});
            glib::timeout_future(std::time::Duration::from_millis(450)).await;
            capture_to(&confirm, &dir.join("firmware-confirm.png"));
            confirm.close();
        }

        if let Some(application) = application() {
            application.quit();
        }
    });
}

fn capture_to<T: gtk::prelude::IsA<gtk::Widget>>(widget: &T, path: &std::path::Path) {
    match crate::ui::capture_widget(widget, path) {
        Ok(()) => println!("DIALOG_PREVIEW captured {}", path.display()),
        Err(error) => println!("DIALOG_PREVIEW failed for {}: {error}", path.display()),
    }
}

/// Development helper: drive the simulated firmware update into its failure
/// path (wrong whole-image checksum) and verify the recovery UX: the modal
/// dialog reports the error, the main window stays locked until the user
/// acknowledges it, and is re-enabled afterwards.
#[cfg(feature = "firmware-updater")]
pub fn run_firmware_failure_test() {
    glib::spawn_future_local(async move {
        let mut failures: Vec<String> = Vec::new();
        macro_rules! check {
            ($condition:expr, $name:expr) => {
                if $condition {
                    println!("SELFTEST OK: {}", $name);
                } else {
                    println!("SELFTEST FAIL: {}", $name);
                    failures.push($name.to_string());
                }
            };
        }

        let connected = wait_until(8000, || {
            with_state(|state| state.is_connected() && !state.busy)
        })
        .await;
        check!(connected, "device connects before failure test");

        crate::app::flash::set_simulated_checksum_failure(true);
        let bytes: Vec<u8> = (0..crate::firmware::image::FIRMWARE_SIZE)
            .map(|index| (index % 251) as u8)
            .collect();
        let image = crate::firmware::FirmwareImage::from_bytes(bytes)
            .expect("synthetic image must be valid")
            .with_version("V1.11");
        start_firmware_flash(image);

        let failed = wait_until(20_000, || {
            with_state(|state| matches!(state.firmware.status, FirmwareStatus::Failed { .. }))
        })
        .await;
        check!(failed, "simulated checksum failure is reported");

        let message = with_state(|state| match &state.firmware.status {
            FirmwareStatus::Failed { message } => message.clone(),
            _ => String::new(),
        });
        check!(!message.is_empty(), "failure message is not empty");
        check!(
            message.to_lowercase().contains("checksum"),
            "failure message mentions the checksum mismatch"
        );
        check!(
            crate::ui::firmware_dialog::is_open(),
            "failure dialog stays open for acknowledgement"
        );
        if let Some(dir) = with_state(|state| state.screenshot_dir.clone()) {
            glib::timeout_future(std::time::Duration::from_millis(400)).await;
            let path = dir.join("firmware-failure.png");
            match crate::ui::firmware_dialog::capture(&path) {
                Ok(()) => println!("SELFTEST captured {}", path.display()),
                Err(error) => println!("SELFTEST capture failed: {error}"),
            }
        }

        crate::ui::firmware_dialog::close_now();
        let reenabled = wait_until(4000, || {
            crate::ui::main_window()
                .map(|window| window.is_sensitive())
                .unwrap_or(false)
        })
        .await;
        check!(
            reenabled,
            "main window is re-enabled after acknowledging failure"
        );

        crate::app::flash::set_simulated_checksum_failure(false);
        with_state(|state| state.save_now());
        if failures.is_empty() {
            println!("SELFTEST PASS (firmware failure)");
        } else {
            println!("SELFTEST FAILURES: {}", failures.join(", "));
            std::process::exit(1);
        }
        if let Some(application) = application() {
            application.quit();
        }
    });
}

// ---------------------------------------------------------------------------
// Development stress test (simulator only)
// ---------------------------------------------------------------------------

/// Cycle page switches, theme changes, language rebuilds, profile switches and
/// configuration applies, then report whether the UI survived and how much
/// memory it grew. This is a regression guard for re-entrant refresh bugs and
/// window-rebuild leaks.
pub fn run_stress_test() {
    glib::spawn_future_local(async move {
        use std::sync::atomic::AtomicUsize;
        static PASSED: AtomicUsize = AtomicUsize::new(0);
        PASSED.store(0, Ordering::Relaxed);
        let mut failures: Vec<String> = Vec::new();
        macro_rules! check {
            ($condition:expr, $name:expr) => {
                if $condition {
                    PASSED.fetch_add(1, Ordering::Relaxed);
                    println!("STRESS OK: {}", $name);
                } else {
                    println!("STRESS FAIL: {}", $name);
                    failures.push($name.to_string());
                }
            };
        }

        let connected = wait_until(8000, || {
            with_state(|state| state.is_connected() && !state.busy)
        })
        .await;
        check!(connected, "device connects before stress test");
        let rss_start = resident_kib();

        // Create a few profiles so switching actually changes data.
        let mut profile_ids: Vec<String> = Vec::new();
        for name in ["Stress A", "Stress B", "Stress C"] {
            create_profile(name);
            if let Some(id) = with_state(|state| state.profiles.active_id().map(str::to_string)) {
                profile_ids.push(id);
            }
            glib::timeout_future(std::time::Duration::from_millis(60)).await;
        }
        check!(profile_ids.len() == 3, "three stress profiles created");

        let rounds = std::env::var("OPGEAR_STRESS_ROUNDS")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(24)
            .clamp(1, 200);
        let mut applied = 0usize;
        for round in 0..rounds {
            for page in PageId::ALL {
                open_page(page);
                glib::timeout_future(std::time::Duration::from_millis(15)).await;
            }
            set_theme(if round % 2 == 0 {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            });
            if round % 6 == 0 {
                set_language(if (round / 6) % 2 == 0 {
                    Language::Chinese
                } else {
                    Language::English
                });
                glib::timeout_future(std::time::Duration::from_millis(150)).await;
            }
            if round % 4 == 0 {
                if let Some(id) = profile_ids.get(round % profile_ids.len().max(1)) {
                    activate_profile(id);
                }
            }
            if round % 3 == 0 {
                with_state(|state| {
                    state.draft.polling_hz = if round % 2 == 0 { 2000 } else { 4000 };
                    state.draft.cpi_stages[0] = crate::protocol::CpiStage::symmetric(
                        (400 + round as u16 * 10).clamp(10, 30000),
                    );
                    state.draft_changed();
                });
                apply_to_device();
                applied += 1;
                glib::timeout_future(std::time::Duration::from_millis(40)).await;
            }
        }
        // Restore a known-good language/theme and wait for pending work.
        set_language(Language::English);
        set_theme(ThemeMode::System);
        let settled = wait_until(8000, || with_state(|state| !state.busy)).await;
        check!(settled, "worker settles after the stress loop");
        check!(applied > 0, "configuration applies were exercised");
        check!(
            crate::ui::main_window().map(|window| window.is_sensitive()) == Some(true),
            "main window is still usable after the stress loop"
        );

        let window_count = application()
            .map(|application| application.windows().len())
            .unwrap_or(0);
        println!("STRESS windows: {window_count}");
        check!(window_count <= 1, "only one application window remains");
        let rss_end = resident_kib();
        let growth = rss_end.saturating_sub(rss_start);
        println!("STRESS memory: start={rss_start} KiB end={rss_end} KiB growth={growth} KiB");
        // Rebuilding the whole GTK tree several times leaves caches allocated;
        // a runaway leak (e.g. windows kept alive) would exceed this bound.
        check!(
            growth < 200 * 1024,
            "memory growth stays bounded (< 200 MiB)"
        );

        // Clean up the stress profiles.
        for id in &profile_ids {
            delete_profile(id);
        }
        crate::ui::with_state(|_| {});
        with_state(|state| state.save_now());
        if failures.is_empty() {
            println!("STRESS PASS ({} checks)", PASSED.load(Ordering::Relaxed));
        } else {
            println!("STRESS FAILURES: {}", failures.join(", "));
            std::process::exit(1);
        }
        if let Some(application) = application() {
            application.quit();
        }
    });
}

/// Resident set size of this process in KiB (`/proc/self/statm`).
fn resident_kib() -> u64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: u64 = statm
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let page_size = 4096u64;
    pages * page_size / 1024
}

/// Development aid: perform the read-only configuration read sequence and print
/// the raw report framing. Used to diagnose Linux `hidraw` report-ID quirks
/// without writing anything to the device.
pub fn run_probe_config() -> glib::ExitCode {
    println!(
        "OpenGear {} — raw configuration-read probe (read-only)",
        env!("CARGO_PKG_VERSION")
    );
    let Some(info) = crate::device::find_vendor_interface() else {
        println!("No vendor configuration interface (3367:1978, 0xFF01:0x02) found.");
        if crate::device::find_bootloader_interface().is_some() {
            println!("The mouse is in bootloader mode; replug it or re-run the firmware update.");
        }
        return glib::ExitCode::FAILURE;
    };
    println!("Using {}", info.devnode.display());
    let transport = match crate::device::HidrawTransport::open(&info.devnode) {
        Ok(transport) => transport,
        Err(error) => {
            println!("Cannot open device: {error}");
            return glib::ExitCode::FAILURE;
        }
    };
    let mut controller = crate::device::DeviceController::new(transport);
    match controller.get_version() {
        Ok(version) => println!("GET_FW_VERSION -> {}", version.version),
        Err(error) => println!("GET_FW_VERSION failed: {error}"),
    }
    std::thread::sleep(std::time::Duration::from_millis(80));

    let mut parsed_any = false;
    let mut probe =
        |label: &str,
         command: bool,
         report_id: u8,
         length: usize,
         controller: &mut crate::device::DeviceController<crate::device::HidrawTransport>| {
            use crate::device::FeatureTransport;
            if command {
                let mut request = [0u8; crate::protocol::REPORT_SIZE_SHORT];
                request[0] = crate::protocol::REPORT_ID_SHORT;
                request[1] = crate::protocol::CMD_READ_CONFIG;
                match controller.transport_mut().set_feature(&request) {
                    Ok(()) => println!("{label}: SET 0xA1 0x12 -> ok"),
                    Err(error) => {
                        println!("{label}: SET failed: {error}");
                        return;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
            match controller.transport_mut().get_feature(report_id, length) {
                Ok(response) => {
                    let head = response
                        .iter()
                        .take(24)
                        .map(|byte| format!("{byte:02X}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    println!(
                        "{label}: GET id 0x{report_id:02X} len {length} -> {} bytes, head: {head}",
                        response.len()
                    );
                    match crate::protocol::parse_read_config_response(&response) {
                        Ok(readback) => {
                            parsed_any = true;
                            println!(
                                "{label}: parsed OK: polling {} Hz, CPI stages {} / {} / {} / {}",
                                readback.config.polling_hz,
                                readback.config.cpi_stages[0].cpi_x,
                                readback.config.cpi_stages[1].cpi_x,
                                readback.config.cpi_stages[2].cpi_x,
                                readback.config.cpi_stages[3].cpi_x,
                            );
                        }
                        Err(error) => println!("{label}: parse failed: {error}"),
                    }
                }
                Err(error) => println!("{label}: GET failed: {error}"),
            }
        };

    probe(
        "A1/1038",
        true,
        crate::protocol::REPORT_ID_SHORT,
        crate::protocol::CONFIG_READ_REPORT_SIZE,
        &mut controller,
    );
    probe(
        "A1/1041",
        true,
        crate::protocol::REPORT_ID_SHORT,
        crate::protocol::REPORT_SIZE_LONG,
        &mut controller,
    );
    probe(
        "A0/1041",
        true,
        crate::protocol::REPORT_ID_LONG,
        crate::protocol::REPORT_SIZE_LONG,
        &mut controller,
    );

    if parsed_any {
        glib::ExitCode::SUCCESS
    } else {
        glib::ExitCode::FAILURE
    }
}

/// Read-only diagnostic: dump every input report received on the vendor
/// interface for eight seconds. Useful for decoding undocumented hardware
/// events (the configuration protocol is untouched; nothing is written).
pub fn run_probe_events() -> glib::ExitCode {
    use crate::device::FeatureTransport;
    println!(
        "OpenGear {} — raw vendor input report probe (read-only, 8 s)",
        env!("CARGO_PKG_VERSION")
    );
    let Some(info) = crate::device::find_vendor_interface() else {
        println!("No vendor configuration interface (3367:1978, 0xFF01:0x02) found.");
        return glib::ExitCode::FAILURE;
    };
    println!("Using {}", info.devnode.display());
    let mut transport = match crate::device::HidrawTransport::open(&info.devnode) {
        Ok(transport) => transport,
        Err(error) => {
            println!("Cannot open device: {error}");
            return glib::ExitCode::FAILURE;
        }
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    let mut reports = 0u32;
    while std::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let timeout = u32::try_from(remaining.as_millis()).unwrap_or(0).min(200);
        match transport.read_input_report(timeout) {
            Ok(Some(report)) => {
                reports += 1;
                let id = report.first().copied().unwrap_or(0);
                let hex = report
                    .iter()
                    .take(64)
                    .map(|byte| format!("{byte:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let parsed = if id == crate::protocol::REPORT_ID_EVENT {
                    match crate::protocol::parse_event_report(&report) {
                        Ok(event) => format!(" -> {}", event.description()),
                        Err(error) => format!(" -> parse error: {error}"),
                    }
                } else {
                    String::new()
                };
                println!(
                    "report {reports:04}: id=0x{id:02X} len={}{parsed}\n  {hex}",
                    report.len()
                );
            }
            Ok(None) => {}
            Err(error) => {
                println!("read failed: {error}");
                return glib::ExitCode::FAILURE;
            }
        }
    }
    println!("captured {reports} input reports");
    glib::ExitCode::SUCCESS
}

/// Development helper: drive the Performance page widgets the way a user would
/// (select 4000 Hz in the polling-rate combo) and verify that the state, the
/// Apply button and the device follow. Runs entirely against the simulator.
pub fn run_ui_test() {
    glib::spawn_future_local(async move {
        let mut failures: Vec<String> = Vec::new();
        macro_rules! check {
            ($condition:expr, $name:expr) => {
                if $condition {
                    println!("UI_TEST OK: {}", $name);
                } else {
                    println!("UI_TEST FAIL: {}", $name);
                    failures.push($name.to_string());
                }
            };
        }

        let connected = wait_until(8000, || {
            with_state(|state| state.is_connected() && !state.busy)
        })
        .await;
        check!(connected, "device connects");
        open_page(PageId::Performance);
        glib::timeout_future(std::time::Duration::from_millis(500)).await;

        let selected = crate::ui::debug_select_polling(5); // 4000 Hz
        check!(selected, "polling-rate combo is ready for interaction");
        let changed = wait_until(3000, || with_state(|state| state.draft.polling_hz == 4000)).await;
        check!(changed, "selecting 4000 Hz updates the draft");
        check!(
            crate::ui::debug_apply_enabled(),
            "Apply button becomes enabled after a change"
        );

        apply_to_device();
        let applied = wait_until(8000, || {
            with_state(|state| {
                !state.busy
                    && state
                        .device_config
                        .as_ref()
                        .map(|readback| readback.config.polling_hz)
                        == Some(4000)
            })
        })
        .await;
        check!(applied, "4000 Hz is written to the device and verified");

        if failures.is_empty() {
            println!("UI_TEST PASS");
        } else {
            println!("UI_TEST FAILURES: {}", failures.join(", "));
            std::process::exit(1);
        }
        if let Some(application) = application() {
            application.quit();
        }
    });
}

/// Development/console entry point: query the GitHub release feed once.
pub fn run_app_update_check() -> glib::ExitCode {
    let current = env!("CARGO_PKG_VERSION");
    println!(
        "OpenGear {current} — checking {} releases",
        crate::app_update::GITHUB_REPOSITORY
    );
    match crate::app_update::check_for_update(current) {
        Ok(crate::app_update::CheckOutcome::UpToDate) => {
            println!("up to date (no newer published release)");
            glib::ExitCode::SUCCESS
        }
        Ok(crate::app_update::CheckOutcome::NoPublishedRelease) => {
            println!("the repository has no published release yet");
            glib::ExitCode::SUCCESS
        }
        Ok(crate::app_update::CheckOutcome::Available(release)) => {
            println!(
                "update available: {} ({}, {} bytes, sha256 {})",
                release.version,
                release.asset_name,
                release.asset_size,
                release.digest.as_deref().unwrap_or("from SHA256SUMS asset")
            );
            glib::ExitCode::SUCCESS
        }
        Err(error) => {
            println!("update check failed: {error}");
            glib::ExitCode::FAILURE
        }
    }
}

/// Development/console entry point: download and install the newest published
/// release into the running executable (download/checksum/atomic-install path).
pub fn run_app_update_install() -> glib::ExitCode {
    use std::sync::atomic::{AtomicU64, Ordering};
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            println!("cannot determine the running executable: {error}");
            return glib::ExitCode::FAILURE;
        }
    };
    println!(
        "Updating {} from {}",
        exe.display(),
        crate::app_update::GITHUB_REPOSITORY
    );
    let release = match crate::app_update::fetch_latest_release() {
        Ok(Some(release)) => release,
        Ok(None) => {
            println!("no published release found");
            return glib::ExitCode::SUCCESS;
        }
        Err(error) => {
            println!("could not fetch the release: {error}");
            return glib::ExitCode::FAILURE;
        }
    };
    println!(
        "release {}: {} ({} bytes)",
        release.version, release.asset_name, release.asset_size
    );
    let last_percent = AtomicU64::new(0);
    let progress = |done: u64, total: u64| {
        if let Some(percent) = done.saturating_mul(100).checked_div(total) {
            let previous = last_percent.load(Ordering::Relaxed);
            if percent >= previous + 10 {
                last_percent.store(percent, Ordering::Relaxed);
                eprint!("\r  downloading… {percent}%");
            }
        }
    };
    let result = crate::app_update::download_and_install(&release, &exe, progress);
    eprintln!();
    match result {
        Ok(crate::app_update::InstallOutcome::Installed { version, .. }) => {
            println!(
                "verified and installed version {version} into {}",
                exe.display()
            );
            glib::ExitCode::SUCCESS
        }
        Ok(crate::app_update::InstallOutcome::SavedForManualInstall { path, .. }) => {
            println!(
                "directory not writable; verified binary saved to {}",
                path.display()
            );
            if let Some(command) = crate::app_update::manual_install_command(
                &crate::app_update::InstallOutcome::SavedForManualInstall {
                    path,
                    target: exe,
                    version: release.version,
                },
            ) {
                println!("install with: {command}");
            }
            glib::ExitCode::SUCCESS
        }
        Err(error) => {
            println!("update failed: {error}");
            glib::ExitCode::FAILURE
        }
    }
}
