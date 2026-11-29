//! Persistent multi-profile store for the OP1 8k v2.
//!
//! The mouse firmware keeps exactly one configuration in its payload, so the
//! application keeps the user's named configurations on disk and pushes the
//! selected one to the device when the user applies it.
//!
//! # Storage layout
//!
//! * Directory: `$XDG_CONFIG_HOME/opengear`, falling back to
//!   `~/.config/opengear` (see [`config_dir`]).
//! * [`PROFILES_FILE`] — this module's store (see [`ProfileStore`]).
//! * [`SETTINGS_FILE`] — application settings (see [`crate::settings`]).
//!
//! Files are written atomically: the payload is serialized to a temporary file
//! in the same directory, `fsync`ed, then renamed over the destination. New
//! directories are created with mode `0700` and the data file with `0600`.
//! Switching profiles therefore never leaves a half-written `profiles.json`
//! behind, even if the application is killed mid-save.
//!
//! # Loading never fails
//!
//! [`ProfileStore::load`] and [`ProfileStore::load_from`] return a usable store
//! for every input:
//!
//! * missing directory/file — the default store (one profile named
//!   [`DEFAULT_PROFILE_NAME`] copied from [`MouseConfig::default`]);
//! * corrupt JSON — the file is renamed to `<name>.corrupt-<unix-timestamp>`
//!   and the default store is returned; the original bytes are never deleted;
//! * partially invalid JSON — unknown fields are ignored and missing or
//!   inconsistent values are repaired in memory (ids, names, timestamps and
//!   the active selection), but the stored configurations are kept verbatim.
//!
//! Configurations are *not* dropped or rewritten by the loader even when they
//! no longer validate; call [`Profile::validate`] to surface those in the UI.
//!
//! # UI integration
//!
//! ```no_run
//! use opengear::profiles::ProfileStore;
//! use opengear::protocol::MouseConfig;
//!
//! let mut store = ProfileStore::load(); // never fails
//! let id = store.create("Gaming", &MouseConfig::default()).unwrap();
//! assert!(store.set_active(&id)); // which profile to push to the device
//! store.update_config(&id, &MouseConfig::default()).unwrap();
//! store.save().expect("failed to persist profiles");
//! ```
//!
//! * Every mutation only changes memory. Call [`ProfileStore::save`] after the
//!   edit is committed (or debounced); the store keeps no background state and
//!   saving is cheap because the file is small.
//! * `active_id` is advisory: it records which profile the UI intends to load
//!   on the device. The store never talks to hardware; the UI applies
//!   [`ProfileStore::active_profile`] through the device layer, then saves.
//! * Configs cannot be edited in place (there is no `profiles_mut`): build the
//!   edited [`MouseConfig`] and hand it to [`ProfileStore::update_config`] so
//!   timestamps stay correct and active-selection invariants are preserved.
//! * [`ProfileStore::profiles`] is ordered; [`ProfileStore::move_up`]/
//!   [`ProfileStore::move_down`] reorder the list for the profile picker.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::protocol::{MouseConfig, ProtocolError};

/// Name of the application directory inside the user's config directory.
pub const CONFIG_DIR_NAME: &str = "opengear";

/// File name of the profile store inside [`config_dir`].
pub const PROFILES_FILE: &str = "profiles.json";

/// File name of the application settings inside [`config_dir`].
///
/// The settings themselves live in [`crate::settings`]; the path lives here
/// because this module owns the per-user config directory.
pub const SETTINGS_FILE: &str = "settings.json";

/// On-disk format version written by [`ProfileStore::save`].
///
/// Readers accept any version; saving always writes this version.
pub const STORE_VERSION: u32 = 1;

/// Name given to the profile created for a fresh installation.
pub const DEFAULT_PROFILE_NAME: &str = "Default";

/// Resolve the per-user configuration directory of the application.
///
/// Honours `$XDG_CONFIG_HOME` when it is set to an absolute path (a relative
/// value is ignored, as required by the XDG base directory specification) and
/// otherwise falls back to `$HOME/.config`. The returned path already includes
/// the [`CONFIG_DIR_NAME`] component.
///
/// If neither variable yields a usable path the system temporary directory is
/// used as a last resort (with a warning): the application keeps running with
/// defaults instead of panicking, but nothing persists across a reboot.
/// Nothing is created by this function; directories are created on save.
pub fn config_dir() -> PathBuf {
    match resolve_config_dir(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    ) {
        Some(dir) => dir,
        None => {
            let fallback = std::env::temp_dir().join(CONFIG_DIR_NAME);
            log::warn!(
                "$XDG_CONFIG_HOME and $HOME are unset; using {} (settings will not survive a reboot)",
                fallback.display()
            );
            fallback
        }
    }
}

/// Path of `profiles.json`.
pub fn profiles_path() -> PathBuf {
    config_dir().join(PROFILES_FILE)
}

/// Path of `settings.json`.
pub fn settings_path() -> PathBuf {
    config_dir().join(SETTINGS_FILE)
}

