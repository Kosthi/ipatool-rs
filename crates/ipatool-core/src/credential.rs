use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::IpaError;
use crate::fs_util::{data_dir, ensure_restricted_dir, unique_temp_path};
use crate::model::account::Account;

const SERVICE_NAME: &str = "ipatool-rs";
const ACCOUNT_KEY: &str = "account";
const CREDENTIALS_FILE_NAME: &str = "credentials.json";
const STORE_MODE_ENV: &str = "IPATOOL_CREDENTIAL_STORE";

/// Written next to the account fields in every record so `Auto` mode can tell
/// whether the native entry or `credentials.json` is newer. Older readers ignore
/// the unknown field.
const SAVED_AT_KEY: &str = "saved_at";
/// A `credentials.json` holding only this field records a revoke that could not
/// reach the native store: any native entry saved before it counts as revoked.
const REVOKED_AT_KEY: &str = "revoked_at";

/// `.partial` files younger than this may belong to a concurrent writer.
const STALE_PARTIAL_AGE: Duration = Duration::from_secs(10 * 60);

/// Describes where [`store_account`] persisted credentials so callers (CLI / TUI)
/// can notify the user whenever credentials had to be written to a plaintext file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreLocation {
    Native,
    File(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreMode {
    /// Prefer the platform native credential store; fall back to `credentials.json`
    /// only when no native credential store is available in the current environment.
    Auto,
    /// Always use `~/.ipatool/credentials.json`.
    File,
    /// Always use the platform native credential store and fail if unavailable.
    Keyring,
}

impl StoreMode {
    fn from_env() -> Result<Self, IpaError> {
        Self::parse_env_value(std::env::var_os(STORE_MODE_ENV))
    }

    fn parse_env_value(raw: Option<OsString>) -> Result<Self, IpaError> {
        let Some(raw) = raw else {
            return Ok(Self::Auto);
        };
        let value = raw.to_string_lossy();
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Self::Auto),
            "file" => Ok(Self::File),
            "keyring" | "native" => Ok(Self::Keyring),
            other => Err(IpaError::Credential(format!(
                "invalid {STORE_MODE_ENV} value '{other}' (expected 'auto', 'file', or 'keyring')"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // Platform backends construct only the variants applicable to that OS.
enum NativeError {
    /// No usable native credential store exists in this environment (e.g. headless
    /// Linux without D-Bus / Secret Service, Windows OpenSSH without an interactive
    /// logon session, or an unsupported OS).
    Unavailable(String),
    /// The native credential store exists, but the operation failed (e.g. Keychain
    /// or keyring locked, user denied or timed out on prompt, payload too large, or
    /// OS/D-Bus error). `Auto` mode never silently writes plaintext on `Failed`.
    Failed(String),
}

impl NativeError {
    fn into_message(self) -> String {
        match self {
            Self::Unavailable(msg) | Self::Failed(msg) => msg,
        }
    }
}

impl std::fmt::Display for NativeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(msg) | Self::Failed(msg) => f.write_str(msg),
        }
    }
}

trait NativeBackend {
    fn store(&self, service: &str, account: &str, secret: &str) -> Result<(), NativeError>;
    fn load(&self, service: &str, account: &str) -> Result<Option<String>, NativeError>;
    fn delete(&self, service: &str, account: &str) -> Result<(), NativeError>;

    /// Reads, without invalidating, a credential left by the v0.2.0 store backend
    /// (such as Linux kernel `keyutils`) if present.
    fn read_legacy(&self, _service: &str, _account: &str) -> Option<String> {
        None
    }

    /// Best-effort invalidation of any v0.2.0 store backend entry.
    fn clear_legacy(&self, _service: &str, _account: &str) {}
}

/// A decoded native entry or `credentials.json`.
enum Record {
    Account { account: Account, saved_at: u64 },
    Revoked { at: u64 },
}

impl Record {
    fn stamp(&self) -> u64 {
        match self {
            Self::Account { saved_at, .. } => *saved_at,
            Self::Revoked { at } => *at,
        }
    }

    fn into_account(self) -> Option<Account> {
        match self {
            Self::Account { account, .. } => Some(account),
            Self::Revoked { .. } => None,
        }
    }
}

fn decode_record(raw: &str) -> Result<Record, IpaError> {
    let value: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| IpaError::Other(format!("failed to parse stored account: {e}")))?;
    if let Some(at) = value
        .get(REVOKED_AT_KEY)
        .and_then(serde_json::Value::as_u64)
    {
        return Ok(Record::Revoked { at });
    }
    // Records written before timestamps existed count as the oldest possible.
    let saved_at = value
        .get(SAVED_AT_KEY)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let account = serde_json::from_value(value)
        .map_err(|e| IpaError::Other(format!("failed to parse stored account: {e}")))?;
    Ok(Record::Account { account, saved_at })
}

fn encode_account(account: &Account) -> Result<String, IpaError> {
    let mut value = serde_json::to_value(account)
        .map_err(|e| IpaError::Other(format!("failed to serialize account: {e}")))?;
    if let Some(fields) = value.as_object_mut() {
        fields.insert(SAVED_AT_KEY.to_string(), next_stamp().into());
    }
    Ok(value.to_string())
}

fn encode_tombstone() -> String {
    serde_json::json!({ REVOKED_AT_KEY: next_stamp() }).to_string()
}

/// Milliseconds since the Unix epoch, strictly increasing within this process so
/// two writes made in the same millisecond still order correctly.
fn next_stamp() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut prev = LAST.load(Ordering::Relaxed);
    loop {
        let next = now.max(prev + 1);
        match LAST.compare_exchange_weak(prev, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(actual) => prev = actual,
        }
    }
}

struct PlatformBackend;

impl NativeBackend for PlatformBackend {
    fn store(&self, service: &str, account: &str, secret: &str) -> Result<(), NativeError> {
        native::store(service, account, secret)
    }

    fn load(&self, service: &str, account: &str) -> Result<Option<String>, NativeError> {
        native::load(service, account)
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), NativeError> {
        native::delete(service, account)
    }

    fn read_legacy(&self, service: &str, account: &str) -> Option<String> {
        native::read_legacy(service, account)
    }

    fn clear_legacy(&self, service: &str, account: &str) {
        native::clear_legacy(service, account);
    }
}

/// Validates `IPATOOL_CREDENTIAL_STORE` (and home directory resolution when `file`
/// mode is explicitly selected) before running interactive flows like 2FA login.
pub fn validate_store_config() -> Result<(), IpaError> {
    let mode = StoreMode::from_env()?;
    if mode == StoreMode::File {
        default_credentials_file()?;
    }
    Ok(())
}

pub fn store_account(account: &Account) -> Result<StoreLocation, IpaError> {
    let mode = StoreMode::from_env()?;
    store_account_with(&PlatformBackend, mode, default_credentials_file(), account)
}

pub fn load_account() -> Result<Option<Account>, IpaError> {
    let mode = StoreMode::from_env()?;
    load_account_with(&PlatformBackend, mode, default_credentials_file())
}

pub fn delete_account() -> Result<(), IpaError> {
    let mode = StoreMode::from_env()?;
    delete_account_with(&PlatformBackend, mode, default_credentials_file())
}

