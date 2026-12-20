//! Personal defaults and the current login's effective preferences (C-7).
//!
//! "Login only" writes the session store; "default for later logins" writes the
//! persistent store and never reloads an already-running login. Preview never
//! writes either store. Every write checks the expected revision and a failed
//! or conflicting write leaves the published revision untouched.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value as Json};

use crate::dnd::DndPlan;
use crate::model::SaveScope;

pub mod keys {
    pub const LANGUAGE: &str = "language";
    pub const REGION: &str = "region";
    pub const DISPLAY_TIME_ZONE: &str = "display_time_zone";
    pub const DATE_FORMAT: &str = "date_format";
    pub const THEME: &str = "theme";
    pub const ACCENT_COLOR: &str = "accent_color";
    pub const WALLPAPER: &str = "wallpaper";
    pub const LARGE_TEXT: &str = "large_text";
    pub const HIGH_CONTRAST: &str = "high_contrast";
    pub const REDUCE_TRANSPARENCY: &str = "reduce_transparency";
    pub const REDUCE_MOTION: &str = "reduce_motion";
    pub const DND_PLAN: &str = "dnd_plan";
    pub const NEXT_LOGIN_SEAT: &str = "next_login_seat";

    pub fn app_banner(application: &str) -> String {
        format!("app_banner:{application}")
    }
}

static NEXT_TEMP_FILE: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, PartialEq)]
pub enum StoreError {
    Conflict {
        expected: u64,
        current: u64,
        current_value: Option<Json>,
    },
    Invalid(String),
    Io(String),
    /// The formal owner of this scope is unavailable (for example the Session
    /// login-effective context, which Settings cannot read or publish yet).
    Unavailable(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Conflict {
                expected, current, ..
            } => write!(
                formatter,
                "preference revision conflict: expected {expected}, current {current}"
            ),
            StoreError::Invalid(reason) => write!(formatter, "invalid preference: {reason}"),
            StoreError::Io(reason) => write!(formatter, "preference store error: {reason}"),
            StoreError::Unavailable(reason) => {
                write!(formatter, "preference scope unavailable: {reason}")
            }
        }
    }
}

pub trait PreferenceStore {
    fn revision(&self) -> u64;
    fn get(&self, key: &str) -> Option<Json>;
    fn entries(&self) -> BTreeMap<String, Json>;
    fn set(
        &mut self,
        key: &str,
        value: Option<Json>,
        expected_revision: u64,
    ) -> Result<u64, StoreError>;
    fn set_many(
        &mut self,
        entries: &[(String, Option<Json>)],
        expected_revision: u64,
    ) -> Result<u64, StoreError>;
}

#[derive(Debug, Clone, Default)]
pub struct MemoryStore {
    revision: u64,
    values: BTreeMap<String, Json>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &BTreeMap<String, Json> {
        &self.values
    }
}

impl PreferenceStore for MemoryStore {
    fn revision(&self) -> u64 {
        self.revision
    }

    fn get(&self, key: &str) -> Option<Json> {
        self.values.get(key).cloned()
    }

    fn entries(&self) -> BTreeMap<String, Json> {
        self.values.clone()
    }

    fn set(
        &mut self,
        key: &str,
        value: Option<Json>,
        expected_revision: u64,
    ) -> Result<u64, StoreError> {
        self.set_many(&[(key.to_string(), value)], expected_revision)
    }

    fn set_many(
        &mut self,
        entries: &[(String, Option<Json>)],
        expected_revision: u64,
    ) -> Result<u64, StoreError> {
        if expected_revision != self.revision {
            let (first_key, _) = entries.first().cloned().unwrap_or_default();
            return Err(StoreError::Conflict {
                expected: expected_revision,
                current: self.revision,
                current_value: self.values.get(&first_key).cloned(),
            });
        }
        for (key, value) in entries {
            self.values
                .insert(key.clone(), value.clone().unwrap_or(Json::Null));
        }
        self.revision += 1;
        Ok(self.revision)
    }
}

/// JSON-file store with revision checking and atomic replacement. The format
/// is `{version, revision, values}`; a write failure rolls back the in-memory
/// revision so no new value is published. Saves take an advisory file lock,
/// reload the current revision under that lock, and replace the file through a
/// unique temporary name so concurrent windows or processes cannot overwrite a
/// newer revision.
#[derive(Debug)]
pub struct FileStore {
    path: PathBuf,
    inner: MemoryStore,
}

impl FileStore {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let path = path.into();
        let inner = load_store(&path)?;
        Ok(Self { path, inner })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> Result<StoreLock, StoreError> {
        let parent = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|error| StoreError::Io(error.to_string()))?;
        let lock_path = lock_path(&self.path);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|error| StoreError::Io(error.to_string()))?;
        loop {
            let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if result == 0 {
                return Ok(StoreLock(file));
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(StoreError::Io(error.to_string()));
        }
    }
}