/// Pure path-resolution helper, separated from [`config_dir`] so it can be
/// unit-tested without mutating the process environment.
fn resolve_config_dir(
    xdg_config_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(xdg_config_home) = xdg_config_home {
        if !xdg_config_home.is_empty() {
            let path = PathBuf::from(&xdg_config_home);
            if path.is_absolute() {
                return Some(path.join(CONFIG_DIR_NAME));
            }
            log::debug!(
                "ignoring relative $XDG_CONFIG_HOME value {:?}",
                xdg_config_home
            );
        }
    }
    let home = home.filter(|home| !home.is_empty())?;
    Some(PathBuf::from(home).join(".config").join(CONFIG_DIR_NAME))
}

/// Errors returned by the mutating/extended API of this module.
///
/// Loading never returns an error: [`ProfileStore::load`] and
/// [`ProfileStore::load_from`] recover from every failure mode and report
/// problems through the `log` crate instead.
#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    /// Persisting or importing the store failed at the filesystem level.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// The store JSON could not be serialized/deserialized.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// The given profile id does not exist in this store.
    #[error("unknown profile {0:?}")]
    UnknownProfile(String),
    /// A profile name was empty (or only whitespace).
    #[error("profile name must not be empty")]
    EmptyName,
    /// Deleting the only remaining profile is refused.
    #[error("the last profile cannot be deleted")]
    LastProfile,
}

/// One named mouse configuration.
///
/// Profiles are stored as plain data; edit them through [`ProfileStore`]
/// methods so ordering, timestamps and the active selection stay consistent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    /// Stable machine identifier (`p-<hex>`); never shown to the user.
    ///
    /// Ids survive renames and reordering and are referenced by
    /// [`ProfileStore::active_id`].
    pub id: String,
    /// User-visible profile name.
    pub name: String,
    /// Free-form notes; may contain any text.
    pub notes: String,
    /// Creation time as Unix seconds.
    pub created_unix: i64,
    /// Last modification time as Unix seconds.
    pub updated_unix: i64,
    /// The configuration itself.
    ///
    /// Kept verbatim even if it no longer validates (for example after a
    /// firmware change); use [`Profile::validate`] to detect that case.
    pub config: MouseConfig,
}

impl Default for Profile {
    fn default() -> Self {
        Self::new(DEFAULT_PROFILE_NAME, MouseConfig::default())
    }
}

impl Profile {
    /// Create a profile with a fresh id and the current timestamps.
    ///
    /// The name is trimmed; empty names are allowed here but rejected by
    /// [`ProfileStore::create`] and [`ProfileStore::rename`]. Use
    /// [`ProfileStore::create`] to add a profile to a store.
    pub fn new(name: impl Into<String>, config: MouseConfig) -> Self {
        let now = unix_now();
        Self {
            id: new_profile_id(|_| false),
            name: name.into().trim().to_owned(),
            notes: String::new(),
            created_unix: now,
            updated_unix: now,
            config,
        }
    }

    /// Validate the contained [`MouseConfig`].
    ///
    /// The UI should call this for the active profile and show a warning
    /// instead of silently dropping or rewriting user data.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        self.config.validate()
    }

    fn touch(&mut self) {
        self.updated_unix = unix_now();
    }
}

/// The complete, versioned profile collection stored in [`PROFILES_FILE`].
///
/// Invariants maintained by this module:
///
/// * `profiles` is never empty;
/// * ids are non-empty and unique, and `active_id` always refers to a profile
///   in the store;
/// * `version` is the format version ([`STORE_VERSION`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileStore {
    /// On-disk format version; see [`STORE_VERSION`].
    version: u32,
    /// Id of the profile the UI intends to apply to the device, if any.
    active_id: Option<String>,
    /// Profiles in user-defined order; never empty.
    profiles: Vec<Profile>,
}

impl Default for ProfileStore {
    fn default() -> Self {
        let profile = Profile::default();
        let active_id = Some(profile.id.clone());
        Self {
            version: STORE_VERSION,
            active_id,
            profiles: vec![profile],
        }
    }
}

impl ProfileStore {
    /// Load the store from the standard config directory.
    ///
    /// Never fails: see the [module documentation](self) for the recovery
    /// rules. This does not create the config directory; that happens on the
    /// first successful [`save`][Self::save].
    pub fn load() -> Self {
        Self::load_from(profiles_path())
    }

    /// Load the store from an explicit path (tests, tools, portable mode).
    ///
    /// Never fails and never panics, even for unreadable or corrupt files.
    pub fn load_from(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        let mut store = match read_json_with_recovery::<ProfileStore>(path) {
            Some(store) => store,
            None => return Self::default(),
        };
        store.sanitize();
        store
    }

    /// Atomically persist the store to the standard config directory.
    ///
    /// Creates the directory (mode `0700`) when needed and writes the file
    /// (mode `0600`) through a temporary file + `fsync` + rename.
    pub fn save(&self) -> Result<(), ProfileError> {
        self.save_to(profiles_path())
    }

    /// Atomically persist the store to an explicit path.
    pub fn save_to(&self, path: impl AsRef<Path>) -> Result<(), ProfileError> {
        let bytes = serde_json::to_vec_pretty(self)?;
        write_atomic(path.as_ref(), &bytes)?;
        Ok(())
    }