fn store_account_with(
    backend: &dyn NativeBackend,
    mode: StoreMode,
    file_path: Result<PathBuf, IpaError>,
    account: &Account,
) -> Result<StoreLocation, IpaError> {
    let json = encode_account(account)?;

    match mode {
        StoreMode::File => {
            let path = file_path?;
            store_to_file(&path, &json)?;
            if let Err(err) = backend.delete(SERVICE_NAME, ACCOUNT_KEY) {
                tracing::debug!("unable to clear native credential after file-mode save: {err}");
            }
            backend.clear_legacy(SERVICE_NAME, ACCOUNT_KEY);
            Ok(StoreLocation::File(path))
        }
        StoreMode::Keyring => {
            backend
                .store(SERVICE_NAME, ACCOUNT_KEY, &json)
                .map_err(|e| IpaError::Credential(e.into_message()))?;
            backend.clear_legacy(SERVICE_NAME, ACCOUNT_KEY);
            cleanup_stale_file_best_effort(file_path.as_deref().ok());
            Ok(StoreLocation::Native)
        }
        StoreMode::Auto => match backend.store(SERVICE_NAME, ACCOUNT_KEY, &json) {
            Ok(()) => {
                backend.clear_legacy(SERVICE_NAME, ACCOUNT_KEY);
                cleanup_stale_file_best_effort(file_path.as_deref().ok());
                Ok(StoreLocation::Native)
            }
            Err(NativeError::Unavailable(native_err)) => {
                let path = file_path.map_err(|dir_err| {
                    IpaError::Credential(format!(
                        "native credential store unavailable ({native_err}), and file fallback is unavailable: {dir_err}"
                    ))
                })?;
                tracing::warn!(
                    "native credential store unavailable ({native_err}); falling back to {}",
                    path.display()
                );
                store_to_file(&path, &json).map_err(|file_err| {
                    IpaError::Credential(format!(
                        "native credential store unavailable ({native_err}), and fallback failed ({file_err})"
                    ))
                })?;
                // An older native entry that cannot be deleted now is still shadowed:
                // the fallback file carries a newer timestamp.
                if let Err(del_err) = backend.delete(SERVICE_NAME, ACCOUNT_KEY) {
                    tracing::debug!(
                        "unable to clear stale native credential after file fallback: {del_err}"
                    );
                }
                backend.clear_legacy(SERVICE_NAME, ACCOUNT_KEY);
                Ok(StoreLocation::File(path))
            }
            Err(NativeError::Failed(err)) => Err(IpaError::Credential(err)),
        },
    }
}

fn cleanup_stale_file_best_effort(file_path: Option<&Path>) {
    if let Some(path) = file_path
        && let Err(err) = delete_file(path)
    {
        tracing::warn!(
            "saved credentials to native store, but failed to remove stale fallback file {}: {err}",
            path.display()
        );
    }
}

fn load_account_with(
    backend: &dyn NativeBackend,
    mode: StoreMode,
    file_path: Result<PathBuf, IpaError>,
) -> Result<Option<Account>, IpaError> {
    match mode {
        StoreMode::File => {
            let path = file_path?;
            if let Some(raw) = load_from_file(&path)? {
                return Ok(decode_record(&raw)?.into_account());
            }
            Ok(migrate_legacy(backend, |json| store_to_file(&path, json)))
        }
        StoreMode::Keyring => {
            let native = backend
                .load(SERVICE_NAME, ACCOUNT_KEY)
                .map_err(|e| IpaError::Credential(e.into_message()))?;
            if let Some(raw) = native {
                return Ok(decode_record(&raw)?.into_account());
            }
            Ok(migrate_legacy(backend, |json| {
                store_natively(backend, json)
            }))
        }
        StoreMode::Auto => load_auto(backend, file_path),
    }
}

/// Loads from whichever of the native entry and `credentials.json` was written
/// last. Either one can be stale: a file the native write could not remove, or a
/// native entry a file fallback (or revoke) could not reach.
fn load_auto(
    backend: &dyn NativeBackend,
    file_path: Result<PathBuf, IpaError>,
) -> Result<Option<Account>, IpaError> {
    let native = match backend.load(SERVICE_NAME, ACCOUNT_KEY) {
        Ok(raw) => Some(raw.as_deref().map(decode_record).transpose()?),
        Err(NativeError::Unavailable(err)) => {
            tracing::debug!("native credential store unavailable ({err})");
            None
        }
        Err(NativeError::Failed(err)) => return Err(IpaError::Credential(err)),
    };
    let native_reachable = native.is_some();
    let native = native.flatten();

    let path = match file_path {
        Ok(path) => Some(path),
        Err(err) if !native_reachable => return Err(err),
        Err(_) => None,
    };
    let file = match &path {
        Some(path) => load_from_file(path)?
            .as_deref()
            .map(decode_record)
            .transpose()?,
        None => None,
    };

    match (native, file) {
        (None, None) if native_reachable => Ok(migrate_legacy(backend, |json| {
            store_natively(backend, json)
        })),
        // Without a native store, keep reading the legacy entry in place rather than
        // silently copying it into a plaintext file.
        (None, None) => Ok(backend
            .read_legacy(SERVICE_NAME, ACCOUNT_KEY)
            .and_then(|raw| decode_record(&raw).ok())
            .and_then(Record::into_account)),
        (Some(native), Some(file)) if file.stamp() > native.stamp() => {
            // The newer file supersedes the native entry; finish the job a fallback
            // save or revoke could not do at the time.
            if backend.delete(SERVICE_NAME, ACCOUNT_KEY).is_ok()
                && matches!(file, Record::Revoked { .. })
            {
                cleanup_stale_file_best_effort(path.as_deref());
            }
            Ok(file.into_account())
        }
        (Some(native), file) => {
            if file.is_some() {
                cleanup_stale_file_best_effort(path.as_deref());
            }
            Ok(native.into_account())
        }
        (None, Some(file)) => {
            if native_reachable && matches!(file, Record::Revoked { .. }) {
                // Nothing left for the tombstone to shadow.
                cleanup_stale_file_best_effort(path.as_deref());
            }
            Ok(file.into_account())
        }
    }
}

fn store_natively(backend: &dyn NativeBackend, json: &str) -> Result<(), IpaError> {
    backend
        .store(SERVICE_NAME, ACCOUNT_KEY, json)
        .map_err(|e| IpaError::Credential(e.into_message()))
}

/// Copies a v0.2.0 credential into the current store and invalidates the legacy
/// entry only once that copy is saved, so a failed write never loses it.
fn migrate_legacy(
    backend: &dyn NativeBackend,
    persist: impl FnOnce(&str) -> Result<(), IpaError>,
) -> Option<Account> {
    let raw = backend.read_legacy(SERVICE_NAME, ACCOUNT_KEY)?;
    let account = match decode_record(&raw) {
        Ok(record) => record.into_account()?,
        Err(err) => {
            tracing::debug!("ignoring unreadable legacy credential: {err}");
            return None;
        }
    };
    match encode_account(&account).and_then(|json| persist(&json)) {
        Ok(()) => backend.clear_legacy(SERVICE_NAME, ACCOUNT_KEY),
        Err(err) => tracing::debug!("keeping legacy credential; migration failed: {err}"),
    }
    Some(account)
}

fn delete_account_with(
    backend: &dyn NativeBackend,
    mode: StoreMode,
    file_path: Result<PathBuf, IpaError>,
) -> Result<(), IpaError> {
    backend.clear_legacy(SERVICE_NAME, ACCOUNT_KEY);

    match mode {
        StoreMode::File => {
            let path = file_path?;
            match backend.delete(SERVICE_NAME, ACCOUNT_KEY) {
                Ok(()) => delete_file(&path),
                Err(err) => {
                    tracing::debug!("unable to clear native store during file-mode revoke: {err}");
                    store_to_file(&path, &encode_tombstone())
                }
            }
        }
        StoreMode::Keyring => {
            backend
                .delete(SERVICE_NAME, ACCOUNT_KEY)
                .map_err(|e| IpaError::Credential(e.into_message()))?;
            cleanup_stale_file_best_effort(file_path.as_deref().ok());
            Ok(())
        }
        StoreMode::Auto => match backend.delete(SERVICE_NAME, ACCOUNT_KEY) {
            Ok(()) => match file_path {
                Ok(path) => delete_file(&path),
                Err(_) => Ok(()),
            },
            Err(native_err) => {
                // Leave a tombstone so a native entry this run cannot reach is treated
                // as revoked, and deleted, once the native store is reachable again.
                let path = file_path.map_err(|dir_err| {
                    IpaError::Credential(format!(
                        "failed to revoke native credential ({native_err}), and file fallback is unavailable: {dir_err}"
                    ))
                })?;
                store_to_file(&path, &encode_tombstone())?;
                match native_err {
                    NativeError::Unavailable(err) => {
                        tracing::debug!(
                            "native credential delete deferred (store unavailable): {err}"
                        );
                        Ok(())
                    }
                    NativeError::Failed(err) => Err(IpaError::Credential(format!(
                        "ipatool will no longer use the saved credentials, but the native credential store entry could not be deleted: {err}"
                    ))),
                }
            }
        },
    }
}

fn default_credentials_file() -> Result<PathBuf, IpaError> {
    Ok(data_dir()?.join(CREDENTIALS_FILE_NAME))
}

