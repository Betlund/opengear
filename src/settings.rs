//! Application settings persistence for OpenGear.
//!
//! Settings are stored separately from mouse profiles (see
//! [`crate::profiles`]) in [`crate::profiles::SETTINGS_FILE`] inside the same per-user config
//! directory. Like the profile store, this module guarantees:
//!
//! * **loading never fails** — a missing file yields [`Settings::default`], a
//!   corrupt file is renamed to `<name>.corrupt-<unix-timestamp>` and defaults
//!   are returned, and out-of-range numbers are clamped;
//! * **atomic saves** — the file is written through a temporary file in the
//!   same directory, `fsync`ed and renamed; directories are created with mode
//!   `0700` and the file with `0600`;
//! * unknown JSON fields are ignored (forward compatibility) and values are
//!   clamped again before saving, so the file on disk always holds values the
//!   application can use.
//!
//! # UI integration
//!
//! ```no_run
//! use opengear::settings::{Settings, ThemeMode};
//!
//! let mut settings = Settings::load(); // never fails
//! settings.theme = ThemeMode::Dark;
//! settings.apply_profile_immediately = false;
//! settings.save().expect("failed to persist settings");
//! ```
//!
//! * Load once at startup, mutate the public fields in place as the user flips
//!   switches, then call [`Settings::save`]. Saving on every change is cheap;
//!   debouncing to "on window close / after a short idle delay" is fine too.
//! * [`Settings::apply_profile_immediately`] tells the UI whether selecting a
//!   profile should immediately push it to the mouse (`true`, the default) or
//!   wait for an explicit Apply action.
//! * [`Settings::restore_last_page`] and [`Settings::window_width`]/
//!   [`Settings::window_height`] are for window-state restoration; the UI is
//!   responsible for enforcing its own minimum sizes, the stored bounds here
//!   only keep absurd values out of the file.
//! * [`Settings::device_poll_interval_ms`] is always within
//!   [`MIN_POLL_INTERVAL_MS`]..=[`MAX_POLL_INTERVAL_MS`] after loading and
//!   saving.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::profiles::{read_json_with_recovery, settings_path, write_atomic};

/// Smallest accepted value for [`Settings::device_poll_interval_ms`].
pub const MIN_POLL_INTERVAL_MS: u64 = 500;
/// Largest accepted value for [`Settings::device_poll_interval_ms`].
pub const MAX_POLL_INTERVAL_MS: u64 = 10_000;
/// Default [`Settings::device_poll_interval_ms`].
pub const DEFAULT_POLL_INTERVAL_MS: u64 = 1_500;

/// Smallest accepted window width.
pub const MIN_WINDOW_WIDTH: i32 = 480;
/// Largest accepted window width.
pub const MAX_WINDOW_WIDTH: i32 = 16_384;
/// Smallest accepted window height.
pub const MIN_WINDOW_HEIGHT: i32 = 320;
/// Largest accepted window height.
pub const MAX_WINDOW_HEIGHT: i32 = 16_384;
/// Default window width used on first start and for out-of-range values.
pub const DEFAULT_WINDOW_WIDTH: i32 = 1080;
/// Default window height used on first start and for out-of-range values.
pub const DEFAULT_WINDOW_HEIGHT: i32 = 760;

/// Colour theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// Follow the desktop's light/dark preference.
    #[default]
    System,
    /// Always use the light theme.
    Light,
    /// Always use the dark theme.
    Dark,
}

impl ThemeMode {
    /// Every variant, in the order the settings UI should offer them.
    pub const ALL: [ThemeMode; 3] = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];
}

/// UI language preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    /// Follow the desktop locale.
    #[default]
    System,
    /// English (`en`).
    English,
    /// Simplified Chinese (`zh-CN`).
    Chinese,
}

impl Language {
    /// Every variant, in the order the settings UI should offer them.
    pub const ALL: [Language; 3] = [Language::System, Language::English, Language::Chinese];
}

/// All persisted application settings.
///
/// Deserialization is field-tolerant: unknown keys are ignored and missing
/// keys fall back to [`Default`], then numeric values are clamped by
/// [`Settings::clamp`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Colour theme preference.
    pub theme: ThemeMode,
    /// UI language preference.
    pub language: Language,
    /// Push a profile to the mouse as soon as it is selected.
    pub apply_profile_immediately: bool,
    /// Device polling interval used by the background worker, in milliseconds.
    pub device_poll_interval_ms: u64,
    /// Re-open the page that was visible when the window closed.
    pub restore_last_page: bool,
    /// Last window width in logical pixels.
    pub window_width: i32,
    /// Last window height in logical pixels.
    pub window_height: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            language: Language::System,
            apply_profile_immediately: true,
            device_poll_interval_ms: DEFAULT_POLL_INTERVAL_MS,
            restore_last_page: true,
            window_width: DEFAULT_WINDOW_WIDTH,
            window_height: DEFAULT_WINDOW_HEIGHT,
        }
    }
}