    /// On-disk format version of this store.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Profiles in user-defined order.
    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }

    /// Number of profiles; always at least one.
    pub fn len(&self) -> usize {
        self.profiles.len()
    }

    /// Always `false` for stores created by this module.
    ///
    /// Present for symmetry with [`len`][Self::len]; the loader guarantees at
    /// least one profile.
    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    /// Id of the active profile.
    pub fn active_id(&self) -> Option<&str> {
        self.active_id.as_deref()
    }

    /// The active profile, if the selection was ever resolved.
    ///
    /// Loaded stores always have one; the value is the configuration the UI
    /// should push to the device. This is the method the app/UI layer uses.
    pub fn active_profile(&self) -> Option<&Profile> {
        self.active_id
            .as_deref()
            .and_then(|id| self.get(id))
            .or_else(|| self.profiles.first())
    }

    /// Look up a profile by id.
    pub fn get(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }

    /// Select the profile that the UI should apply to the device next.
    ///
    /// Returns `false` (leaving the selection unchanged) when `id` is not a
    /// profile of this store, so unknown ids never cause a panic. Only changes
    /// memory; call [`save`][Self::save] to persist the choice.
    pub fn set_active(&mut self, id: &str) -> bool {
        if self.index_of(id).is_none() {
            return false;
        }
        self.active_id = Some(id.to_owned());
        true
    }

    /// Append a new profile and return its id.
    ///
    /// `name` is trimmed; empty names are rejected with
    /// [`ProfileError::EmptyName`]. The config is stored verbatim (call
    /// [`MouseConfig::validate`] first if the caller needs that guarantee).
    /// The active profile is left unchanged.
    pub fn create(&mut self, name: &str, config: &MouseConfig) -> Result<String, ProfileError> {
        let name = checked_name(name)?;
        let id = new_profile_id(|candidate| self.profiles.iter().any(|p| p.id == candidate));
        let now = unix_now();
        self.profiles.push(Profile {
            id: id.clone(),
            name,
            notes: String::new(),
            created_unix: now,
            updated_unix: now,
            config: config.clone(),
        });
        Ok(id)
    }

    /// Copy a profile, inserting the copy directly after the original.
    ///
    /// The copy gets a fresh id and a locale-neutral name suffix
    /// (`"Name (2)"`, `"Name (3)"`, ...). Returns the id of the copy.
    pub fn duplicate(&mut self, id: &str) -> Result<String, ProfileError> {
        let index = self
            .index_of(id)
            .ok_or_else(|| ProfileError::UnknownProfile(id.to_owned()))?;
        let mut copy = self.profiles[index].clone();
        copy.name = self.unique_copy_name(&copy.name);
        copy.id = new_profile_id(|candidate| self.profiles.iter().any(|p| p.id == candidate));
        let now = unix_now();
        copy.created_unix = now;
        copy.updated_unix = now;
        let copy_id = copy.id.clone();
        self.profiles.insert(index + 1, copy);
        Ok(copy_id)
    }

    /// Rename a profile. `name` is trimmed; empty names are rejected.
    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), ProfileError> {
        let name = checked_name(name)?;
        let index = self
            .index_of(id)
            .ok_or_else(|| ProfileError::UnknownProfile(id.to_owned()))?;
        let profile = &mut self.profiles[index];
        profile.name = name;
        profile.touch();
        Ok(())
    }

    /// Replace a profile's notes. The notes are stored verbatim.
    pub fn set_notes(&mut self, id: &str, notes: &str) -> Result<(), ProfileError> {
        let index = self
            .index_of(id)
            .ok_or_else(|| ProfileError::UnknownProfile(id.to_owned()))?;
        let profile = &mut self.profiles[index];
        profile.notes = notes.to_owned();
        profile.touch();
        Ok(())
    }

    /// Replace a profile's configuration.
    ///
    /// The config is stored verbatim; invalid configs are preserved so the UI
    /// can flag them rather than the store silently mangling user data.
    pub fn update_config(&mut self, id: &str, config: &MouseConfig) -> Result<(), ProfileError> {
        let index = self
            .index_of(id)
            .ok_or_else(|| ProfileError::UnknownProfile(id.to_owned()))?;
        let profile = &mut self.profiles[index];
        profile.config = config.clone();
        profile.touch();
        Ok(())
    }

    /// Delete a profile.
    ///
    /// Refuses to delete the last remaining profile
    /// ([`ProfileError::LastProfile`]). If the deleted profile was active, the
    /// profile that took its place (or the new last one) becomes active.
    pub fn delete(&mut self, id: &str) -> Result<(), ProfileError> {
        let index = self
            .index_of(id)
            .ok_or_else(|| ProfileError::UnknownProfile(id.to_owned()))?;
        if self.profiles.len() <= 1 {
            return Err(ProfileError::LastProfile);
        }
        self.profiles.remove(index);
        if self.active_id.as_deref() == Some(id) {
            let next = index.min(self.profiles.len() - 1);
            self.active_id = Some(self.profiles[next].id.clone());
        }
        Ok(())
    }

    /// Move a profile one slot towards the front. Returns whether it moved.
    pub fn move_up(&mut self, id: &str) -> bool {
        match self.index_of(id) {
            Some(0) | None => false,
            Some(index) => {
                self.profiles.swap(index - 1, index);
                true
            }
        }
    }

    /// Move a profile one slot towards the end. Returns whether it moved.
    pub fn move_down(&mut self, id: &str) -> bool {
        match self.index_of(id) {
            None => false,
            Some(index) if index + 1 >= self.profiles.len() => false,
            Some(index) => {
                self.profiles.swap(index, index + 1);
                true
            }
        }
    }

    /// Serialize the whole store as pretty JSON (for backup/export files).
    pub fn export_json(&self) -> Result<String, ProfileError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Replace the whole store with a JSON document produced by
    /// [`export_json`][Self::export_json].
    ///
    /// The imported document is repaired exactly like a loaded file. On error
    /// (invalid JSON) the current store is left untouched.
    pub fn import_json(&mut self, json: &str) -> Result<(), ProfileError> {
        let mut imported: ProfileStore = serde_json::from_str(json)?;
        imported.sanitize();
        *self = imported;
        Ok(())
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.profiles.iter().position(|profile| profile.id == id)
    }

    /// Generate a copy name that does not collide with an existing one.
    fn unique_copy_name(&self, base: &str) -> String {
        let mut suffix = 2_u32;
        loop {
            let candidate = format!("{base} ({suffix})");
            if !self
                .profiles
                .iter()
                .any(|profile| profile.name == candidate)
            {
                return candidate;
            }
            suffix = suffix.saturating_add(1);
        }
    }

    /// Repair in-memory invariants after loading untrusted JSON.
    ///
    /// Keeps every profile and every configuration; only metadata is repaired:
    ///
    /// * `version` is normalized to [`STORE_VERSION`];
    /// * missing/duplicate ids get fresh unique ids;
    /// * blank names become `Profile <n>`, surrounding whitespace is trimmed;
    /// * missing timestamps are filled in, an `updated` stamp older than the
    ///   creation stamp is raised to it;
    /// * an empty profile list gets the default profile;
    /// * `active_id` that does not reference a profile falls back to the first
    ///   profile.
    fn sanitize(&mut self) {
        self.version = STORE_VERSION;
        let now = unix_now();
        let mut profiles = std::mem::take(&mut self.profiles);

        let mut taken_ids: HashSet<String> = HashSet::with_capacity(profiles.len());
        for (index, profile) in profiles.iter_mut().enumerate() {
            let id = profile.id.trim().to_owned();
            if id.is_empty() || taken_ids.contains(&id) {
                let fresh = new_profile_id(|candidate| taken_ids.contains(candidate));
                log::warn!(
                    "profile #{} had a missing or duplicate id; assigned {fresh}",
                    index + 1
                );
                taken_ids.insert(fresh.clone());
                profile.id = fresh;
            } else {
                profile.id = id;
                taken_ids.insert(profile.id.clone());
            }

            let name = profile.name.trim();
            if name.is_empty() {
                profile.name = format!("Profile {}", index + 1);
            } else if name.len() != profile.name.len() {
                profile.name = name.to_owned();
            }

            if profile.created_unix <= 0 {
                profile.created_unix = now;
            }
            if profile.updated_unix <= 0 || profile.updated_unix < profile.created_unix {
                profile.updated_unix = profile.created_unix;
            }
        }

        if profiles.is_empty() {
            log::warn!("profile store contained no profiles; created the default profile");
            profiles.push(Profile::default());
        }

        let active = self
            .active_id
            .take()
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
        self.active_id = match active {
            Some(id) if profiles.iter().any(|profile| profile.id == id) => Some(id),
            _ => profiles.first().map(|profile| profile.id.clone()),
        };

        self.profiles = profiles;
    }
}