impl PreferenceStore for FileStore {
    fn revision(&self) -> u64 {
        self.inner.revision
    }

    fn get(&self, key: &str) -> Option<Json> {
        self.inner.get(key)
    }

    fn entries(&self) -> BTreeMap<String, Json> {
        self.inner.entries().clone()
    }

    fn set(
        &mut self,
        key: &str,
        value: Option<Json>,
        expected_revision: u64,
    ) -> Result<u64, StoreError> {
        self.set_many(&[(key.to_string(), value)], expected_revision)
    }

    fn set_many(
        &mut self,
        entries: &[(String, Option<Json>)],
        expected_revision: u64,
    ) -> Result<u64, StoreError> {
        let _lock = self.lock()?;
        let mut next = load_store(&self.path)?;
        let revision = next.set_many(entries, expected_revision)?;
        persist_store(&self.path, &next)?;
        self.inner = next;
        Ok(revision)
    }
}

struct StoreLock(File);

impl Drop for StoreLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn lock_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_else(|| "preferences".into());
    name.push(".lock");
    path.with_file_name(name)
}

fn load_store(path: &Path) -> Result<MemoryStore, StoreError> {
    match fs::read_to_string(path) {
        Ok(text) => parse_store(&text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(MemoryStore::new()),
        Err(error) => Err(StoreError::Io(error.to_string())),
    }
}

fn persist_store(path: &Path, store: &MemoryStore) -> Result<(), StoreError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|error| StoreError::Io(error.to_string()))?;
    }
    let document = json!({
        "version": 1,
        "revision": store.revision,
        "values": store.values,
    });
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "preferences.json".into());
    let temp = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT_TEMP_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(error) = fs::write(&temp, document.to_string()) {
        let _ = fs::remove_file(&temp);
        return Err(StoreError::Io(error.to_string()));
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(StoreError::Io(error.to_string()));
    }
    Ok(())
}

/// A store whose backing file could not be opened. Keeping it separate from
/// `MemoryStore` prevents a failed startup from pretending that a saved
/// default will reach later logins.
#[derive(Debug, Clone)]
pub struct UnavailableStore {
    reason: String,
}

impl UnavailableStore {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl PreferenceStore for UnavailableStore {
    fn revision(&self) -> u64 {
        0
    }

    fn get(&self, _key: &str) -> Option<Json> {
        None
    }

    fn entries(&self) -> BTreeMap<String, Json> {
        BTreeMap::new()
    }

    fn set(
        &mut self,
        _key: &str,
        _value: Option<Json>,
        _expected_revision: u64,
    ) -> Result<u64, StoreError> {
        Err(StoreError::Io(self.reason.clone()))
    }

    fn set_many(
        &mut self,
        _entries: &[(String, Option<Json>)],
        _expected_revision: u64,
    ) -> Result<u64, StoreError> {
        Err(StoreError::Io(self.reason.clone()))
    }
}

fn parse_store(text: &str) -> Result<MemoryStore, StoreError> {
    let document: Json =
        serde_json::from_str(text).map_err(|error| StoreError::Io(error.to_string()))?;
    if document.get("version").and_then(Json::as_u64) != Some(1) {
        return Err(StoreError::Io(
            "unsupported preference store version".into(),
        ));
    }
    let revision = document
        .get("revision")
        .and_then(Json::as_u64)
        .ok_or_else(|| StoreError::Io("preference store lacks revision".into()))?;
    let values = document
        .get("values")
        .and_then(Json::as_object)
        .ok_or_else(|| StoreError::Io("preference store lacks values".into()))?
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    Ok(MemoryStore { revision, values })
}

/// Structural validation of a preference value. Semantic validation that needs
/// the SDK locale data (for example an unknown timezone) happens in the
/// controller before the store is touched.
pub fn validate_preference(key: &str, value: Option<&Json>) -> Result<(), StoreError> {
    let Some(value) = value else {
        return Ok(());
    };
    if value.is_null() {
        return Ok(());
    }
    match key {
        keys::LANGUAGE
        | keys::REGION
        | keys::DISPLAY_TIME_ZONE
        | keys::DATE_FORMAT
        | keys::ACCENT_COLOR
        | keys::WALLPAPER
        | keys::NEXT_LOGIN_SEAT => match value.as_str() {
            Some(text) if !text.is_empty() => Ok(()),
            _ => Err(StoreError::Invalid(format!(
                "{key} must be a non-empty string"
            ))),
        },
        keys::THEME => match value.as_str() {
            Some("light") | Some("dark") => Ok(()),
            _ => Err(StoreError::Invalid("theme must be light or dark".into())),
        },
        keys::LARGE_TEXT
        | keys::HIGH_CONTRAST
        | keys::REDUCE_TRANSPARENCY
        | keys::REDUCE_MOTION => {
            if value.is_boolean() {
                Ok(())
            } else {
                Err(StoreError::Invalid(format!("{key} must be a boolean")))
            }
        }
        keys::DND_PLAN => DndPlan::from_json(value)
            .map(|_| ())
            .map_err(|error| StoreError::Invalid(format!("{key}: {error:?}"))),
        other if other.starts_with("app_banner:") => {
            if value.is_boolean() {
                Ok(())
            } else {
                Err(StoreError::Invalid(format!("{other} must be a boolean")))
            }
        }
        _ => Ok(()),
    }
}

/// Defaults plus the current login's effective values. The Session owns the
/// login-effective context: Settings only reads and writes the session store
/// another component seeded at login time. Saving a new default therefore
/// never rewrites an already-running login (C-7), and a key missing from the
/// session is treated as unknown rather than replaced by the current default.
///
/// When no formal Session client is wired in, the constructor records the
/// reason and every login-only read or write presents that scope as
/// unavailable.
pub struct SettingsPreferences {
    defaults: Box<dyn PreferenceStore>,
    session: Option<Box<dyn PreferenceStore>>,
    session_unavailable: Option<String>,
}

impl SettingsPreferences {
    pub fn new(defaults: Box<dyn PreferenceStore>, session: Box<dyn PreferenceStore>) -> Self {
        Self {
            defaults,
            session: Some(session),
            session_unavailable: None,
        }
    }