impl Settings {
    /// Load the settings from the standard config directory.
    ///
    /// Never fails; see the [module documentation](self).
    pub fn load() -> Self {
        Self::load_from(settings_path())
    }

    /// Load the settings from an explicit path (tests, tools, portable mode).
    ///
    /// Never fails and never panics; numeric values are clamped.
    pub fn load_from(path: impl AsRef<Path>) -> Self {
        let mut settings = read_json_with_recovery::<Settings>(path.as_ref()).unwrap_or_default();
        settings.clamp();
        settings
    }

    /// Atomically persist the settings to the standard config directory.
    pub fn save(&self) -> Result<(), SettingsError> {
        self.save_to(settings_path())
    }

    /// Atomically persist the settings to an explicit path.
    ///
    /// The written document always contains clamped values, even if the
    /// in-memory struct was modified with out-of-range numbers.
    pub fn save_to(&self, path: impl AsRef<Path>) -> Result<(), SettingsError> {
        let mut clamped = self.clone();
        clamped.clamp();
        let bytes = serde_json::to_vec_pretty(&clamped)?;
        write_atomic(path.as_ref(), &bytes)?;
        Ok(())
    }

    /// Clamp every numeric field into the ranges accepted by the application.
    ///
    /// Applies to [`device_poll_interval_ms`][Self::device_poll_interval_ms]
    /// and both window dimensions. Called automatically by
    /// [`load_from`][Self::load_from] and [`save_to`][Self::save_to].
    pub fn clamp(&mut self) {
        self.device_poll_interval_ms = self
            .device_poll_interval_ms
            .clamp(MIN_POLL_INTERVAL_MS, MAX_POLL_INTERVAL_MS);
        self.window_width = self.window_width.clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_WIDTH);
        self.window_height = self
            .window_height
            .clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT);
    }
}