/// Current wall-clock time as Unix seconds.
///
/// Returns `0` if the system clock is set before 1970; never panics.
pub(crate) fn unix_now() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs().min(i64::MAX as u64) as i64,
        Err(_) => 0,
    }
}

/// Counter that makes generated ids unique even within the same millisecond.
static PROFILE_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Generate a new lowercase-hex profile id (`p-<millis>-<counter>`).
///
/// `is_taken` is consulted repeatedly until an unused id is found, so the
/// result is unique with respect to the caller's set. No external crate and no
/// random number generator is involved, which keeps ids unique per process and
/// stable to sort/debug.
fn new_profile_id(is_taken: impl Fn(&str) -> bool) -> String {
    loop {
        let millis = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_millis().min(u64::MAX as u128) as u64,
            Err(_) => 0,
        };
        let sequence = PROFILE_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
        let id = format!("p-{millis:012x}-{sequence:06x}");
        if !is_taken(&id) {
            return id;
        }
    }
}

/// Trim and validate a user-supplied profile name.
fn checked_name(name: &str) -> Result<String, ProfileError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ProfileError::EmptyName);
    }
    Ok(name.to_owned())
}

// ---------------------------------------------------------------------------
// Low-level persistence helpers.
//
// These are shared with `crate::settings` (which owns the same file format and
// atomic-save guarantees but is a separate module). They live here because
// this module owns the path resolution.
// ---------------------------------------------------------------------------

/// Read and deserialize `path`, recovering from corrupt or unreadable files.
///
/// Returns `None` (the caller substitutes defaults) when:
///
/// * the file does not exist (this is not an error and nothing is created);
/// * the file cannot be read;
/// * the file is not valid JSON for `T` — in which case it is renamed to
///   `<name>.corrupt-<unix-timestamp>` so the user's bytes are preserved for
///   inspection instead of being overwritten by the next save.
pub(crate) fn read_json_with_recovery<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            log::debug!("{} does not exist yet; using defaults", path.display());
            return None;
        }
        Err(error) => {
            log::warn!("cannot read {} ({error}); using defaults", path.display());
            return None;
        }
    };

    match serde_json::from_slice(&bytes) {
        Ok(value) => Some(value),
        Err(error) => {
            log::warn!(
                "{} is corrupt ({error}); backing it up and using defaults",
                path.display()
            );
            backup_corrupt_file(path);
            None
        }
    }
}

