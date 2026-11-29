//! In-application GitHub software updates: state and background actions.
//!
//! The network/install logic lives in [`crate::app_update`]; this module binds
//! it to the GTK application state. All network operations are user-initiated
//! and run on a background thread; the UI only sees progress/state updates.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gtk::prelude::*;

use crate::app_update::{CheckOutcome, InstallOutcome};
use crate::i18n;

/// Download progress counters (bytes downloaded / total bytes).
static PROGRESS_DONE: AtomicU64 = AtomicU64::new(0);
static PROGRESS_TOTAL: AtomicU64 = AtomicU64::new(0);

/// State of the app-update check/download flow.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum AppUpdateStatus {
    /// Nothing checked yet.
    #[default]
    Idle,
    /// Querying the GitHub Releases API.
    Checking,
    /// The running version is the newest release.
    UpToDate,
    /// A newer release is available (see [`AppUpdateUi::release`]).
    Available,
    /// The repository has no published release yet.
    NoPublishedRelease,
    /// Downloading/verifying/installing the release.
    Downloading,
    /// The last operation failed.
    Failed(String),
}

impl AppUpdateStatus {
    /// Whether a background operation is running.
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading)
    }
}

/// App-update state kept in [`crate::app::AppState`].
#[derive(Debug, Default)]
pub struct AppUpdateUi {
    /// Current phase.
    pub status: AppUpdateStatus,
    /// Release found by the last successful check.
    pub release: Option<crate::app_update::AppRelease>,
    /// Download progress as `(downloaded, total)`, when downloading.
    pub progress: Option<(u64, u64)>,
    /// Result of the last successful install/download.
    pub install: Option<InstallOutcome>,
}

/// Check GitHub Releases for a newer version (explicit user action only).
pub fn check_for_updates() {
    if with_update_state(|ui| ui.status.is_busy()) {
        return;
    }
    with_update_state(|ui| {
        ui.status = AppUpdateStatus::Checking;
        ui.release = None;
        ui.install = None;
        ui.progress = None;
    });
    crate::ui::refresh();

    let current = env!("CARGO_PKG_VERSION").to_string();
    super::spawn_blocking_task(
        move || crate::app_update::check_for_update(&current),
        |result| {
            let mut toast_text = None;
            with_update_state(|ui| {
                ui.status = match result {
                    Ok(CheckOutcome::UpToDate) => AppUpdateStatus::UpToDate,
                    Ok(CheckOutcome::NoPublishedRelease) => AppUpdateStatus::NoPublishedRelease,
                    Ok(CheckOutcome::Available(release)) => {
                        toast_text = Some(i18n::tf(
                            "settings.su_available",
                            &[("version", &release.version)],
                        ));
                        ui.release = Some(*release);
                        AppUpdateStatus::Available
                    }
                    Err(error) => {
                        toast_text = Some(i18n::tf(
                            "settings.su_check_failed",
                            &[("error", &error.to_string())],
                        ));
                        AppUpdateStatus::Failed(error.to_string())
                    }
                };
            });
            if let Some(text) = toast_text {
                crate::ui::toast(&text);
            }
            crate::ui::refresh();
        },
    );
}

/// Download, verify and install the release found by [`check_for_updates`].
pub fn install_update() {
    let release = with_update_state(|ui| ui.release.clone());
    let Some(release) = release else {
        return;
    };
    if with_update_state(|ui| ui.status.is_busy()) {
        return;
    }
    let target = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            with_update_state(|ui| {
                ui.status = AppUpdateStatus::Failed(format!(
                    "cannot determine the running executable: {error}"
                ));
            });
            crate::ui::refresh();
            return;
        }
    };

    PROGRESS_DONE.store(0, Ordering::Relaxed);
    PROGRESS_TOTAL.store(release.asset_size, Ordering::Relaxed);
    with_update_state(|ui| {
        ui.status = AppUpdateStatus::Downloading;
        ui.install = None;
        ui.progress = Some((0, release.asset_size));
    });
    crate::ui::refresh();

    // Poll the progress counters into the UI while the download runs.
    glib::timeout_add_local(Duration::from_millis(150), || {
        let downloading = with_update_state(|ui| matches!(ui.status, AppUpdateStatus::Downloading));
        if !downloading {
            return glib::ControlFlow::Break;
        }
        let done = PROGRESS_DONE.load(Ordering::Relaxed);
        let total = PROGRESS_TOTAL.load(Ordering::Relaxed);
        with_update_state(|ui| ui.progress = Some((done, total.max(done))));
        crate::ui::refresh();
        glib::ControlFlow::Continue
    });

    super::spawn_blocking_task(
        move || {
            crate::app_update::download_and_install(&release, &target, |done, total| {
                PROGRESS_DONE.store(done, Ordering::Relaxed);
                if total > 0 {
                    PROGRESS_TOTAL.store(total, Ordering::Relaxed);
                }
            })
        },
        |result| {
            let mut toast_text = None;
            with_update_state(|ui| match result {
                Ok(outcome) => {
                    toast_text = Some(match &outcome {
                        InstallOutcome::Installed { version, .. } => {
                            i18n::tf("settings.su_installed", &[("version", version)])
                        }
                        InstallOutcome::SavedForManualInstall { .. } => {
                            i18n::t("settings.su_manual_saved").to_string()
                        }
                    });
                    ui.install = Some(outcome);
                    ui.status = AppUpdateStatus::Idle;
                    ui.progress = None;
                }
                Err(error) => {
                    toast_text = Some(i18n::tf(
                        "settings.su_install_failed",
                        &[("error", &error.to_string())],
                    ));
                    ui.status = AppUpdateStatus::Failed(error.to_string());
                    ui.progress = None;
                }
            });
            if let Some(text) = toast_text {
                crate::ui::toast(&text);
            }
            crate::ui::refresh();
        },
    );
}

/// Restart the application so a freshly installed executable takes over.
pub fn restart_application() {
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            crate::ui::toast(&i18n::tf(
                "settings.su_restart_failed",
                &[("error", &error.to_string())],
            ));
            return;
        }
    };
    // Use a tiny shell helper that waits for this process to exit before
    // starting the freshly installed binary. This is more reliable than
    // GApplication's REPLACE flag (which forwards activation instead of
    // replacing on several desktop/DBus setups).
    let spawned = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("sleep 1; exec \"$0\"")
        .arg(&exe)
        .spawn();
    match spawned {
        Ok(_) => {
            super::with_state(|state| {
                state.save_now();
            });
            if let Some(application) = super::application() {
                application.quit();
            }
        }
        Err(error) => {
            crate::ui::toast(&i18n::tf(
                "settings.su_restart_failed",
                &[("error", &error.to_string())],
            ));
        }
    }
}

fn with_update_state<T>(f: impl FnOnce(&mut AppUpdateUi) -> T) -> T {
    super::with_state(|state| f(&mut state.app_update))
}