fn store_to_file(path: &Path, json: &str) -> Result<(), IpaError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        ensure_restricted_dir(parent).map_err(|e| {
            IpaError::Credential(format!(
                "failed to prepare credentials directory {}: {e}",
                parent.display()
            ))
        })?;
        sweep_stale_partials(parent, path);
    }

    let temp = unique_temp_path(path);
    let write_result = (|| -> Result<(), std::io::Error> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }

        let mut file = options.open(&temp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }

        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        drop(file);

        std::fs::rename(&temp, path)?;
        Ok(())
    })();

    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&temp);
        return Err(IpaError::Credential(format!(
            "failed to write credentials file {}: {e}",
            path.display()
        )));
    }

    Ok(())
}

fn load_from_file(path: &Path) -> Result<Option<String>, IpaError> {
    match std::fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(IpaError::Credential(format!(
            "failed to read credentials file {}: {e}",
            path.display()
        ))),
    }
}

fn delete_file(path: &Path) -> Result<(), IpaError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        sweep_stale_partials(parent, path);
    }
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(IpaError::Credential(format!(
            "failed to remove credentials file {}: {e}",
            path.display()
        ))),
    }
}

/// Removes orphaned `<filename>.*.partial` files left behind by an earlier killed
/// process (e.g. `SIGKILL` in a container) so plaintext partial files never linger.
/// Recent ones are left alone: they may belong to another process mid-write.
fn sweep_stale_partials(parent: &Path, target: &Path) {
    let Some(base_name) = target.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let prefix = format!("{base_name}.");
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let is_partial = file_name
            .to_str()
            .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".partial"));
        let is_stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age >= STALE_PARTIAL_AGE);
        if is_partial && is_stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(any(target_os = "linux", test))]
const LINUX_HEADLESS_TIMEOUT: Duration = Duration::from_secs(2);
/// Long enough for a person at the desktop to type the keyring unlock password.
#[cfg(any(target_os = "linux", test))]
const LINUX_GUI_TIMEOUT: Duration = Duration::from_secs(60);

#[cfg(any(target_os = "linux", test))]
fn linux_timeout_for_session(
    ssh_connection: Option<OsString>,
    ssh_tty: Option<OsString>,
    display: Option<OsString>,
    wayland_display: Option<OsString>,
) -> Duration {
    let has_non_empty = |val: Option<OsString>| val.is_some_and(|s| !s.is_empty());
    let has_local_gui = !has_non_empty(ssh_connection)
        && !has_non_empty(ssh_tty)
        && (has_non_empty(display) || has_non_empty(wayland_display));
    if has_local_gui {
        LINUX_GUI_TIMEOUT
    } else {
        LINUX_HEADLESS_TIMEOUT
    }
}

/// Runs `f` on a worker thread and stops waiting after `timeout`.
///
/// A worker that times out keeps running, so workers run one at a time: a later
/// operation (such as the delete of a logout) waits until an abandoned earlier one
/// (such as a store blocked on an unlock prompt) has finished and cannot land
/// after it.
#[cfg(any(target_os = "linux", test))]
fn run_with_timeout<T, F>(timeout: Duration, f: F) -> Result<T, NativeError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, NativeError> + Send + 'static,
{
    static WORKER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _serial = WORKER_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = tx.send(f());
    });
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(NativeError::Failed(format!(
            "secret service did not respond within {}s (the keyring may be locked or waiting \
             for an unlock prompt); the request may still complete later",
            timeout.as_secs()
        ))),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(NativeError::Failed(
            "keyring worker thread panicked".to_string(),
        )),
    }
}

#[cfg(any(target_os = "linux", test))]
fn classify_linux_secret_service_error(msg: String) -> NativeError {
    const UNAVAILABLE_PATTERNS: &[&str] = &[
        "no secret service provider or dbus session found",
        "ServiceUnknown",
        "NameHasNoOwner",
        "org.freedesktop.DBus.Error.Spawn",
        "DBUS_SESSION_BUS_ADDRESS",
        "Using X11 for dbus-daemon autolaunch was disabled",
        "Unable to autolaunch a dbus-daemon",
        "result not returned from SS API",
        "Connection refused",
        "No such file or directory",
    ];

    if UNAVAILABLE_PATTERNS.iter().any(|pat| msg.contains(pat)) {
        NativeError::Unavailable(msg)
    } else {
        NativeError::Failed(msg)
    }
}

#[cfg(any(windows, test))]
fn classify_windows_error_message(is_no_storage_access: bool, msg: String) -> NativeError {
    const ERROR_NOT_SUPPORTED: u32 = 50;
    const ERROR_NO_SUCH_LOGON_SESSION: u32 = 1312;

    // `keyring` on Windows maps `ERROR_NO_SUCH_LOGON_SESSION` (1312) — typical in
    // OpenSSH sessions, scheduled batch tasks, and Windows Server Core containers —
    // to `keyring::Error::NoStorageAccess("Windows ERROR_NO_SUCH_LOGON_SESSION")`,
    // and formats other codes as `Windows error code <n>`.
    if is_no_storage_access
        || msg.contains("ERROR_NO_SUCH_LOGON_SESSION")
        || matches!(
            windows_error_code(&msg),
            Some(ERROR_NOT_SUPPORTED | ERROR_NO_SUCH_LOGON_SESSION)
        )
    {
        NativeError::Unavailable(msg)
    } else {
        NativeError::Failed(msg)
    }
}