/// Rename a corrupt file out of the way, returning the backup path on success.
///
/// The backup name is `<file name>.corrupt-<unix-timestamp>` in the same
/// directory; a numeric suffix is added if that name is already taken. Bounded
/// to 64 attempts and never panics.
pub(crate) fn backup_corrupt_file(path: &Path) -> Option<PathBuf> {
    let file_name = path.file_name()?;
    let stamp = unix_now();

    for attempt in 0..64_u32 {
        let mut backup_name = file_name.to_os_string();
        backup_name.push(format!(".corrupt-{stamp}"));
        if attempt > 0 {
            backup_name.push(format!("-{attempt}"));
        }
        let candidate = path.with_file_name(&backup_name);
        if candidate.exists() {
            continue;
        }
        return match fs::rename(path, &candidate) {
            Ok(()) => {
                log::warn!(
                    "backed up corrupt file {} -> {}",
                    path.display(),
                    candidate.display()
                );
                Some(candidate)
            }
            Err(error) => {
                log::warn!(
                    "failed to back up corrupt file {} ({error})",
                    path.display()
                );
                None
            }
        };
    }
    None
}

/// Atomically replace `path` with `bytes`.
///
/// Writes `.<file name>.tmp-<pid>-<counter>` in the same directory, syncs it,
/// then renames it over the destination (atomic on POSIX filesystems) and
/// best-effort fsyncs the directory. Creates missing directories with mode
/// `0700` and the data file with mode `0600` on Unix. On failure the temporary
/// file is removed and the previous file (if any) is left untouched.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    create_dir_all_private(&parent)?;

    let temp = temp_path_for(path, &parent)?;
    let result = write_and_rename(&temp, path, bytes);
    if result.is_err() {
        // Best effort: never leave stale temporary files behind.
        let _ = fs::remove_file(&temp);
    }
    result
}

fn write_and_rename(temp: &Path, destination: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);

    fs::rename(temp, destination)?;
    sync_directory(destination);
    Ok(())
}