/// Errors returned by the mutating/extended API of this module.
///
/// Loading never returns an error: [`Settings::load`] and
/// [`Settings::load_from`] recover from every failure mode and report problems
/// through the `log` crate instead.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// Persisting the settings failed at the filesystem level.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// The settings JSON could not be serialized.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    const SETTINGS_FILE: &str = crate::profiles::SETTINGS_FILE;

    fn settings_path_in(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join(SETTINGS_FILE)
    }

    fn load_json(dir: &tempfile::TempDir, json: &str) -> Settings {
        let path = settings_path_in(dir);
        fs::write(&path, json).expect("write settings fixture");
        Settings::load_from(&path)
    }

    fn read_json(path: &Path) -> serde_json::Value {
        serde_json::from_slice(&fs::read(path).expect("read settings")).expect("parse settings")
    }

    fn custom_settings() -> Settings {
        Settings {
            theme: ThemeMode::Dark,
            language: Language::Chinese,
            apply_profile_immediately: false,
            device_poll_interval_ms: 3_000,
            restore_last_page: false,
            window_width: 1_280,
            window_height: 960,
        }
    }

    #[test]
    fn defaults_are_sane() {
        let settings = Settings::default();
        assert_eq!(settings.theme, ThemeMode::System);
        assert_eq!(settings.language, Language::System);
        assert!(settings.apply_profile_immediately);
        assert_eq!(settings.device_poll_interval_ms, DEFAULT_POLL_INTERVAL_MS);
        assert!(settings.restore_last_page);
        assert_eq!(settings.window_width, DEFAULT_WINDOW_WIDTH);
        assert_eq!(settings.window_height, DEFAULT_WINDOW_HEIGHT);

        let mut clamped = settings.clone();
        clamped.clamp();
        assert_eq!(clamped, settings);
    }

    #[test]
    fn missing_file_returns_defaults_without_creating_anything() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join(SETTINGS_FILE);

        let settings = Settings::load_from(&path);

        assert_eq!(settings, Settings::default());
        assert!(!dir.path().join("nested").exists());
        assert_eq!(fs::read_dir(dir.path()).expect("read dir").count(), 0);
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = settings_path_in(&dir);
        let settings = custom_settings();

        settings.save_to(&path).expect("save");
        assert!(path.exists());
        assert_eq!(Settings::load_from(&path), settings);

        // The settings file is independent of the profile store.
        assert!(!dir.path().join(crate::profiles::PROFILES_FILE).exists());
    }

    #[test]
    fn numeric_values_are_clamped_on_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings = load_json(
            &dir,
            r#"{
                "device_poll_interval_ms": 1,
                "window_width": 0,
                "window_height": 999999999
            }"#,
        );
        assert_eq!(settings.device_poll_interval_ms, MIN_POLL_INTERVAL_MS);
        assert_eq!(settings.window_width, MIN_WINDOW_WIDTH);
        assert_eq!(settings.window_height, MAX_WINDOW_HEIGHT);
        // Untouched fields keep their defaults.
        assert_eq!(settings.theme, ThemeMode::System);

        let settings = load_json(
            &dir,
            r#"{
                "device_poll_interval_ms": 9999999,
                "window_width": -100,
                "window_height": -1
            }"#,
        );
        assert_eq!(settings.device_poll_interval_ms, MAX_POLL_INTERVAL_MS);
        assert_eq!(settings.window_width, MIN_WINDOW_WIDTH);
        assert_eq!(settings.window_height, MIN_WINDOW_HEIGHT);

        // Already valid values are left alone.
        let settings = load_json(
            &dir,
            r#"{"device_poll_interval_ms": 750, "window_width": 800, "window_height": 600}"#,
        );
        assert_eq!(settings.device_poll_interval_ms, 750);
        assert_eq!(settings.window_width, 800);
        assert_eq!(settings.window_height, 600);
    }

    #[test]
    fn save_clamps_values_before_writing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = settings_path_in(&dir);
        let settings = Settings {
            device_poll_interval_ms: 5,
            window_width: -50,
            window_height: 1_000_000,
            ..Settings::default()
        };
        settings.save_to(&path).expect("save");

        let raw = read_json(&path);
        assert_eq!(
            raw["device_poll_interval_ms"].as_u64(),
            Some(MIN_POLL_INTERVAL_MS)
        );
        assert_eq!(
            raw["window_width"].as_i64(),
            Some(i64::from(MIN_WINDOW_WIDTH))
        );
        assert_eq!(
            raw["window_height"].as_i64(),
            Some(i64::from(MAX_WINDOW_HEIGHT))
        );

        let loaded = Settings::load_from(&path);
        assert_eq!(loaded.device_poll_interval_ms, MIN_POLL_INTERVAL_MS);
        assert_eq!(loaded.window_width, MIN_WINDOW_WIDTH);
        assert_eq!(loaded.window_height, MAX_WINDOW_HEIGHT);
    }

    #[test]
    fn clamp_helper_handles_boundaries() {
        let mut settings = Settings {
            device_poll_interval_ms: MIN_POLL_INTERVAL_MS,
            window_width: MIN_WINDOW_WIDTH,
            window_height: MIN_WINDOW_HEIGHT,
            ..Settings::default()
        };
        settings.clamp();
        assert_eq!(settings.device_poll_interval_ms, MIN_POLL_INTERVAL_MS);

        settings.device_poll_interval_ms = MAX_POLL_INTERVAL_MS;
        settings.window_width = MAX_WINDOW_WIDTH;
        settings.window_height = MAX_WINDOW_HEIGHT;
        let unchanged = settings.clone();
        settings.clamp();
        assert_eq!(settings, unchanged);

        settings.device_poll_interval_ms = 0;
        settings.window_width = 0;
        settings.window_height = 0;
        settings.clamp();
        assert_eq!(settings.device_poll_interval_ms, MIN_POLL_INTERVAL_MS);
        assert_eq!(settings.window_width, MIN_WINDOW_WIDTH);
        assert_eq!(settings.window_height, MIN_WINDOW_HEIGHT);
    }

    #[test]
    fn corrupt_files_are_backed_up_and_never_panic() {
        let cases: [&[u8]; 7] = [
            b"",
            b"{ not json",
            b"{\"window_width\": \"wide\"}",
            b"null",
            b"42",
            br#"{"theme": "purple"}"#,
            &[0xff, 0xfe],
        ];

        for (index, bytes) in cases.iter().enumerate() {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join(format!("settings-{index}.json"));
            fs::write(&path, *bytes).expect("write corrupt fixture");

            let settings = Settings::load_from(&path);

            assert_eq!(settings, Settings::default(), "case {index}");
            assert!(!path.exists(), "case {index}: corrupt file must move aside");

            let prefix = format!("settings-{index}.json.corrupt-");
            let backups: Vec<String> = fs::read_dir(dir.path())
                .expect("read dir")
                .map(|entry| {
                    entry
                        .expect("entry")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .filter(|name| name.starts_with(&prefix))
                .collect();
            assert_eq!(backups.len(), 1, "case {index}");
            let backup = dir.path().join(&backups[0]);
            assert_eq!(
                fs::read(&backup).expect("read backup").as_slice(),
                *bytes,
                "case {index}: backup must contain the original bytes"
            );
        }
    }

    #[test]
    fn unreadable_path_falls_back_to_defaults() {
        // A directory can be read as a path but not as a JSON file; loading
        // must not panic.
        let dir = tempfile::tempdir().expect("tempdir");
        let settings = Settings::load_from(dir.path());
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings = load_json(
            &dir,
            r#"{
                "theme": "dark",
                "future_setting": {"enabled": true},
                "another_one": [1, 2, 3]
            }"#,
        );

        assert_eq!(settings.theme, ThemeMode::Dark);
        assert_eq!(settings.language, Language::System);
        assert!(settings.apply_profile_immediately);
        assert_eq!(settings.device_poll_interval_ms, DEFAULT_POLL_INTERVAL_MS);
    }

    #[test]
    fn empty_document_yields_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(load_json(&dir, "{}"), Settings::default());
    }

    #[test]
    fn sequence_documents_are_tolerated_as_defaults() {
        // serde accepts a struct from a JSON array, so an empty array means
        // "every field default"; it is parseable and must not be reported as
        // corruption (and therefore must not be backed up).
        let dir = tempfile::tempdir().expect("tempdir");
        let path = settings_path_in(&dir);
        fs::write(&path, "[]").expect("write fixture");

        assert_eq!(Settings::load_from(&path), Settings::default());
        assert!(
            path.exists(),
            "a parseable document must not be moved aside"
        );
    }

    #[test]
    fn serde_names_are_snake_case() {
        assert_eq!(
            serde_json::to_string(&ThemeMode::System).expect("serialize"),
            "\"system\""
        );
        assert_eq!(
            serde_json::to_string(&ThemeMode::Light).expect("serialize"),
            "\"light\""
        );
        assert_eq!(
            serde_json::to_string(&ThemeMode::Dark).expect("serialize"),
            "\"dark\""
        );
        assert_eq!(
            serde_json::to_string(&Language::System).expect("serialize"),
            "\"system\""
        );
        assert_eq!(
            serde_json::to_string(&Language::English).expect("serialize"),
            "\"english\""
        );
        assert_eq!(
            serde_json::to_string(&Language::Chinese).expect("serialize"),
            "\"chinese\""
        );

        // The `ALL` lists match the exhaustive variant sets and round-trip.
        assert_eq!(ThemeMode::ALL.len(), 3);
        assert_eq!(Language::ALL.len(), 3);
        for theme in ThemeMode::ALL {
            let json = serde_json::to_string(&theme).expect("serialize");
            assert_eq!(
                serde_json::from_str::<ThemeMode>(&json).expect("deserialize"),
                theme
            );
        }
        for language in Language::ALL {
            let json = serde_json::to_string(&language).expect("serialize");
            assert_eq!(
                serde_json::from_str::<Language>(&json).expect("deserialize"),
                language
            );
        }
    }

    #[test]
    fn save_replaces_the_file_atomically_without_leftovers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = settings_path_in(&dir);

        Settings::default().save_to(&path).expect("first save");
        let first = read_json(&path);

        custom_settings().save_to(&path).expect("second save");
        let second = read_json(&path);

        assert_ne!(first, second);
        assert_eq!(second["theme"].as_str(), Some("dark"));

        let mut entries: Vec<String> = fs::read_dir(dir.path())
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        entries.sort();
        assert_eq!(entries, vec![SETTINGS_FILE.to_owned()]);

        assert_eq!(Settings::load_from(&path), custom_settings());
    }

    #[cfg(unix)]
    #[test]
    fn created_directories_and_files_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("nested");
        let path = nested.join("deeper").join(SETTINGS_FILE);

        Settings::default().save_to(&path).expect("save");

        let dir_mode = fs::metadata(nested.join("deeper"))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);

        let file_mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
    }

    #[test]
    fn settings_json_is_independent_of_profiles_json() {
        // Both modules share the same directory but write distinct files.
        let dir = tempfile::tempdir().expect("tempdir");
        let profiles = crate::profiles::ProfileStore::default();
        profiles
            .save_to(dir.path().join(crate::profiles::PROFILES_FILE))
            .expect("save profiles");
        custom_settings()
            .save_to(settings_path_in(&dir))
            .expect("save settings");

        assert_eq!(
            Settings::load_from(settings_path_in(&dir)),
            custom_settings()
        );
        assert_eq!(
            crate::profiles::ProfileStore::load_from(
                dir.path().join(crate::profiles::PROFILES_FILE)
            ),
            profiles
        );
    }
}