/// Parses the whole number after `error code ` in a `keyring` Windows error message.
#[cfg(any(windows, test))]
fn windows_error_code(msg: &str) -> Option<u32> {
    const MARKER: &str = "error code ";
    let rest = &msg[msg.rfind(MARKER)? + MARKER.len()..];
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

#[cfg(any(target_os = "macos", test))]
const BINARY_TAG_PREFIX: &str = "ipatool-bin:";

/// Splits a keychain binary tag (`ipatool-bin:<fingerprint>[:<path>]`) into its
/// fingerprint and executable path.
#[cfg(any(target_os = "macos", test))]
fn parse_binary_tag(tag: &str) -> Option<(&str, Option<&str>)> {
    let rest = tag.strip_prefix(BINARY_TAG_PREFIX)?;
    Some(match rest.split_once(':') {
        Some((fingerprint, path)) if !path.is_empty() => (fingerprint, Some(path)),
        Some((fingerprint, _)) => (fingerprint, None),
        None => (rest, None),
    })
}

/// Whether a keychain entry bound to another `ipatool` build should be re-bound to
/// the current one after it has been read.
///
/// Re-binding takes access away from the other build, so it only happens when
/// that build is gone (replaced by an upgrade or removed) or unknown. A build
/// still installed elsewhere keeps its access; otherwise two installed builds
/// would take the entry from each other and prompt on every switch.
#[cfg(any(target_os = "macos", test))]
fn should_rebind_keychain_entry(owner_tag: Option<&str>, current_tag: &str) -> bool {
    let Some((_, Some(owner_path))) = owner_tag.and_then(parse_binary_tag) else {
        return true;
    };
    let current_path = parse_binary_tag(current_tag).and_then(|(_, path)| path);
    current_path == Some(owner_path) || !Path::new(owner_path).exists()
}

#[cfg(target_os = "macos")]
mod native {
    use std::sync::OnceLock;

    use security_framework::base::Error as SecError;
    use security_framework::item::{
        ItemClass, ItemSearchOptions, ItemUpdateOptions, Location, update_item,
    };
    use security_framework::os::macos::keychain::{SecKeychain, SecPreferencesDomain};
    use security_framework::os::macos::passwords::find_generic_password;
    use sha2::{Digest, Sha256};

    use super::{BINARY_TAG_PREFIX, NativeError, parse_binary_tag, should_rebind_keychain_entry};

    const ERR_SEC_NOT_AVAILABLE: i32 = -25291;
    const ERR_SEC_NO_SUCH_KEYCHAIN: i32 = -25294;
    const ERR_SEC_INVALID_KEYCHAIN: i32 = -25295;
    const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;
    /// No default keychain, e.g. under `sudo`, launchd daemons or a fresh CI user.
    const ERR_SEC_NO_DEFAULT_KEYCHAIN: i32 = -25307;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum EntryState {
        Missing,
        CurrentBinary,
        OtherBinary { owner_tag: Option<String> },
    }

    pub fn store(service: &str, account: &str, secret: &str) -> Result<(), NativeError> {
        let keychain = user_keychain()?;
        store_in_keychain(&keychain, service, account, secret, current_binary_tag())
    }

    pub fn load(service: &str, account: &str) -> Result<Option<String>, NativeError> {
        let keychain = user_keychain()?;
        load_from_keychain(&keychain, service, account, current_binary_tag())
    }

    pub fn delete(service: &str, account: &str) -> Result<(), NativeError> {
        let keychain = user_keychain()?;
        delete_from_keychain(&keychain, service, account)
    }

    pub fn read_legacy(_service: &str, _account: &str) -> Option<String> {
        None
    }

    pub fn clear_legacy(_service: &str, _account: &str) {}

    fn user_keychain() -> Result<SecKeychain, NativeError> {
        SecKeychain::default_for_domain(SecPreferencesDomain::User)
            .map_err(|e| decode_macos_error("open user keychain", e))
    }

    /// Fingerprint and path of the running `ipatool` executable, stored in
    /// `kSecAttrComment` as `ipatool-bin:<fingerprint>:<path>`.
    ///
    /// Entries created via `SecKeychainAddGenericPassword` trust only the creating
    /// binary's code-signature (`cdhash`), preventing other user processes or
    /// `/usr/bin/security` from silently reading the password. Recording the binary
    /// in `icmt` lets `load_from_keychain` detect entries created by another build
    /// and, when that build has been replaced, re-bind their ACL after a one-time
    /// read approval so upgrades never loop-prompt.
    pub(super) fn current_binary_tag() -> &'static str {
        static TAG: OnceLock<String> = OnceLock::new();
        TAG.get_or_init(|| {
            let exe = std::env::current_exe().ok();
            let bytes = exe
                .as_ref()
                .and_then(|p| std::fs::read(p).ok())
                .unwrap_or_default();
            let digest = Sha256::digest(&bytes);
            let mut hex = String::with_capacity(16);
            for &b in &digest[..8] {
                use std::fmt::Write;
                let _ = write!(&mut hex, "{b:02x}");
            }
            let path = exe
                .and_then(|p| p.canonicalize().ok())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            format!("{BINARY_TAG_PREFIX}{hex}:{path}")
        })
    }

    pub(super) fn store_in_keychain(
        keychain: &SecKeychain,
        service: &str,
        account: &str,
        secret: &str,
        binary_tag: &str,
    ) -> Result<(), NativeError> {
        match find_entry_state(keychain, service, account, binary_tag)? {
            EntryState::Missing => {
                add_tagged_entry(keychain, service, account, secret, binary_tag)?;
                let _ = delete_raw(keychain, service, &staging_account(account));
                Ok(())
            }
            EntryState::CurrentBinary => {
                // Same binary already owns the ACL: update secret in place without
                // pre-deleting or prompting.
                let (_, mut item) =
                    find_generic_password(Some(std::slice::from_ref(keychain)), service, account)
                        .map_err(|e| decode_macos_error("find keychain entry", e))?;
                item.set_password(secret.as_bytes())
                    .map_err(|e| decode_macos_error("update keychain entry", e))?;
                let _ = delete_raw(keychain, service, &staging_account(account));
                Ok(())
            }
            EntryState::OtherBinary { .. } => {
                replace_other_binary_entry(keychain, service, account, secret, binary_tag)
            }
        }
    }

    pub(super) fn load_from_keychain(
        keychain: &SecKeychain,
        service: &str,
        account: &str,
        binary_tag: &str,
    ) -> Result<Option<String>, NativeError> {
        match find_entry_state(keychain, service, account, binary_tag)? {
            EntryState::Missing => {
                let staging = staging_account(account);
                if find_entry_state(keychain, service, &staging, binary_tag)? == EntryState::Missing
                {
                    return Ok(None);
                }
                let Some(secret) = read_entry_secret(keychain, service, &staging)? else {
                    return Ok(None);
                };
                if store_in_keychain(keychain, service, account, &secret, binary_tag).is_ok() {
                    let _ = delete_raw(keychain, service, &staging);
                }
                Ok(Some(secret))
            }
            state => {
                let Some(secret) = read_entry_secret(keychain, service, account)? else {
                    return Ok(None);
                };
                if let EntryState::OtherBinary { owner_tag } = state
                    && should_rebind_keychain_entry(owner_tag.as_deref(), binary_tag)
                    && let Err(err) =
                        replace_other_binary_entry(keychain, service, account, &secret, binary_tag)
                {
                    tracing::debug!("skipping keychain entry ACL migration: {err}");
                }
                Ok(Some(secret))
            }
        }
    }

    pub(super) fn delete_from_keychain(
        keychain: &SecKeychain,
        service: &str,
        account: &str,
    ) -> Result<(), NativeError> {
        let primary_res = delete_raw(keychain, service, account);
        let staging_res = delete_raw(keychain, service, &staging_account(account));
        primary_res?;
        staging_res?;
        Ok(())
    }

    fn staging_account(account: &str) -> String {
        format!("{account}.staging")
    }

    /// Replaces an entry created by an older binary (or `/usr/bin/security`) without
    /// ever reading the old secret (so `auth login` never triggers a prompt) and
    /// without ever leaving zero persisted copies in Keychain:
    /// 1. Write the new secret to `<account>.staging` first.
    /// 2. Delete `<account>` via `SecItemDelete` (does not read secret data).
    /// 3. Create `<account>` bound to the current binary's `SecAccess` ACL, then
    ///    remove `<account>.staging`.
    fn replace_other_binary_entry(
        keychain: &SecKeychain,
        service: &str,
        account: &str,
        secret: &str,
        binary_tag: &str,
    ) -> Result<(), NativeError> {
        let staging = staging_account(account);
        delete_raw(keychain, service, &staging)?;
        add_tagged_entry(keychain, service, &staging, secret, binary_tag)?;

        if let Err(err) = delete_raw(keychain, service, account) {
            let _ = delete_raw(keychain, service, &staging);
            return Err(err);
        }

        add_tagged_entry(keychain, service, account, secret, binary_tag)?;
        let _ = delete_raw(keychain, service, &staging);
        Ok(())
    }

    fn add_tagged_entry(
        keychain: &SecKeychain,
        service: &str,
        account: &str,
        secret: &str,
        binary_tag: &str,
    ) -> Result<(), NativeError> {
        keychain
            .add_generic_password(service, account, secret.as_bytes())
            .map_err(|e| decode_macos_error("add keychain entry", e))?;

        let mut search = ItemSearchOptions::new();
        search
            .keychains(std::slice::from_ref(keychain))
            .class(ItemClass::generic_password())
            .service(service)
            .account(account);

        let mut update = ItemUpdateOptions::new();
        update
            .set_location(Location::FileKeychain(keychain.clone()))
            .set_comment(binary_tag);

        if let Err(err) = update_item(&search, &update) {
            tracing::debug!("unable to tag keychain entry comment: {err}");
        }
        Ok(())
    }

    pub(super) fn find_entry_comment(
        keychain: &SecKeychain,
        service: &str,
        account: &str,
    ) -> Result<Option<Option<String>>, NativeError> {
        let results = ItemSearchOptions::new()
            .keychains(std::slice::from_ref(keychain))
            .class(ItemClass::generic_password())
            .service(service)
            .account(account)
            .load_attributes(true)
            .search();

        match results {
            Ok(items) => {
                let Some(first) = items.first() else {
                    return Ok(None);
                };
                let comment = first
                    .simplify_dict()
                    .and_then(|mut dict| dict.remove("icmt"))
                    .filter(|s| !s.is_empty());
                Ok(Some(comment))
            }
            Err(err) if err.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(err) => Err(decode_macos_error("query keychain attributes", err)),
        }
    }

    fn find_entry_state(
        keychain: &SecKeychain,
        service: &str,
        account: &str,
        binary_tag: &str,
    ) -> Result<EntryState, NativeError> {
        let current = parse_binary_tag(binary_tag).map(|(fingerprint, _)| fingerprint);
        match find_entry_comment(keychain, service, account)? {
            None => Ok(EntryState::Missing),
            Some(comment)
                if current.is_some()
                    && comment
                        .as_deref()
                        .and_then(parse_binary_tag)
                        .map(|(fingerprint, _)| fingerprint)
                        == current =>
            {
                Ok(EntryState::CurrentBinary)
            }
            Some(owner_tag) => Ok(EntryState::OtherBinary { owner_tag }),
        }
    }

    fn read_entry_secret(
        keychain: &SecKeychain,
        service: &str,
        account: &str,
    ) -> Result<Option<String>, NativeError> {
        match find_generic_password(Some(std::slice::from_ref(keychain)), service, account) {
            Ok((bytes, _)) => String::from_utf8(bytes.to_owned())
                .map(Some)
                .map_err(|e| NativeError::Failed(format!("keychain secret is not UTF-8: {e}"))),
            Err(err) if err.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(err) => Err(decode_macos_error("read keychain entry", err)),
        }
    }

    fn delete_raw(keychain: &SecKeychain, service: &str, account: &str) -> Result<(), NativeError> {
        let res = ItemSearchOptions::new()
            .keychains(std::slice::from_ref(keychain))
            .class(ItemClass::generic_password())
            .service(service)
            .account(account)
            .delete();

        match res {
            Ok(()) => Ok(()),
            Err(err) if err.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            Err(err) => Err(decode_macos_error("delete keychain entry", err)),
        }
    }

    fn decode_macos_error(op: &str, err: SecError) -> NativeError {
        let msg = format!("{op}: {err} (OSStatus {})", err.code());
        match err.code() {
            ERR_SEC_NOT_AVAILABLE
            | ERR_SEC_NO_SUCH_KEYCHAIN
            | ERR_SEC_INVALID_KEYCHAIN
            | ERR_SEC_NO_DEFAULT_KEYCHAIN => NativeError::Unavailable(msg),
            _ => NativeError::Failed(msg),
        }
    }
}