fn temp_path_for(path: &Path, parent: &Path) -> io::Result<PathBuf> {
    let file_name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "config path has no file name component",
        )
    })?;
    let sequence = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = OsString::from(".");
    name.push(file_name);
    name.push(format!(".tmp-{}-{sequence}", std::process::id()));
    Ok(parent.join(name))
}

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Create `dir` (and missing ancestors) with private permissions on Unix.
fn create_dir_all_private(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        // `mode` only applies to directories that are actually created, so an
        // existing directory chosen by the user keeps its permissions.
        builder.recursive(true).mode(0o700);
        builder.create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// Best-effort `fsync` of the directory containing `path` so the rename is
/// durable after a crash. Failures are logged, not reported: the data is
/// already safely written and this is only a durability nicety.
fn sync_directory(path: &Path) {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    match fs::File::open(parent) {
        Ok(directory) => {
            if let Err(error) = directory.sync_all() {
                log::debug!("could not fsync directory {} ({error})", parent.display());
            }
        }
        Err(error) => {
            log::debug!(
                "could not open directory {} for fsync ({error})",
                parent.display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// A valid config that differs from the default in several fields, so a
    /// broken serialization roundtrip cannot hide behind default values.
    fn sample_config(polling_hz: u32) -> MouseConfig {
        let mut config = MouseConfig {
            polling_hz,
            angle_snapping: true,
            ..MouseConfig::default()
        };
        config.cpi_stages[0] = crate::protocol::CpiStage::split(800, 1600);
        config
    }

    fn store_path(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join(PROFILES_FILE)
    }

    fn read_json(path: &Path) -> serde_json::Value {
        serde_json::from_slice(&fs::read(path).expect("read JSON")).expect("parse JSON")
    }

    fn load_json(dir: &tempfile::TempDir, json: &str) -> ProfileStore {
        let path = store_path(dir);
        fs::write(&path, json).expect("write JSON fixture");
        ProfileStore::load_from(&path)
    }

    fn profile_ids(store: &ProfileStore) -> Vec<String> {
        store
            .profiles()
            .iter()
            .map(|profile| profile.id.clone())
            .collect()
    }

    #[test]
    fn default_store_has_one_active_default_profile() {
        let store = ProfileStore::default();
        assert_eq!(store.version(), STORE_VERSION);
        assert_eq!(store.len(), 1);
        assert!(!store.is_empty());

        let active = store.active_profile().expect("active profile");
        assert_eq!(active.name, DEFAULT_PROFILE_NAME);
        assert_eq!(active.config, MouseConfig::default());
        assert_eq!(store.active_id(), Some(active.id.as_str()));
        assert!(!active.id.is_empty());
        assert!(active.validate().is_ok());
    }

    #[test]
    fn loading_a_missing_file_yields_defaults_without_creating_anything() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join(PROFILES_FILE);

        let store = ProfileStore::load_from(&path);

        assert_eq!(store.len(), 1);
        assert_eq!(
            store.active_profile().expect("active").name,
            DEFAULT_PROFILE_NAME
        );
        assert!(!dir.path().join("nested").exists());
        assert_eq!(fs::read_dir(dir.path()).expect("read dir").count(), 0);
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join(PROFILES_FILE);

        let mut store = ProfileStore::default();
        let id = store
            .create("Gaming", &sample_config(1000))
            .expect("create profile");
        assert!(store.set_active(&id));
        store.set_notes(&id, "1600 CPI, 2 stages").expect("notes");
        store.save_to(&path).expect("save");

        assert!(path.exists());
        let loaded = ProfileStore::load_from(&path);
        assert_eq!(loaded, store);

        let raw = read_json(&path);
        assert_eq!(raw["version"].as_u64(), Some(u64::from(STORE_VERSION)));
        assert_eq!(raw["active_id"].as_str(), Some(id.as_str()));
        assert_eq!(raw["profiles"].as_array().expect("profiles array").len(), 2);
    }

    #[test]
    fn save_replaces_the_file_atomically_without_leftovers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = store_path(&dir);

        let mut store = ProfileStore::default();
        store.save_to(&path).expect("first save");
        let first = read_json(&path);

        store
            .create("Second", &sample_config(2000))
            .expect("create profile");
        store.save_to(&path).expect("second save");
        let second = read_json(&path);

        assert_ne!(first, second);
        assert_eq!(second["profiles"].as_array().expect("array").len(), 2);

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
        assert_eq!(entries, vec![PROFILES_FILE.to_owned()]);

        assert_eq!(ProfileStore::load_from(&path), store);
    }

    #[test]
    fn corrupt_files_are_backed_up_and_never_panic() {
        let cases: [&[u8]; 6] = [
            b"",
            b"{ this is not json",
            b"[1, 2, 3]",
            b"null",
            b"42",
            &[0xff, 0xfe, 0x00],
        ];

        for (index, bytes) in cases.iter().enumerate() {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join(format!("profiles-{index}.json"));
            fs::write(&path, *bytes).expect("write corrupt fixture");

            let store = ProfileStore::load_from(&path);

            assert_eq!(store.len(), 1, "case {index}");
            assert_eq!(
                store.active_profile().expect("active").name,
                DEFAULT_PROFILE_NAME,
                "case {index}"
            );
            assert!(!path.exists(), "case {index}: corrupt file must move aside");

            let prefix = format!("profiles-{index}.json.corrupt-");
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
    fn a_valid_file_is_not_backed_up() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = store_path(&dir);
        ProfileStore::default().save_to(&path).expect("save");

        let store = ProfileStore::load_from(&path);
        assert_eq!(store.len(), 1);

        let entries: Vec<String> = fs::read_dir(dir.path())
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(entries, vec![PROFILES_FILE.to_owned()]);
    }

    #[test]
    fn unknown_json_fields_are_tolerated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let json = r#"{
            "version": 1,
            "some_future_store_field": {"nested": [1, 2, 3]},
            "active_id": "keep-me",
            "profiles": [
                {
                    "id": "keep-me",
                    "name": "Main",
                    "another_future_profile_field": true,
                    "config": {
                        "polling_hz": 1000,
                        "another_future_config_field": "ignored"
                    }
                }
            ]
        }"#;

        let store = load_json(&dir, json);

        assert_eq!(store.len(), 1);
        assert_eq!(store.active_id(), Some("keep-me"));
        let profile = store.get("keep-me").expect("profile kept");
        assert_eq!(profile.name, "Main");
        assert_eq!(profile.config.polling_hz, 1000);
        // Fields absent from the document fall back to their defaults.
        assert!(!profile.config.angle_snapping);
        assert_eq!(profile.notes, "");
        assert!(profile.created_unix > 0);
        assert!(profile.updated_unix >= profile.created_unix);

        // Saving and reloading keeps working (unknown fields are dropped).
        let path = store_path(&dir);
        store.save_to(&path).expect("save");
        assert_eq!(ProfileStore::load_from(&path), store);
    }

    #[test]
    fn a_store_without_profiles_gets_the_default_one() {
        let dir = tempfile::tempdir().expect("tempdir");

        for json in [r#"{}"#, r#"{"profiles": []}"#] {
            let store = load_json(&dir, json);
            assert_eq!(store.len(), 1);
            assert_eq!(
                store.active_profile().expect("active").name,
                DEFAULT_PROFILE_NAME
            );
            assert_eq!(store.version(), STORE_VERSION);
        }
    }

    #[test]
    fn invalid_metadata_is_repaired_but_profiles_are_kept() {
        let dir = tempfile::tempdir().expect("tempdir");
        let json = r#"{
            "version": 0,
            "active_id": "does-not-exist",
            "profiles": [
                {"name": "Alpha"},
                {"id": "", "name": "", "notes": "keep me", "created_unix": -5},
                {"id": "dup", "name": "  Dup one  "},
                {"id": "dup", "name": "Dup two"}
            ]
        }"#;

        let store = load_json(&dir, json);

        assert_eq!(store.len(), 4, "no profile may be dropped");
        assert_eq!(store.version(), STORE_VERSION);

        let ids: Vec<&str> = store.profiles().iter().map(|p| p.id.as_str()).collect();
        assert!(ids.iter().all(|id| !id.is_empty()));
        let unique: HashSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "ids must be unique");

        let names: Vec<&str> = store.profiles().iter().map(|p| p.name.as_str()).collect();
        assert!(names.iter().all(|name| !name.trim().is_empty()));
        assert_eq!(names[0], "Alpha");
        assert_eq!(names[2], "Dup one");
        assert_eq!(store.profiles()[1].notes, "keep me");
        assert!(store.profiles()[1].created_unix > 0);
        assert!(store.profiles()[1].updated_unix >= store.profiles()[1].created_unix);

        // The dangling active id falls back to the first profile.
        assert_eq!(store.active_id(), Some(ids[0]));
    }

    #[test]
    fn missing_active_id_falls_back_to_the_first_profile() {
        let dir = tempfile::tempdir().expect("tempdir");

        for json in [
            r#"{"profiles": [{"id": "a", "name": "A"}, {"id": "b", "name": "B"}]}"#,
            r#"{"active_id": null, "profiles": [{"id": "a", "name": "A"}]}"#,
        ] {
            let store = load_json(&dir, json);
            assert_eq!(store.active_id(), Some("a"));
            assert_eq!(store.active_profile().expect("active").id, "a");
        }
    }

    #[test]
    fn create_and_get_profile() {
        let mut store = ProfileStore::default();
        let original_active = store.active_id().expect("active id").to_owned();

        let id = store
            .create("  Gaming  ", &sample_config(1000))
            .expect("create");

        assert_eq!(store.len(), 2);
        let profile = store.get(&id).expect("created profile");
        assert_eq!(profile.name, "Gaming");
        assert_eq!(profile.config, sample_config(1000));
        assert_eq!(profile.notes, "");
        assert!(profile.created_unix > 0);
        assert!(profile.validate().is_ok());
        assert_eq!(store.active_id(), Some(original_active.as_str()));
        assert!(store.get("nope").is_none());
    }

    #[test]
    fn empty_names_are_rejected() {
        let mut store = ProfileStore::default();
        assert!(matches!(
            store.create("", &MouseConfig::default()),
            Err(ProfileError::EmptyName)
        ));
        assert!(matches!(
            store.create(" \t\n ", &MouseConfig::default()),
            Err(ProfileError::EmptyName)
        ));

        let id = store
            .create("Kept", &MouseConfig::default())
            .expect("create");
        assert!(matches!(
            store.rename(&id, "   "),
            Err(ProfileError::EmptyName)
        ));
        assert_eq!(store.get(&id).expect("profile").name, "Kept");
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn duplicate_profile_gets_a_unique_name_and_id() {
        let mut store = ProfileStore::default();
        let id = store.create("Work", &sample_config(500)).expect("create");

        let copy = store.duplicate(&id).expect("duplicate");
        assert_ne!(copy, id);
        assert_eq!(store.len(), 3);
        assert_eq!(store.get(&copy).expect("copy").name, "Work (2)");
        assert_eq!(store.get(&copy).expect("copy").config, sample_config(500));

        // The copy is placed directly after its original.
        let ids = profile_ids(&store);
        let original_index = ids
            .iter()
            .position(|candidate| *candidate == id)
            .expect("original");
        assert_eq!(ids[original_index + 1], copy);

        let third = store.duplicate(&id).expect("duplicate again");
        assert_eq!(store.get(&third).expect("third").name, "Work (3)");

        assert!(matches!(
            store.duplicate("missing"),
            Err(ProfileError::UnknownProfile(_))
        ));
    }

    #[test]
    fn rename_notes_and_config_updates_are_applied() {
        let mut store = ProfileStore::default();
        let id = store.profiles()[0].id.clone();
        let before = store.get(&id).expect("profile").updated_unix;

        store
            .update_config(&id, &sample_config(2000))
            .expect("update config");
        assert_eq!(store.get(&id).expect("profile").config.polling_hz, 2000);
        assert!(store.get(&id).expect("profile").updated_unix >= before);

        store.rename(&id, "  Renamed  ").expect("rename");
        assert_eq!(store.get(&id).expect("profile").name, "Renamed");

        store
            .set_notes(&id, "1600 CPI\n2 stages")
            .expect("set notes");
        assert_eq!(store.get(&id).expect("profile").notes, "1600 CPI\n2 stages");

        assert!(matches!(
            store.update_config("missing", &MouseConfig::default()),
            Err(ProfileError::UnknownProfile(_))
        ));
        assert!(matches!(
            store.set_notes("missing", "x"),
            Err(ProfileError::UnknownProfile(_))
        ));
    }

    #[test]
    fn delete_keeps_the_active_selection_consistent() {
        let mut store = ProfileStore::default();
        let first = store.profiles()[0].id.clone();
        let second = store
            .create("Second", &MouseConfig::default())
            .expect("create");
        let third = store
            .create("Third", &MouseConfig::default())
            .expect("create");

        // Deleting a non-active profile leaves the selection alone.
        assert!(store.set_active(&first));
        store.delete(&second).expect("delete non-active");
        assert!(store.get(&second).is_none());
        assert_eq!(store.active_id(), Some(first.as_str()));

        // Deleting the active profile selects a surviving one.
        assert!(store.set_active(&third));
        store.delete(&third).expect("delete active");
        assert!(store.get(&third).is_none());
        assert_eq!(store.active_id(), Some(first.as_str()));
        assert!(store.active_profile().is_some());

        assert!(matches!(
            store.delete("missing"),
            Err(ProfileError::UnknownProfile(_))
        ));
    }

    #[test]
    fn deleting_the_last_profile_is_refused() {
        let mut store = ProfileStore::default();
        let only = store.profiles()[0].id.clone();

        assert!(matches!(
            store.delete(&only),
            Err(ProfileError::LastProfile)
        ));
        assert_eq!(store.len(), 1);
        assert_eq!(store.active_id(), Some(only.as_str()));
    }

    #[test]
    fn weird_ids_never_panic() {
        let mut store = ProfileStore::default();
        for id in ["", " ", "../etc/passwd", "💡", "\u{0}", &"x".repeat(10_000)] {
            assert!(store.get(id).is_none());
            assert!(!store.set_active(id));
            assert!(matches!(
                store.delete(id),
                Err(ProfileError::UnknownProfile(_))
            ));
            assert!(matches!(
                store.rename(id, "new"),
                Err(ProfileError::UnknownProfile(_))
            ));
            assert!(matches!(
                store.update_config(id, &MouseConfig::default()),
                Err(ProfileError::UnknownProfile(_))
            ));
        }
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn profiles_can_be_reordered() {
        let mut store = ProfileStore::default();
        let first = store.profiles()[0].id.clone();
        let second = store
            .create("Second", &MouseConfig::default())
            .expect("create");
        let third = store
            .create("Third", &MouseConfig::default())
            .expect("create");

        assert!(!store.move_up(&first));
        assert!(!store.move_down(&third));
        assert!(!store.move_up("missing"));
        assert!(!store.move_down("missing"));

        assert!(store.move_down(&first));
        assert_eq!(
            profile_ids(&store),
            vec![second.clone(), first.clone(), third.clone()]
        );
        assert!(store.move_up(&third));
        assert_eq!(
            profile_ids(&store),
            vec![second.clone(), third.clone(), first.clone()]
        );
    }

    #[test]
    fn export_and_import_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut store = ProfileStore::default();
        let id = store.create("Main", &sample_config(1000)).expect("create");
        assert!(store.set_active(&id));
        store.set_notes(&id, "exported").expect("notes");

        let json = store.export_json().expect("export");
        let mut restored = ProfileStore::load_from(dir.path().join("absent.json"));
        restored.import_json(&json).expect("import");
        assert_eq!(restored, store);

        // A broken import must not modify the current store.
        let before = restored.clone();
        assert!(matches!(
            restored.import_json("{ definitely not json"),
            Err(ProfileError::Json(_))
        ));
        assert_eq!(restored, before);

        // A structurally valid but empty document is repaired like a file.
        restored.import_json("{}").expect("import empty store");
        assert_eq!(restored.len(), 1);
        assert_eq!(
            restored.active_profile().expect("active").name,
            DEFAULT_PROFILE_NAME
        );
    }

    #[test]
    fn save_reports_io_errors_and_cleans_up_temp_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("target-is-a-directory");
        fs::create_dir(&target).expect("create directory");

        let error = ProfileStore::default()
            .save_to(&target)
            .expect_err("saving over a directory must fail");
        assert!(matches!(error, ProfileError::Io(_)));

        let entries: Vec<String> = fs::read_dir(dir.path())
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(entries, vec!["target-is-a-directory".to_owned()]);
    }

    #[cfg(unix)]
    #[test]
    fn created_directories_and_files_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("nested");
        let path = nested.join("deeper").join(PROFILES_FILE);

        ProfileStore::default().save_to(&path).expect("save");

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
    fn config_dir_resolution_follows_the_xdg_spec() {
        let xdg = OsString::from("/tmp/opengear-test-xdg");
        let home = OsString::from("/home/opengear-test");

        assert_eq!(
            resolve_config_dir(Some(xdg.clone()), Some(home.clone())),
            Some(PathBuf::from("/tmp/opengear-test-xdg").join(CONFIG_DIR_NAME))
        );
        assert_eq!(
            resolve_config_dir(None, Some(home.clone())),
            Some(
                PathBuf::from("/home/opengear-test")
                    .join(".config")
                    .join(CONFIG_DIR_NAME)
            )
        );
        // Relative $XDG_CONFIG_HOME values must be ignored.
        assert_eq!(
            resolve_config_dir(Some(OsString::from("relative/path")), Some(home.clone())),
            Some(
                PathBuf::from("/home/opengear-test")
                    .join(".config")
                    .join(CONFIG_DIR_NAME)
            )
        );
        assert_eq!(
            resolve_config_dir(Some(xdg), None),
            Some(PathBuf::from("/tmp/opengear-test-xdg").join(CONFIG_DIR_NAME))
        );
        assert_eq!(resolve_config_dir(None, None), None);
        assert_eq!(
            resolve_config_dir(Some(OsString::from("relative")), None),
            None
        );
        assert_eq!(resolve_config_dir(None, Some(OsString::from(""))), None);
    }

    #[test]
    fn public_paths_point_into_the_config_directory() {
        // Read-only smoke test of the environment-based helpers (they never
        // write anything).
        let dir = config_dir();
        assert!(dir.ends_with(CONFIG_DIR_NAME));
        assert_eq!(profiles_path(), dir.join(PROFILES_FILE));
        assert_eq!(settings_path(), dir.join(SETTINGS_FILE));
    }
}