    /// Builds the boundary used when Settings has no formal Session client to
    /// read or publish the login-effective context.
    pub fn without_session(defaults: Box<dyn PreferenceStore>, reason: impl Into<String>) -> Self {
        Self {
            defaults,
            session: None,
            session_unavailable: Some(reason.into()),
        }
    }

    /// Reason why the login-effective scope cannot be read or published, if
    /// the deployment lacks a formal Session client.
    pub fn login_context_unavailable(&self) -> Option<&str> {
        self.session_unavailable.as_deref()
    }

    pub fn revision(&self, scope: SaveScope) -> u64 {
        match scope {
            SaveScope::LoginOnly => self
                .session
                .as_ref()
                .map(|session| session.revision())
                .unwrap_or(0),
            SaveScope::Default => self.defaults.revision(),
        }
    }

    pub fn get(&self, scope: SaveScope, key: &str) -> Option<Json> {
        match scope {
            SaveScope::LoginOnly => self.session.as_ref().and_then(|session| session.get(key)),
            SaveScope::Default => self.defaults.get(key),
        }
    }

    /// Current effective value for this login, read only from the Session-owned
    /// store: an explicit `null` clears the value, and a missing key stays
    /// unknown instead of falling back to a default saved after login.
    pub fn effective(&self, key: &str) -> Option<Json> {
        match self.session.as_ref()?.get(key) {
            Some(Json::Null) => None,
            Some(value) => Some(value),
            None => None,
        }
    }

    pub fn effective_dnd_plan(&self) -> Option<DndPlan> {
        self.effective(keys::DND_PLAN)
            .and_then(|value| DndPlan::from_json(&value).ok().flatten())
    }

    pub fn save(
        &mut self,
        scope: SaveScope,
        key: &str,
        value: Option<Json>,
        expected_revision: u64,
    ) -> Result<u64, StoreError> {
        validate_preference(key, value.as_ref())?;
        match scope {
            SaveScope::LoginOnly => match self.session.as_mut() {
                Some(session) => session.set(key, value, expected_revision),
                None => Err(self.session_error()),
            },
            SaveScope::Default => self.defaults.set(key, value, expected_revision),
        }
    }

    /// Publish several keys as one revision so a failed validation or write
    /// leaves the previous effective context intact (C-7).
    pub fn save_many(
        &mut self,
        scope: SaveScope,
        entries: &[(String, Option<Json>)],
        expected_revision: u64,
    ) -> Result<u64, StoreError> {
        for (key, value) in entries {
            validate_preference(key, value.as_ref())?;
        }
        match scope {
            SaveScope::LoginOnly => match self.session.as_mut() {
                Some(session) => session.set_many(entries, expected_revision),
                None => Err(self.session_error()),
            },
            SaveScope::Default => self.defaults.set_many(entries, expected_revision),
        }
    }

    fn session_error(&self) -> StoreError {
        StoreError::Unavailable(
            self.session_unavailable
                .clone()
                .unwrap_or_else(|| "缺少 Session 登录有效上下文".into()),
        )
    }
}