#[cfg(target_os = "linux")]
mod native {
    use std::time::Duration;

    use linux_keyutils::{KeyRing, KeyRingIdentifier};

    use super::{
        NativeError, classify_linux_secret_service_error, linux_timeout_for_session,
        run_with_timeout,
    };

    fn operation_timeout() -> Duration {
        linux_timeout_for_session(
            std::env::var_os("SSH_CONNECTION"),
            std::env::var_os("SSH_TTY"),
            std::env::var_os("DISPLAY"),
            std::env::var_os("WAYLAND_DISPLAY"),
        )
    }

    /// Runs `keyring` calls on a dedicated OS thread with a bounded timeout so
    /// `secret-service` / `zbus` blocking helpers never conflict with an active
    /// Tokio runtime and never hang indefinitely waiting on an unanswered unlock
    /// prompt (e.g. over SSH to a locked desktop).
    fn on_thread<T, F>(f: F) -> Result<T, NativeError>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, NativeError> + Send + 'static,
    {
        run_with_timeout(operation_timeout(), f)
    }

    pub fn store(service: &str, account: &str, secret: &str) -> Result<(), NativeError> {
        let service = service.to_owned();
        let account = account.to_owned();
        let secret = secret.to_owned();
        on_thread(move || {
            let entry = keyring::Entry::new(&service, &account)
                .map_err(|e| classify_linux_secret_service_error(e.to_string()))?;
            entry
                .set_password(&secret)
                .map_err(|e| classify_linux_secret_service_error(e.to_string()))
        })
    }

    pub fn load(service: &str, account: &str) -> Result<Option<String>, NativeError> {
        let service = service.to_owned();
        let account = account.to_owned();
        on_thread(move || {
            let entry = keyring::Entry::new(&service, &account)
                .map_err(|e| classify_linux_secret_service_error(e.to_string()))?;
            match entry.get_password() {
                Ok(secret) => Ok(Some(secret)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(classify_linux_secret_service_error(e.to_string())),
            }
        })
    }

    pub fn delete(service: &str, account: &str) -> Result<(), NativeError> {
        let service = service.to_owned();
        let account = account.to_owned();
        on_thread(move || {
            let entry = keyring::Entry::new(&service, &account)
                .map_err(|e| classify_linux_secret_service_error(e.to_string()))?;
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(classify_linux_secret_service_error(e.to_string())),
            }
        })
    }

    fn legacy_keyutils_description(service: &str, account: &str) -> String {
        // Matches `keyring` v3 `linux-native` (`KeyutilsCredential`) default format.
        format!("keyring-rs:{account}@{service}")
    }

    /// Reads a `v0.2.0` kernel `keyutils` entry if one is still present in the
    /// session or persistent keyring. The entry stays valid until
    /// [`clear_legacy`] runs after its migration has been saved.
    pub fn read_legacy(service: &str, account: &str) -> Option<String> {
        let session = KeyRing::from_special_id(KeyRingIdentifier::Session, false).ok()?;
        let _ = KeyRing::get_persistent(KeyRingIdentifier::Session);
        let key = session
            .search(&legacy_keyutils_description(service, account))
            .ok()?;
        let bytes = key.read_to_vec().ok()?;
        String::from_utf8(bytes).ok()
    }

    /// Best-effort invalidation of any `v0.2.0` kernel `keyutils` entry so revoked
    /// or replaced credentials never linger in kernel memory.
    pub fn clear_legacy(service: &str, account: &str) {
        let Ok(session) = KeyRing::from_special_id(KeyRingIdentifier::Session, false) else {
            return;
        };
        let _ = KeyRing::get_persistent(KeyRingIdentifier::Session);
        if let Ok(key) = session.search(&legacy_keyutils_description(service, account)) {
            let _ = key.invalidate();
        }
    }
}

#[cfg(windows)]
mod native {
    use super::{NativeError, classify_windows_error_message};

    fn classify(err: keyring::Error) -> NativeError {
        let is_no_storage_access = matches!(err, keyring::Error::NoStorageAccess(_));
        classify_windows_error_message(is_no_storage_access, err.to_string())
    }

    pub fn store(service: &str, account: &str, secret: &str) -> Result<(), NativeError> {
        let entry = keyring::Entry::new(service, account).map_err(classify)?;
        entry.set_password(secret).map_err(classify)
    }

    pub fn load(service: &str, account: &str) -> Result<Option<String>, NativeError> {
        let entry = keyring::Entry::new(service, account).map_err(classify)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(classify(e)),
        }
    }

    pub fn delete(service: &str, account: &str) -> Result<(), NativeError> {
        let entry = keyring::Entry::new(service, account).map_err(classify)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(classify(e)),
        }
    }

    pub fn read_legacy(_service: &str, _account: &str) -> Option<String> {
        None
    }

    pub fn clear_legacy(_service: &str, _account: &str) {}
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod native {
    use super::NativeError;

    pub fn store(_service: &str, _account: &str, _secret: &str) -> Result<(), NativeError> {
        Err(NativeError::Unavailable(
            "no native credential store on this platform".to_string(),
        ))
    }

    pub fn load(_service: &str, _account: &str) -> Result<Option<String>, NativeError> {
        Err(NativeError::Unavailable(
            "no native credential store on this platform".to_string(),
        ))
    }

    pub fn delete(_service: &str, _account: &str) -> Result<(), NativeError> {
        Err(NativeError::Unavailable(
            "no native credential store on this platform".to_string(),
        ))
    }

    pub fn read_legacy(_service: &str, _account: &str) -> Option<String> {
        None
    }

    pub fn clear_legacy(_service: &str, _account: &str) {}
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn sample_account(name: &str) -> Account {
        Account {
            email: "user@example.com".to_string(),
            password_token: "token-123".to_string(),
            directory_services_id: "123456789".to_string(),
            name: name.to_string(),
            store_front: "143441".to_string(),
            pod: Some("42".to_string()),
            password: Some("s3cr3t!".to_string()),
        }
    }

    struct TempTestDir(PathBuf);

    impl TempTestDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "ipatool-rs-cred-test-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }

        fn cred_file(&self) -> PathBuf {
            self.0.join(".ipatool").join(CREDENTIALS_FILE_NAME)
        }
    }

    impl Drop for TempTestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Default)]
    struct MockNative {
        value: Mutex<Option<String>>,
        legacy_value: Mutex<Option<String>>,
        store_error: Mutex<Option<NativeError>>,
        load_error: Mutex<Option<NativeError>>,
        delete_error: Mutex<Option<NativeError>>,
    }

    impl MockNative {
        fn unavailable(msg: &str) -> Self {
            let err = NativeError::Unavailable(msg.to_string());
            Self {
                value: Mutex::new(None),
                legacy_value: Mutex::new(None),
                store_error: Mutex::new(Some(err.clone())),
                load_error: Mutex::new(Some(err.clone())),
                delete_error: Mutex::new(Some(err)),
            }
        }

        fn failing(msg: &str) -> Self {
            let err = NativeError::Failed(msg.to_string());
            Self {
                value: Mutex::new(None),
                legacy_value: Mutex::new(None),
                store_error: Mutex::new(Some(err.clone())),
                load_error: Mutex::new(Some(err.clone())),
                delete_error: Mutex::new(Some(err)),
            }
        }

        fn set_locked(&self, err: Option<NativeError>) {
            *self.store_error.lock().unwrap() = err.clone();
            *self.load_error.lock().unwrap() = err.clone();
            *self.delete_error.lock().unwrap() = err;
        }
    }

    impl NativeBackend for MockNative {
        fn store(&self, _service: &str, _account: &str, secret: &str) -> Result<(), NativeError> {
            if let Some(err) = self.store_error.lock().unwrap().clone() {
                return Err(err);
            }
            *self.value.lock().unwrap() = Some(secret.to_string());
            Ok(())
        }

        fn load(&self, _service: &str, _account: &str) -> Result<Option<String>, NativeError> {
            if let Some(err) = self.load_error.lock().unwrap().clone() {
                return Err(err);
            }
            Ok(self.value.lock().unwrap().clone())
        }

        fn delete(&self, _service: &str, _account: &str) -> Result<(), NativeError> {
            if let Some(err) = self.delete_error.lock().unwrap().clone() {
                return Err(err);
            }
            *self.value.lock().unwrap() = None;
            Ok(())
        }

        fn read_legacy(&self, _service: &str, _account: &str) -> Option<String> {
            self.legacy_value.lock().unwrap().clone()
        }

        fn clear_legacy(&self, _service: &str, _account: &str) {
            *self.legacy_value.lock().unwrap() = None;
        }
    }

    #[test]
    fn store_mode_rejects_typos_and_accepts_known_modes() {
        assert_eq!(StoreMode::parse_env_value(None).unwrap(), StoreMode::Auto);
        assert_eq!(
            StoreMode::parse_env_value(Some(OsString::from("  AUTO "))).unwrap(),
            StoreMode::Auto
        );
        assert_eq!(
            StoreMode::parse_env_value(Some(OsString::from("file"))).unwrap(),
            StoreMode::File
        );
        assert_eq!(
            StoreMode::parse_env_value(Some(OsString::from("keyring"))).unwrap(),
            StoreMode::Keyring
        );
        let err = StoreMode::parse_env_value(Some(OsString::from("keychain"))).unwrap_err();
        assert!(err.to_string().contains("invalid IPATOOL_CREDENTIAL_STORE"));
    }

    #[test]
    fn auto_falls_back_to_restricted_file_only_when_native_is_unavailable() {
        let tmp = TempTestDir::new("fallback");
        let file_path = tmp.cred_file();
        let backend = MockNative::unavailable("no secret service provider or dbus session found");
        let account = sample_account("Gentoo User");

        assert!(
            load_account_with(&backend, StoreMode::Auto, Ok(file_path.clone()))
                .expect("initial load")
                .is_none()
        );

        let loc = store_account_with(&backend, StoreMode::Auto, Ok(file_path.clone()), &account)
            .expect("store");
        assert_eq!(loc, StoreLocation::File(file_path.clone()));
        assert!(file_path.exists(), "fallback file must be created");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = std::fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
            let dir_mode = std::fs::metadata(file_path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
        }

        let loaded = load_account_with(&backend, StoreMode::Auto, Ok(file_path.clone()))
            .expect("load")
            .expect("account present");
        assert_eq!(loaded.email, account.email);
        assert_eq!(loaded.name, account.name);
        assert_eq!(loaded.password, account.password);

        delete_account_with(&backend, StoreMode::Auto, Ok(file_path.clone())).expect("delete");
        let leftover = std::fs::read_to_string(&file_path).expect("revoke tombstone");
        assert!(leftover.contains(REVOKED_AT_KEY));
        assert!(
            !leftover.contains("s3cr3t!"),
            "tombstone must not keep secrets"
        );
        assert!(
            load_account_with(&backend, StoreMode::Auto, Ok(file_path))
                .expect("load after delete")
                .is_none()
        );
    }

    #[test]
    fn auto_load_prefers_whichever_store_was_written_last() {
        let tmp = TempTestDir::new("newest-wins");
        let file_path = tmp.cred_file();
        let backend = MockNative::default();

        store_account_with(
            &backend,
            StoreMode::Auto,
            Ok(file_path.clone()),
            &sample_account("Native A"),
        )
        .unwrap();

        // Native store unreachable (e.g. SSH without D-Bus): B goes to the file and
        // the stale native A cannot be deleted.
        backend.set_locked(Some(NativeError::Unavailable("no dbus".to_string())));
        let loc = store_account_with(
            &backend,
            StoreMode::Auto,
            Ok(file_path.clone()),
            &sample_account("File B"),
        )
        .unwrap();
        assert_eq!(loc, StoreLocation::File(file_path.clone()));
        assert!(backend.value.lock().unwrap().is_some());

        // Back on the desktop, the newer file wins and the stale entry is removed.
        backend.set_locked(None);
        let loaded = load_account_with(&backend, StoreMode::Auto, Ok(file_path.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(loaded.name, "File B");
        assert!(backend.value.lock().unwrap().is_none());
    }

    #[test]
    fn auto_revoke_without_native_store_is_not_undone_when_it_returns() {
        let tmp = TempTestDir::new("deferred-revoke");
        let file_path = tmp.cred_file();
        let backend = MockNative::default();

        store_account_with(
            &backend,
            StoreMode::Auto,
            Ok(file_path.clone()),
            &sample_account("Desktop A"),
        )
        .unwrap();

        backend.set_locked(Some(NativeError::Unavailable("no dbus".to_string())));
        delete_account_with(&backend, StoreMode::Auto, Ok(file_path.clone()))
            .expect("revoke while native store is unreachable");
        assert!(
            load_account_with(&backend, StoreMode::Auto, Ok(file_path.clone()))
                .unwrap()
                .is_none()
        );

        backend.set_locked(None);
        assert!(
            load_account_with(&backend, StoreMode::Auto, Ok(file_path.clone()))
                .unwrap()
                .is_none(),
            "stale native entry must stay revoked"
        );
        assert!(backend.value.lock().unwrap().is_none());
        assert!(!file_path.exists(), "tombstone is removed once applied");

        // A later login wins over an older tombstone.
        store_account_with(
            &backend,
            StoreMode::Auto,
            Ok(file_path.clone()),
            &sample_account("Desktop B"),
        )
        .unwrap();
        assert_eq!(
            load_account_with(&backend, StoreMode::Auto, Ok(file_path))
                .unwrap()
                .unwrap()
                .name,
            "Desktop B"
        );
    }

    #[test]
    fn auto_never_silently_writes_plaintext_when_prompt_denied_or_timed_out() {
        let tmp = TempTestDir::new("no-silent-plaintext-on-deny");
        let file_path = tmp.cred_file();
        let backend = MockNative::failing("User canceled the operation");

        let err = store_account_with(
            &backend,
            StoreMode::Auto,
            Ok(file_path.clone()),
            &sample_account("Desktop User"),
        )
        .expect_err("denied prompt must not fall back to plaintext file");

        assert!(err.to_string().contains("User canceled"));
        assert!(!file_path.exists());
    }

    #[test]
    fn fallback_failure_preserves_both_native_error_and_file_path() {
        let backend = MockNative::unavailable("DBUS_SESSION_BUS_ADDRESS unset");
        // Attempt to write where parent cannot be created (path under an existing regular file).
        let tmp = TempTestDir::new("fallback-err-context");
        std::fs::create_dir_all(&tmp.0).unwrap();
        let blocker = tmp.0.join("not-a-dir");
        std::fs::write(&blocker, b"file").unwrap();
        let impossible_path = blocker.join("credentials.json");

        let err = store_account_with(
            &backend,
            StoreMode::Auto,
            Ok(impossible_path.clone()),
            &sample_account("Err Context"),
        )
        .expect_err("fallback write must fail");

        let msg = err.to_string();
        assert!(
            msg.contains("DBUS_SESSION_BUS_ADDRESS unset"),
            "missing native reason: {msg}"
        );
        assert!(
            msg.contains(&blocker.display().to_string()),
            "missing file path: {msg}"
        );
    }

    #[test]
    fn cross_mode_writes_and_revokes_do_not_leave_shadowing_entries() {
        let tmp = TempTestDir::new("cross-mode");
        let file_path = tmp.cred_file();
        let backend = MockNative::default();

        // 1. Save Account A in File mode -> switch to Keyring mode and save Account B
        //    -> returning to Auto mode must read Account B (and file is cleaned up).
        store_account_with(
            &backend,
            StoreMode::File,
            Ok(file_path.clone()),
            &sample_account("Account A"),
        )
        .unwrap();
        assert!(file_path.exists());

        store_account_with(
            &backend,
            StoreMode::Keyring,
            Ok(file_path.clone()),
            &sample_account("Account B"),
        )
        .unwrap();
        assert!(
            !file_path.exists(),
            "Keyring save must clean up credentials.json"
        );
        assert_eq!(
            load_account_with(&backend, StoreMode::Auto, Ok(file_path.clone()))
                .unwrap()
                .unwrap()
                .name,
            "Account B"
        );

        // 2. Revoking in File mode must also clear the native entry so returning to
        //    Auto mode sees no account.
        delete_account_with(&backend, StoreMode::File, Ok(file_path.clone())).unwrap();
        assert!(
            load_account_with(&backend, StoreMode::Auto, Ok(file_path))
                .unwrap()
                .is_none()
        );
    }

    #[cfg(unix)]
    #[test]
    fn native_save_succeeds_and_wins_on_load_even_if_stale_file_is_unremovable() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempTestDir::new("unremovable-file");
        let file_path = tmp.cred_file();
        let parent = file_path.parent().unwrap().to_path_buf();
        let backend = MockNative::default();

        // Seed a stale credentials.json and remove write permission on its parent
        // directory so `remove_file` fails with EACCES (unless running tests as root).
        store_to_file(
            &file_path,
            &serde_json::to_string(&sample_account("Stale")).unwrap(),
        )
        .unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o500)).unwrap();

        let loc = store_account_with(
            &backend,
            StoreMode::Auto,
            Ok(file_path.clone()),
            &sample_account("Fresh Native"),
        )
        .expect("native save must succeed even when stale file removal fails");
        assert_eq!(loc, StoreLocation::Native);

        let loaded = load_account_with(&backend, StoreMode::Auto, Ok(file_path))
            .expect("load")
            .expect("account");
        assert_eq!(loaded.name, "Fresh Native");

        // Restore permissions so TempTestDir::drop can clean up.
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn orphaned_partial_files_are_swept_on_write_and_delete() {
        let tmp = TempTestDir::new("sweep-partials");
        let file_path = tmp.cred_file();
        let parent = file_path.parent().unwrap();
        std::fs::create_dir_all(parent).unwrap();

        let make_orphan = |name: &str| {
            let path = parent.join(name);
            std::fs::write(&path, b"leftover-plaintext").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(SystemTime::now() - 2 * STALE_PARTIAL_AGE)
                .unwrap();
            path
        };
        let orphan = make_orphan("credentials.json.1.0.partial");
        // Another process's in-flight write must survive the sweep.
        let in_flight = parent.join("credentials.json.0123456789abcdef.partial");
        std::fs::write(&in_flight, b"in-flight").unwrap();

        let backend = MockNative::unavailable("headless");
        store_account_with(
            &backend,
            StoreMode::Auto,
            Ok(file_path.clone()),
            &sample_account("Container"),
        )
        .expect("store");
        assert!(!orphan.exists(), "orphaned .partial file must be swept");
        assert!(in_flight.exists(), "recent .partial file must be kept");

        let orphan2 = make_orphan("credentials.json.deadbeef.partial");
        delete_account_with(&backend, StoreMode::Auto, Ok(file_path)).expect("delete");
        assert!(
            !orphan2.exists(),
            "orphaned .partial file must be swept on delete"
        );
    }

    #[test]
    fn legacy_entry_is_cleared_only_after_its_migration_is_saved() {
        let tmp = TempTestDir::new("legacy-migration");
        let file_path = tmp.cred_file();
        let legacy_json = serde_json::to_string(&sample_account("Legacy Keyutils")).unwrap();

        // Native store reachable but failing (locked collection): keep the legacy
        // entry so the next run can still log in.
        let backend = MockNative::default();
        *backend.legacy_value.lock().unwrap() = Some(legacy_json.clone());
        *backend.store_error.lock().unwrap() =
            Some(NativeError::Failed("collection is locked".to_string()));
        let loaded = load_account_with(&backend, StoreMode::Auto, Ok(file_path.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(loaded.name, "Legacy Keyutils");
        assert!(backend.legacy_value.lock().unwrap().is_some());

        // Once the copy is saved natively, the legacy entry is invalidated.
        *backend.store_error.lock().unwrap() = None;
        load_account_with(&backend, StoreMode::Auto, Ok(file_path.clone()))
            .unwrap()
            .unwrap();
        assert!(backend.legacy_value.lock().unwrap().is_none());
        assert!(backend.value.lock().unwrap().is_some());
        assert!(!file_path.exists());
    }

    #[test]
    fn legacy_entry_is_read_in_place_without_a_native_store() {
        let tmp = TempTestDir::new("legacy-headless");
        let file_path = tmp.cred_file();
        let backend = MockNative::unavailable("no dbus");
        *backend.legacy_value.lock().unwrap() =
            Some(serde_json::to_string(&sample_account("Legacy Keyutils")).unwrap());

        let loaded = load_account_with(&backend, StoreMode::Auto, Ok(file_path.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(loaded.name, "Legacy Keyutils");
        assert!(backend.legacy_value.lock().unwrap().is_some());
        assert!(
            !file_path.exists(),
            "migration must not silently write a plaintext file"
        );

        // A revoke still invalidates it.
        delete_account_with(&backend, StoreMode::Auto, Ok(file_path.clone())).unwrap();
        assert!(backend.legacy_value.lock().unwrap().is_none());
        assert!(
            load_account_with(&backend, StoreMode::Auto, Ok(file_path))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn auto_load_and_delete_surface_native_failures() {
        let tmp = TempTestDir::new("surface-err");
        let file_path = tmp.cred_file();
        let backend = MockNative::default();

        store_account_with(
            &backend,
            StoreMode::Auto,
            Ok(file_path.clone()),
            &sample_account("A"),
        )
        .expect("seed native");
        backend.set_locked(Some(NativeError::Failed("keychain is locked".to_string())));

        let load_err = load_account_with(&backend, StoreMode::Auto, Ok(file_path.clone()))
            .expect_err("locked keychain must not report Ok(None)");
        assert!(load_err.to_string().contains("keychain is locked"));

        let del_err = delete_account_with(&backend, StoreMode::Auto, Ok(file_path))
            .expect_err("must not report successful revoke while native entry remains");
        assert!(del_err.to_string().contains("keychain is locked"));
    }

    #[test]
    fn linux_and_windows_error_classifications_behave_as_expected() {
        assert_eq!(
            linux_timeout_for_session(
                Some(OsString::from("10.0.0.1 1234 10.0.0.2 22")),
                None,
                Some(OsString::from(":0")),
                None,
            ),
            LINUX_HEADLESS_TIMEOUT
        );
        assert_eq!(
            linux_timeout_for_session(None, None, None, Some(OsString::from("wayland-0"))),
            LINUX_GUI_TIMEOUT
        );

        assert!(matches!(
            classify_linux_secret_service_error(
                "Platform secure storage failure: no secret service provider or dbus session found"
                    .to_string()
            ),
            NativeError::Unavailable(_)
        ));
        assert!(matches!(
            classify_linux_secret_service_error(
                "Couldn't access platform secure storage: SS error: prompt dismissed".to_string()
            ),
            NativeError::Failed(_)
        ));

        assert!(matches!(
            classify_windows_error_message(
                true,
                "Couldn't access platform secure storage: Windows ERROR_NO_SUCH_LOGON_SESSION"
                    .to_string()
            ),
            NativeError::Unavailable(_)
        ));
        assert!(matches!(
            classify_windows_error_message(false, "Windows error code 5".to_string()),
            NativeError::Failed(_)
        ));
        assert!(matches!(
            classify_windows_error_message(
                false,
                "Platform secure storage failure: Windows error code 50".to_string()
            ),
            NativeError::Unavailable(_)
        ));
        for other in ["Windows error code 500", "Windows error code 5023"] {
            assert!(
                matches!(
                    classify_windows_error_message(false, other.to_string()),
                    NativeError::Failed(_)
                ),
                "{other} must not count as unavailable"
            );
        }
    }

    #[test]
    fn timed_out_worker_finishes_before_the_next_operation_runs() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        let finished = Arc::new(AtomicBool::new(false));
        let worker_finished = Arc::clone(&finished);
        let err = run_with_timeout(Duration::from_millis(50), move || {
            std::thread::sleep(Duration::from_millis(300));
            worker_finished.store(true, Ordering::SeqCst);
            Ok::<(), NativeError>(())
        })
        .expect_err("blocked worker must time out");
        assert!(err.to_string().contains("did not respond"));

        // A later operation (e.g. a logout's delete) must not overtake the
        // abandoned one (e.g. a store waiting on an unlock prompt).
        let observed = run_with_timeout(Duration::from_secs(10), move || {
            Ok::<bool, NativeError>(finished.load(Ordering::SeqCst))
        })
        .unwrap();
        assert!(observed);
    }

    #[test]
    fn keychain_entries_are_rebound_only_when_their_build_is_gone() {
        let current = "ipatool-bin:aaaaaaaaaaaaaaaa:/opt/ipatool/bin/ipatool";
        assert_eq!(
            parse_binary_tag(current),
            Some(("aaaaaaaaaaaaaaaa", Some("/opt/ipatool/bin/ipatool")))
        );
        assert_eq!(
            parse_binary_tag("ipatool-bin:bbbbbbbbbbbbbbbb"),
            Some(("bbbbbbbbbbbbbbbb", None))
        );
        assert_eq!(parse_binary_tag("something else"), None);

        // Untagged v0.2.0 entries and tags without a path are re-bound.
        assert!(should_rebind_keychain_entry(None, current));
        assert!(should_rebind_keychain_entry(
            Some("ipatool-bin:bbbbbbbbbbbbbbbb"),
            current
        ));
        // In-place upgrade: same path, new fingerprint.
        assert!(should_rebind_keychain_entry(
            Some("ipatool-bin:bbbbbbbbbbbbbbbb:/opt/ipatool/bin/ipatool"),
            current
        ));
        // The owning build was removed.
        assert!(should_rebind_keychain_entry(
            Some("ipatool-bin:bbbbbbbbbbbbbbbb:/nonexistent/ipatool"),
            current
        ));
        // Another build is still installed elsewhere: leave it its access.
        let installed = std::env::current_exe().unwrap();
        let installed_tag = format!("ipatool-bin:bbbbbbbbbbbbbbbb:{}", installed.display());
        assert!(!should_rebind_keychain_entry(Some(&installed_tag), current));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_isolated_keychain_roundtrips_migrates_legacy_and_cleans_staging() {
        use security_framework::os::macos::keychain::{CreateOptions, SecKeychain};

        struct TempKeychain {
            _dir: TempTestDir,
            path: PathBuf,
            keychain: SecKeychain,
        }

        impl TempKeychain {
            fn new() -> Self {
                let dir = TempTestDir::new("macos-kc");
                std::fs::create_dir_all(&dir.0).expect("create temp kc dir");
                let path = dir.0.join("isolated.keychain-db");
                let mut keychain = CreateOptions::new()
                    .password("ipatool-test-pass")
                    .create(&path)
                    .expect("create isolated temporary keychain");
                keychain
                    .unlock(Some("ipatool-test-pass"))
                    .expect("unlock isolated temporary keychain");
                Self {
                    _dir: dir,
                    path,
                    keychain,
                }
            }
        }

        impl Drop for TempKeychain {
            fn drop(&mut self) {
                let _ = std::process::Command::new("/usr/bin/security")
                    .arg("delete-keychain")
                    .arg(&self.path)
                    .output();
            }
        }

        let tmp = TempKeychain::new();
        let kc = &tmp.keychain;
        let service = "ipatool-rs-isolated-test";
        let tag = native::current_binary_tag();

        // 1. UTF-8 and large payload roundtrip in-process (zero argv / subprocesses).
        let small = serde_json::to_string(&sample_account("中文账号")).unwrap();
        native::store_in_keychain(kc, service, "account", &small, tag).expect("store small");
        assert_eq!(
            native::load_from_keychain(kc, service, "account", tag).expect("load small"),
            Some(small)
        );
        assert_eq!(
            native::find_entry_comment(kc, service, "account").expect("comment"),
            Some(Some(tag.to_string()))
        );

        let mut large_acc = sample_account("Large Payload");
        large_acc.password_token = "T".repeat(6000);
        let large = serde_json::to_string(&large_acc).unwrap();
        native::store_in_keychain(kc, service, "account", &large, tag).expect("update large");
        assert_eq!(
            native::load_from_keychain(kc, service, "account", tag).expect("load large"),
            Some(large)
        );

        // 2. Authentic v0.2.0 legacy entry (`SecKeychain::add_generic_password` with
        //    no `icmt` tag) migrates automatically on `load_from_keychain`.
        native::delete_from_keychain(kc, service, "account").expect("reset before legacy");
        let legacy_json = serde_json::to_string(&sample_account("Real v0.2.0 Legacy")).unwrap();
        kc.add_generic_password(service, "account", legacy_json.as_bytes())
            .expect("insert raw v0.2.0 generic password");
        assert_eq!(
            native::find_entry_comment(kc, service, "account").expect("pre-migration comment"),
            Some(None)
        );

        assert_eq!(
            native::load_from_keychain(kc, service, "account", tag).expect("load & migrate legacy"),
            Some(legacy_json.clone())
        );
        assert_eq!(
            native::find_entry_comment(kc, service, "account").expect("post-migration comment"),
            Some(Some(tag.to_string())),
            "legacy entry must be re-created with current binary tag"
        );
        assert_eq!(
            native::find_entry_comment(kc, service, "account.staging")
                .expect("staging cleaned after migration"),
            None
        );

        // 3. Staged entry recovery & full deletion of both primary and staging.
        let staged_json = serde_json::to_string(&sample_account("Staged")).unwrap();
        native::store_in_keychain(kc, service, "account.staging", &staged_json, tag)
            .expect("seed staging");
        // Remove only primary, leaving staging behind.
        security_framework::item::ItemSearchOptions::new()
            .keychains(std::slice::from_ref(kc))
            .class(security_framework::item::ItemClass::generic_password())
            .service(service)
            .account("account")
            .delete()
            .expect("delete primary only");

        assert_eq!(
            native::load_from_keychain(kc, service, "account", tag).expect("recover staging"),
            Some(staged_json)
        );

        // Seed staging again and verify `delete_from_keychain` removes BOTH primary and staging.
        native::store_in_keychain(kc, service, "account.staging", "leftover", tag)
            .expect("re-seed staging");
        native::delete_from_keychain(kc, service, "account").expect("delete both");
        assert_eq!(
            native::load_from_keychain(kc, service, "account", tag).expect("load after delete"),
            None
        );

        // 4. An entry bound to another build that is still installed is read but
        //    left bound to it; one whose build is gone is re-bound to this build.
        let other_installed = "ipatool-bin:0000000000000000:/usr/bin/true";
        native::store_in_keychain(kc, service, "account", &legacy_json, other_installed)
            .expect("seed entry of another installed build");
        assert_eq!(
            native::load_from_keychain(kc, service, "account", tag).expect("read other build"),
            Some(legacy_json.clone())
        );
        assert_eq!(
            native::find_entry_comment(kc, service, "account").expect("comment kept"),
            Some(Some(other_installed.to_string()))
        );

        native::delete_from_keychain(kc, service, "account").expect("reset");
        let other_removed = "ipatool-bin:0000000000000000:/nonexistent/ipatool";
        native::store_in_keychain(kc, service, "account", &legacy_json, other_removed)
            .expect("seed entry of a removed build");
        assert_eq!(
            native::load_from_keychain(kc, service, "account", tag).expect("read removed build"),
            Some(legacy_json)
        );
        assert_eq!(
            native::find_entry_comment(kc, service, "account").expect("comment re-bound"),
            Some(Some(tag.to_string()))
        );
    }
}
