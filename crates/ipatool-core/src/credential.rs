//! Keeps signed-in accounts in the platform credential store (macOS/iOS
//! Keychain, Linux Secret Service, Windows Credential Manager) or in
//! `<data_dir>/accounts/<id>/credentials.json`, a plain-text file created
//! atomically with `0600` permissions on Unix.
//!
//! The password is stored too, so an expired session can be renewed without
//! a prompt.
//!
//! `IPATOOL_CREDENTIAL_STORE` picks the store:
//! - `auto` (default): the native store. While it fails, the per-account file
//!   is used instead.
//! - `file`: only the per-account file.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::account_store::AccountStore;
use crate::error::IpaError;
use crate::fs_util::{data_dir, write_private_atomic};
use crate::model::account::{Account, AccountId};

pub const SERVICE_NAME: &str = "ipatool-rs";
/// Legacy v0.4.0 single-account keyring entry name.
pub const LEGACY_ACCOUNT_KEY: &str = "account";
pub const CREDENTIALS_FILE_NAME: &str = "credentials.json";
pub const ACCOUNTS_DIR_NAME: &str = "accounts";
pub const STORE_MODE_ENV: &str = "IPATOOL_CREDENTIAL_STORE";

/// Formats the multi-account keyring key (`"account:<id>"`) under [`SERVICE_NAME`].
pub fn account_keyring_key(id: &AccountId) -> String {
    format!("account:{}", id.as_str())
}

/// Path to the per-account fallback credentials file (`<data_dir>/accounts/<id>/credentials.json`).
pub fn account_credentials_file(data_dir: &Path, id: &AccountId) -> PathBuf {
    data_dir
        .join(ACCOUNTS_DIR_NAME)
        .join(id.as_str())
        .join(CREDENTIALS_FILE_NAME)
}

/// Path to the legacy v0.4.0 single-account credentials file (`<data_dir>/credentials.json`).
pub fn legacy_credentials_file(data_dir: &Path) -> PathBuf {
    data_dir.join(CREDENTIALS_FILE_NAME)
}

/// Where [`AccountStore`] saved the credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreLocation {
    Native,
    File(PathBuf),
}

impl StoreLocation {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::File(_) => "file",
        }
    }
}

/// Which store keeps the account secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreMode {
    /// The native store, or the credentials file while it fails.
    Auto,
    /// Only the credentials file.
    File,
}

impl StoreMode {
    /// The mode `IPATOOL_CREDENTIAL_STORE` selects (`Auto` when unset).
    pub fn from_env() -> Result<Self, IpaError> {
        Self::parse_env_value(std::env::var_os(STORE_MODE_ENV))
    }

    fn parse_env_value(raw: Option<OsString>) -> Result<Self, IpaError> {
        let Some(raw) = raw else {
            return Ok(Self::Auto);
        };
        match raw.to_string_lossy().trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Self::Auto),
            "file" => Ok(Self::File),
            other => Err(IpaError::Credential(format!(
                "invalid {STORE_MODE_ENV} value '{other}' (expected 'auto' or 'file')"
            ))),
        }
    }
}

/// Keyed native credential store abstraction.
pub(crate) trait NativeStore: Send + Sync {
    fn store(&self, key: &str, secret: &str) -> Result<(), String>;
    fn load(&self, key: &str) -> Result<Option<String>, String>;
    fn delete(&self, key: &str) -> Result<(), String>;
}

pub(crate) struct PlatformStore;

impl NativeStore for PlatformStore {
    fn store(&self, key: &str, secret: &str) -> Result<(), String> {
        native::store(key, secret)
    }

    fn load(&self, key: &str) -> Result<Option<String>, String> {
        native::load(key)
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        native::delete(key)
    }
}

/// Stores `account` in [`AccountStore`] as the active account using environment defaults.
#[deprecated(note = "use AccountStore instead")]
#[allow(deprecated)]
pub fn store_account(account: &Account) -> Result<StoreLocation, IpaError> {
    store_account_in(&data_dir(), StoreMode::from_env()?, account)
}

/// Loads the active account from [`AccountStore`] using environment defaults.
#[deprecated(note = "use AccountStore instead")]
#[allow(deprecated)]
pub fn load_account() -> Result<Option<Account>, IpaError> {
    load_account_in(&data_dir(), StoreMode::from_env()?)
}

/// Revokes the active account in [`AccountStore`] using environment defaults.
#[deprecated(note = "use AccountStore instead")]
#[allow(deprecated)]
pub fn delete_account() -> Result<(), IpaError> {
    delete_account_in(&data_dir(), StoreMode::from_env()?)
}

/// Backward-compatible wrapper that stores `account` as the active account in `data_dir`'s
/// [`AccountStore`].
#[deprecated(note = "use AccountStore instead")]
pub fn store_account_in(
    data_dir: &Path,
    mode: StoreMode,
    account: &Account,
) -> Result<StoreLocation, IpaError> {
    let store = AccountStore::open_in_with_mode(data_dir, mode)?;
    let outcome = store.upsert_login(account, None, true)?;
    Ok(outcome.location)
}

/// Backward-compatible wrapper that loads the active account from `data_dir`'s
/// [`AccountStore`] (performing v0.4.0 lazy migration if needed).
#[deprecated(note = "use AccountStore instead")]
pub fn load_account_in(data_dir: &Path, mode: StoreMode) -> Result<Option<Account>, IpaError> {
    let store = AccountStore::open_in_with_mode(data_dir, mode)?;
    store.load_active_account()
}

/// Backward-compatible wrapper that revokes the active account in `data_dir`'s
/// [`AccountStore`] (and cleans any legacy single-key residue).
#[deprecated(note = "use AccountStore instead")]
pub fn delete_account_in(data_dir: &Path, mode: StoreMode) -> Result<(), IpaError> {
    let store = AccountStore::open_in_with_mode(data_dir, mode)?;
    if let Some(active_id) = store.active_account_id() {
        store.revoke(&active_id)?;
    } else {
        delete_legacy_account_with(&PlatformStore, data_dir, mode)?;
    }
    Ok(())
}

pub(crate) fn store_account_secret_with(
    native: &dyn NativeStore,
    data_dir: &Path,
    mode: StoreMode,
    id: &AccountId,
    account: &Account,
) -> Result<StoreLocation, IpaError> {
    let key = account_keyring_key(id);
    let file = account_credentials_file(data_dir, id);
    store_keyed_with(native, mode, &key, &file, account)
}

pub(crate) fn load_account_secret_with(
    native: &dyn NativeStore,
    data_dir: &Path,
    mode: StoreMode,
    id: &AccountId,
) -> Result<Option<Account>, IpaError> {
    let key = account_keyring_key(id);
    let file = account_credentials_file(data_dir, id);
    load_keyed_with(native, mode, &key, &file, true)
}

pub(crate) fn delete_account_secret_with(
    native: &dyn NativeStore,
    data_dir: &Path,
    mode: StoreMode,
    id: &AccountId,
) -> Result<(), IpaError> {
    let key = account_keyring_key(id);
    let file = account_credentials_file(data_dir, id);
    delete_keyed_with(native, mode, &key, &file, true)
}

pub(crate) fn load_legacy_account_with(
    native: &dyn NativeStore,
    data_dir: &Path,
    mode: StoreMode,
) -> Result<Option<Account>, IpaError> {
    load_keyed_with(
        native,
        mode,
        LEGACY_ACCOUNT_KEY,
        &legacy_credentials_file(data_dir),
        false,
    )
}

pub(crate) fn delete_legacy_account_with(
    native: &dyn NativeStore,
    data_dir: &Path,
    mode: StoreMode,
) -> Result<(), IpaError> {
    delete_keyed_with(
        native,
        mode,
        LEGACY_ACCOUNT_KEY,
        &legacy_credentials_file(data_dir),
        false,
    )
}

fn store_keyed_with(
    native: &dyn NativeStore,
    mode: StoreMode,
    key: &str,
    file: &Path,
    account: &Account,
) -> Result<StoreLocation, IpaError> {
    let json = serde_json::to_string(account)
        .map_err(|e| IpaError::Other(format!("failed to serialize account: {e}")))?;

    let mut native_err = None;
    if mode == StoreMode::Auto {
        match native.store(key, &json) {
            Ok(()) => {
                // Remove any fallback file left by an earlier native outage so stale
                // secrets cannot resurface if the native store fails later.
                if let Err(err) = remove_file(file) {
                    tracing::warn!("{err}");
                }
                return Ok(StoreLocation::Native);
            }
            Err(err) => {
                tracing::warn!(
                    "native credential store failed ({err}); using {}",
                    file.display()
                );
                native_err = Some(err);
            }
        }
    }

    match (write_file(file, &json), native_err) {
        (Ok(()), _) => Ok(StoreLocation::File(file.to_path_buf())),
        (Err(err), None) => Err(err),
        (Err(err), Some(native_err)) => Err(IpaError::Credential(format!(
            "native credential store failed ({native_err}), and so did the credentials file ({err})"
        ))),
    }
}

fn load_keyed_with(
    native: &dyn NativeStore,
    mode: StoreMode,
    key: &str,
    file: &Path,
    strict_native_error: bool,
) -> Result<Option<Account>, IpaError> {
    // Since `store_keyed_with` removes `file` whenever `native.store` succeeds, a fallback file on
    // disk always holds the latest secret (and matches `AccountStore::credential_store_label`),
    // avoiding unnecessary keyring probes on headless systems.
    if file.exists()
        && let Some(raw) = read_file(file)?
    {
        return from_json(&raw, &file.display().to_string()).map(Some);
    }
    if mode == StoreMode::Auto {
        match native.load(key) {
            Ok(Some(raw)) => {
                return from_json(&raw, &format!("native keyring entry '{key}'")).map(Some);
            }
            Ok(None) => return Ok(None),
            Err(err) if strict_native_error => {
                return Err(IpaError::Credential(format!(
                    "native credential store unavailable for '{key}': {err}"
                )));
            }
            Err(err) => {
                tracing::debug!("native credential store failed ({err})");
                return Ok(None);
            }
        }
    }
    read_file(file)?
        .map(|raw| from_json(&raw, &file.display().to_string()))
        .transpose()
}

fn delete_keyed_with(
    native: &dyn NativeStore,
    mode: StoreMode,
    key: &str,
    file: &Path,
    strict_native_error: bool,
) -> Result<(), IpaError> {
    let had_fallback_file = file.exists();
    if mode == StoreMode::Auto
        && let Err(err) = native.delete(key)
    {
        if !had_fallback_file && strict_native_error {
            return Err(IpaError::Credential(format!(
                "native credential store unavailable for '{key}': {err}"
            )));
        }
        tracing::warn!("native credential store failed ({err})");
    }
    remove_file(file)
}

fn from_json(raw: &str, source: &str) -> Result<Account, IpaError> {
    serde_json::from_str(raw)
        .map_err(|e| IpaError::Other(format!("failed to parse stored account from {source}: {e}")))
}

/// Atomically writes the file with `0600` permissions on Unix.
fn write_file(path: &Path, contents: &str) -> Result<(), IpaError> {
    write_private_atomic(path, contents.as_bytes()).map_err(|e| {
        IpaError::Credential(format!(
            "failed to write credentials file {}: {e}",
            path.display()
        ))
    })
}

fn read_file(path: &Path) -> Result<Option<String>, IpaError> {
    match std::fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(IpaError::Credential(format!(
            "failed to read credentials file {}: {e}",
            path.display()
        ))),
    }
}

fn remove_file(path: &Path) -> Result<(), IpaError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(IpaError::Credential(format!(
            "failed to remove credentials file {}: {e}",
            path.display()
        ))),
    }
}

/// How long to wait for Secret Service: long enough for someone at the desktop to
/// type the keyring password, short for SSH and headless sessions, where an
/// unlock prompt would go unanswered.
#[cfg(any(target_os = "linux", test))]
fn secret_service_timeout(
    ssh_connection: Option<OsString>,
    ssh_tty: Option<OsString>,
    display: Option<OsString>,
    wayland_display: Option<OsString>,
) -> std::time::Duration {
    let set = |var: Option<OsString>| var.is_some_and(|value| !value.is_empty());
    let local_desktop =
        !set(ssh_connection) && !set(ssh_tty) && (set(display) || set(wayland_display));
    std::time::Duration::from_secs(if local_desktop { 60 } else { 2 })
}

#[cfg(target_os = "macos")]
mod native {
    use security_framework::base::Error;
    use security_framework::item::{ItemClass, ItemSearchOptions};
    use security_framework::os::macos::keychain::SecKeychain;
    use security_framework::os::macos::passwords::find_generic_password;

    use super::SERVICE_NAME;

    const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

    pub fn store(key: &str, secret: &str) -> Result<(), String> {
        store_in(&default_keychain()?, key, secret)
    }

    pub fn load(key: &str) -> Result<Option<String>, String> {
        load_from(&default_keychain()?, key)
    }

    pub fn delete(key: &str) -> Result<(), String> {
        delete_from(&default_keychain()?, key)
    }

    fn default_keychain() -> Result<SecKeychain, String> {
        SecKeychain::default().map_err(|e| failure("open the default keychain", e))
    }

    /// Replaces the entry instead of updating it: updating an entry another
    /// `ipatool` build created asks for keychain access, deleting it does not.
    pub(super) fn store_in(keychain: &SecKeychain, key: &str, secret: &str) -> Result<(), String> {
        delete_from(keychain, key)?;
        keychain
            .add_generic_password(SERVICE_NAME, key, secret.as_bytes())
            .map_err(|e| failure("add keychain entry", e))
    }

    pub(super) fn load_from(keychain: &SecKeychain, key: &str) -> Result<Option<String>, String> {
        match find_generic_password(Some(std::slice::from_ref(keychain)), SERVICE_NAME, key) {
            Ok((password, _)) => String::from_utf8(password.to_vec())
                .map(Some)
                .map_err(|e| format!("keychain entry is not UTF-8: {e}")),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(failure("read keychain entry", e)),
        }
    }

    pub(super) fn delete_from(keychain: &SecKeychain, key: &str) -> Result<(), String> {
        let result = ItemSearchOptions::new()
            .keychains(std::slice::from_ref(keychain))
            .class(ItemClass::generic_password())
            .service(SERVICE_NAME)
            .account(key)
            .delete();
        match result {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            Err(e) => Err(failure("delete keychain entry", e)),
        }
    }

    fn failure(op: &str, err: Error) -> String {
        format!("{op}: {err} (OSStatus {})", err.code())
    }
}

#[cfg(target_os = "ios")]
mod native {
    use std::ffi::c_void;
    use std::ptr;

    use super::SERVICE_NAME;

    type CFIndex = isize;
    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFDataRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFBooleanRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFStringEncoding = u32;
    type OSStatus = i32;

    const K_CF_STRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;
    const ERR_SEC_SUCCESS: OSStatus = 0;
    const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: CFBooleanRef;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;

        fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const u8,
            num_bytes: CFIndex,
            encoding: CFStringEncoding,
            is_external_representation: u8,
        ) -> CFStringRef;
        fn CFDataCreate(alloc: CFAllocatorRef, bytes: *const u8, length: CFIndex) -> CFDataRef;
        fn CFDataGetBytePtr(the_data: CFDataRef) -> *const u8;
        fn CFDataGetLength(the_data: CFDataRef) -> CFIndex;
        fn CFDictionaryCreate(
            allocator: CFAllocatorRef,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: CFIndex,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        fn CFRelease(cf: CFTypeRef);
    }

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecClass: CFStringRef;
        static kSecClassGenericPassword: CFStringRef;
        static kSecAttrService: CFStringRef;
        static kSecAttrAccount: CFStringRef;
        static kSecValueData: CFStringRef;
        static kSecAttrAccessible: CFStringRef;
        static kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly: CFStringRef;
        static kSecReturnData: CFStringRef;
        static kSecMatchLimit: CFStringRef;
        static kSecMatchLimitOne: CFStringRef;

        fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
        fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
        fn SecItemDelete(query: CFDictionaryRef) -> OSStatus;
    }

    struct CfGuard(CFTypeRef);

    impl CfGuard {
        fn new(ptr: CFTypeRef, label: &str) -> Result<Self, String> {
            if ptr.is_null() {
                Err(format!("CoreFoundation allocation failed for {label}"))
            } else {
                Ok(Self(ptr))
            }
        }

        fn as_ptr(&self) -> CFTypeRef {
            self.0
        }
    }

    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was created with a Create/Copy rule and is non-null.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn cf_string(s: &str) -> Result<CfGuard, String> {
        let len = CFIndex::try_from(s.len()).map_err(|_| "CFString length overflow".to_string())?;
        // SAFETY: `s.as_ptr()` is valid for `s.len()` UTF-8 bytes.
        let ptr = unsafe {
            CFStringCreateWithBytes(ptr::null(), s.as_ptr(), len, K_CF_STRING_ENCODING_UTF8, 0)
        };
        CfGuard::new(ptr, "CFString")
    }

    fn cf_data(bytes: &[u8]) -> Result<CfGuard, String> {
        let len =
            CFIndex::try_from(bytes.len()).map_err(|_| "CFData length overflow".to_string())?;
        // SAFETY: `bytes.as_ptr()` is valid for `bytes.len()` bytes.
        let ptr = unsafe { CFDataCreate(ptr::null(), bytes.as_ptr(), len) };
        CfGuard::new(ptr, "CFData")
    }

    fn cf_dictionary(pairs: &[(CFTypeRef, CFTypeRef)]) -> Result<CfGuard, String> {
        let keys: Vec<*const c_void> = pairs.iter().map(|(k, _)| *k).collect();
        let values: Vec<*const c_void> = pairs.iter().map(|(_, v)| *v).collect();
        let count =
            CFIndex::try_from(pairs.len()).map_err(|_| "CFDictionary size overflow".to_string())?;
        // SAFETY: `keys` and `values` hold valid CoreFoundation objects for the duration of this call,
        // and standard CFType callbacks retain them inside the dictionary.
        let ptr = unsafe {
            CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                count,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            )
        };
        CfGuard::new(ptr, "CFDictionary")
    }

    pub fn store(key: &str, secret: &str) -> Result<(), String> {
        delete(key)?;

        let service = cf_string(SERVICE_NAME)?;
        let account = cf_string(key)?;
        let value = cf_data(secret.as_bytes())?;

        // SAFETY: Security.framework string constants are static process-lifetime CFStringRefs.
        let attrs = unsafe {
            cf_dictionary(&[
                (kSecClass, kSecClassGenericPassword),
                (kSecAttrService, service.as_ptr()),
                (kSecAttrAccount, account.as_ptr()),
                (kSecValueData, value.as_ptr()),
                (
                    kSecAttrAccessible,
                    kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
                ),
            ])?
        };

        // SAFETY: `attrs` is a valid CFDictionaryRef.
        let status = unsafe { SecItemAdd(attrs.as_ptr(), ptr::null_mut()) };
        if status == ERR_SEC_SUCCESS {
            Ok(())
        } else {
            Err(format!("SecItemAdd failed (OSStatus {status})"))
        }
    }

    pub fn load(key: &str) -> Result<Option<String>, String> {
        let service = cf_string(SERVICE_NAME)?;
        let account = cf_string(key)?;

        // SAFETY: Security/CoreFoundation constants are static process-lifetime objects.
        let query = unsafe {
            cf_dictionary(&[
                (kSecClass, kSecClassGenericPassword),
                (kSecAttrService, service.as_ptr()),
                (kSecAttrAccount, account.as_ptr()),
                (kSecReturnData, kCFBooleanTrue),
                (kSecMatchLimit, kSecMatchLimitOne),
            ])?
        };

        let mut result: CFTypeRef = ptr::null();
        // SAFETY: `query` is a valid CFDictionaryRef and `&raw mut result` receives a +1 retained CFDataRef on success.
        let status = unsafe { SecItemCopyMatching(query.as_ptr(), &raw mut result) };
        match status {
            ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            ERR_SEC_SUCCESS => {
                let data_guard = CfGuard::new(result, "SecItemCopyMatching CFData")?;
                // SAFETY: `kSecReturnData = kCFBooleanTrue` with `kSecMatchLimitOne` returns a CFDataRef.
                let len = unsafe { CFDataGetLength(data_guard.as_ptr()) };
                if len < 0 {
                    return Err("SecItemCopyMatching returned negative CFData length".into());
                }
                let bytes = if len == 0 {
                    Vec::new()
                } else {
                    let ptr = unsafe { CFDataGetBytePtr(data_guard.as_ptr()) };
                    if ptr.is_null() {
                        return Err("SecItemCopyMatching returned null CFData buffer".into());
                    }
                    // SAFETY: `ptr` is valid for `len` bytes until `data_guard` drops.
                    unsafe { std::slice::from_raw_parts(ptr, len as usize) }.to_vec()
                };
                String::from_utf8(bytes)
                    .map(Some)
                    .map_err(|e| format!("iOS Keychain entry is not valid UTF-8: {e}"))
            }
            _ => Err(format!("SecItemCopyMatching failed (OSStatus {status})")),
        }
    }

    pub fn delete(key: &str) -> Result<(), String> {
        let service = cf_string(SERVICE_NAME)?;
        let account = cf_string(key)?;

        // SAFETY: Security.framework string constants are static process-lifetime CFStringRefs.
        let query = unsafe {
            cf_dictionary(&[
                (kSecClass, kSecClassGenericPassword),
                (kSecAttrService, service.as_ptr()),
                (kSecAttrAccount, account.as_ptr()),
            ])?
        };

        // SAFETY: `query` is a valid CFDictionaryRef.
        let status = unsafe { SecItemDelete(query.as_ptr()) };
        if status == ERR_SEC_SUCCESS || status == ERR_SEC_ITEM_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("SecItemDelete failed (OSStatus {status})"))
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
mod native {
    use super::SERVICE_NAME;

    /// Runs a Secret Service call on a worker thread and gives up after a timeout,
    /// so a call waiting on an unanswered unlock prompt does not hang `ipatool`.
    #[cfg(target_os = "linux")]
    fn run<T: Send + 'static>(
        f: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let timeout = super::secret_service_timeout(
            std::env::var_os("SSH_CONNECTION"),
            std::env::var_os("SSH_TTY"),
            std::env::var_os("DISPLAY"),
            std::env::var_os("WAYLAND_DISPLAY"),
        );
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(timeout).unwrap_or_else(|_| {
            Err(format!(
                "Secret Service did not respond within {}s (the keyring may be locked)",
                timeout.as_secs()
            ))
        })
    }

    #[cfg(windows)]
    fn run<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        f()
    }

    fn entry(key: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE_NAME, key).map_err(|e| e.to_string())
    }

    pub fn store(key: &str, secret: &str) -> Result<(), String> {
        let key = key.to_owned();
        let secret = secret.to_owned();
        run(move || {
            entry(&key)?
                .set_password(&secret)
                .map_err(|e| e.to_string())
        })
    }

    pub fn load(key: &str) -> Result<Option<String>, String> {
        let key = key.to_owned();
        run(move || match entry(&key)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        })
    }

    pub fn delete(key: &str) -> Result<(), String> {
        let key = key.to_owned();
        run(move || match entry(&key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        })
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::NativeStore;
    use crate::model::account::Account;

    #[derive(Default)]
    pub(crate) struct MockNative {
        values: Mutex<HashMap<String, String>>,
        delete_counts: Mutex<HashMap<String, usize>>,
        failing: AtomicBool,
    }

    impl MockNative {
        pub(crate) fn holding(key: &str, account: &Account) -> Self {
            let mut map = HashMap::new();
            map.insert(key.to_string(), serde_json::to_string(account).unwrap());
            Self {
                values: Mutex::new(map),
                delete_counts: Mutex::new(HashMap::new()),
                failing: AtomicBool::new(false),
            }
        }

        pub(crate) fn failing() -> Self {
            Self {
                values: Mutex::new(HashMap::new()),
                delete_counts: Mutex::new(HashMap::new()),
                failing: AtomicBool::new(true),
            }
        }

        pub(crate) fn set_failing(&self, fail: bool) {
            self.failing.store(fail, Ordering::SeqCst);
        }

        pub(crate) fn get(&self, key: &str) -> Option<String> {
            self.values.lock().unwrap().get(key).cloned()
        }

        pub(crate) fn insert_raw(&self, key: &str, value: &str) {
            self.values
                .lock()
                .unwrap()
                .insert(key.to_string(), value.to_string());
        }

        pub(crate) fn len(&self) -> usize {
            self.values.lock().unwrap().len()
        }

        pub(crate) fn delete_count(&self, key: &str) -> usize {
            self.delete_counts
                .lock()
                .unwrap()
                .get(key)
                .copied()
                .unwrap_or(0)
        }

        fn check(&self) -> Result<(), String> {
            if self.failing.load(Ordering::SeqCst) {
                Err("keyring is locked".to_string())
            } else {
                Ok(())
            }
        }
    }

    impl NativeStore for MockNative {
        fn store(&self, key: &str, secret: &str) -> Result<(), String> {
            self.check()?;
            self.values
                .lock()
                .unwrap()
                .insert(key.to_string(), secret.to_string());
            Ok(())
        }

        fn load(&self, key: &str) -> Result<Option<String>, String> {
            self.check()?;
            Ok(self.get(key))
        }

        fn delete(&self, key: &str) -> Result<(), String> {
            *self
                .delete_counts
                .lock()
                .unwrap()
                .entry(key.to_string())
                .or_insert(0) += 1;
            self.check()?;
            self.values.lock().unwrap().remove(key);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::test_support::MockNative;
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

    fn to_json(account: &Account) -> String {
        serde_json::to_string(account).unwrap()
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "ipatool-rs-cred-test-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }

        fn data_dir(&self) -> PathBuf {
            self.0.join(".ipatool")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn name_of(account: Option<Account>) -> Option<String> {
        account.map(|account| account.name.clone())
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
        let err = StoreMode::parse_env_value(Some(OsString::from("keychain"))).unwrap_err();
        assert!(err.to_string().contains("invalid IPATOOL_CREDENTIAL_STORE"));
    }

    #[test]
    fn auto_uses_the_native_store_and_removes_an_older_fallback_file() {
        let dir = TempDir::new();
        let data = dir.data_dir();
        let id = AccountId::new("123456789").unwrap();
        let path = account_credentials_file(&data, &id);
        let native = MockNative::default();

        store_account_secret_with(&native, &data, StoreMode::File, &id, &sample_account("Old"))
            .unwrap();
        assert!(path.exists());

        let location =
            store_account_secret_with(&native, &data, StoreMode::Auto, &id, &sample_account("New"))
                .unwrap();
        assert_eq!(location, StoreLocation::Native);
        assert!(!path.exists());
        assert_eq!(
            name_of(load_account_secret_with(&native, &data, StoreMode::Auto, &id).unwrap()),
            Some("New".to_string())
        );
    }

    #[test]
    fn auto_load_prefers_existing_fallback_file_over_stale_native_entry() {
        let dir = TempDir::new();
        let data = dir.data_dir();
        let id = AccountId::new("123456789").unwrap();
        let key = account_keyring_key(&id);
        let path = account_credentials_file(&data, &id);
        let native = MockNative::holding(&key, &sample_account("StaleNative"));
        write_file(&path, &to_json(&sample_account("FreshFile"))).unwrap();

        // Even when native is unlocked and holds an older entry, an existing fallback file wins.
        assert_eq!(
            name_of(load_account_secret_with(&native, &data, StoreMode::Auto, &id).unwrap()),
            Some("FreshFile".to_string())
        );

        // And when native is failing, reading AND deleting an account backed by a fallback file
        // still succeed without erroring on headless systems.
        native.set_failing(true);
        assert_eq!(
            name_of(load_account_secret_with(&native, &data, StoreMode::Auto, &id).unwrap()),
            Some("FreshFile".to_string())
        );
        delete_account_secret_with(&native, &data, StoreMode::Auto, &id).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn auto_falls_back_to_the_per_account_file_while_native_fails() {
        let dir = TempDir::new();
        let data = dir.data_dir();
        let id = AccountId::new("123456789").unwrap();
        let path = account_credentials_file(&data, &id);
        let native = MockNative::failing();
        let account = sample_account("Fallback");

        let location =
            store_account_secret_with(&native, &data, StoreMode::Auto, &id, &account).unwrap();
        assert_eq!(location, StoreLocation::File(path.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let loaded = load_account_secret_with(&native, &data, StoreMode::Auto, &id)
            .unwrap()
            .unwrap();
        assert_eq!(to_json(&loaded), to_json(&account));

        delete_account_secret_with(&native, &data, StoreMode::Auto, &id).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn auto_load_propagates_native_error_for_registered_account_while_legacy_probe_tolerates_it() {
        let dir = TempDir::new();
        let data = dir.data_dir();
        let id = AccountId::new("123456789").unwrap();
        let failing = MockNative::failing();

        let err = load_account_secret_with(&failing, &data, StoreMode::Auto, &id)
            .expect_err("registered account load must propagate native keyring error");
        assert!(err.to_string().contains("account:123456789"));
        assert!(err.to_string().contains("keyring is locked"));

        let del_err = delete_account_secret_with(&failing, &data, StoreMode::Auto, &id)
            .expect_err("registered account delete without fallback file must propagate error");
        assert!(del_err.to_string().contains("account:123456789"));

        // Legacy probe and cleanup remain tolerant on headless environments without Secret Service.
        assert!(
            load_legacy_account_with(&failing, &data, StoreMode::Auto)
                .unwrap()
                .is_none()
        );
        delete_legacy_account_with(&failing, &data, StoreMode::Auto).unwrap();

        // Corrupt JSON errors include the exact source context (keyring key or file path).
        let corrupt_native = MockNative::default();
        corrupt_native.insert_raw("account:123456789", "{bad-json");
        let parse_err = load_account_secret_with(&corrupt_native, &data, StoreMode::Auto, &id)
            .unwrap_err()
            .to_string();
        assert!(
            parse_err.contains("native keyring entry 'account:123456789'"),
            "unexpected error: {parse_err}"
        );

        let path = account_credentials_file(&data, &id);
        write_file(&path, "{bad-file-json").unwrap();
        let file_err = load_account_secret_with(&corrupt_native, &data, StoreMode::File, &id)
            .unwrap_err()
            .to_string();
        assert!(
            file_err.contains(&path.display().to_string()),
            "unexpected error: {file_err}"
        );
    }

    #[test]
    fn file_mode_leaves_the_native_store_alone() {
        let dir = TempDir::new();
        let data = dir.data_dir();
        let id = AccountId::new("123456789").unwrap();
        let key = account_keyring_key(&id);
        let path = account_credentials_file(&data, &id);
        let native = MockNative::holding(&key, &sample_account("Native"));
        let before = native.get(&key);

        let location = store_account_secret_with(
            &native,
            &data,
            StoreMode::File,
            &id,
            &sample_account("File"),
        )
        .unwrap();
        assert_eq!(location, StoreLocation::File(path.clone()));
        assert_eq!(
            name_of(load_account_secret_with(&native, &data, StoreMode::File, &id).unwrap()),
            Some("File".to_string())
        );
        delete_account_secret_with(&native, &data, StoreMode::File, &id).unwrap();
        assert!(!path.exists());
        assert_eq!(native.get(&key), before);
    }

    #[test]
    fn mock_native_isolates_multiple_account_keys() {
        let dir = TempDir::new();
        let data = dir.data_dir();
        let native = MockNative::default();

        let id1 = AccountId::new("111").unwrap();
        let mut acc1 = sample_account("One");
        acc1.directory_services_id = "111".into();

        let id2 = AccountId::new("222").unwrap();
        let mut acc2 = sample_account("Two");
        acc2.directory_services_id = "222".into();

        store_account_secret_with(&native, &data, StoreMode::Auto, &id1, &acc1).unwrap();
        store_account_secret_with(&native, &data, StoreMode::Auto, &id2, &acc2).unwrap();
        assert_eq!(native.len(), 2);

        assert_eq!(
            name_of(load_account_secret_with(&native, &data, StoreMode::Auto, &id1).unwrap()),
            Some("One".into())
        );
        assert_eq!(
            name_of(load_account_secret_with(&native, &data, StoreMode::Auto, &id2).unwrap()),
            Some("Two".into())
        );

        delete_account_secret_with(&native, &data, StoreMode::Auto, &id1).unwrap();
        assert!(
            load_account_secret_with(&native, &data, StoreMode::Auto, &id1)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            name_of(load_account_secret_with(&native, &data, StoreMode::Auto, &id2).unwrap()),
            Some("Two".into())
        );
    }

    #[test]
    #[allow(deprecated)]
    fn top_level_compat_wrappers_delegate_through_account_store() {
        let dir = TempDir::new();
        let account = sample_account("Scoped");
        let id = AccountId::from_account(&account).unwrap();

        let location = store_account_in(&dir.0, StoreMode::File, &account).unwrap();
        assert_eq!(
            location,
            StoreLocation::File(account_credentials_file(&dir.0, &id))
        );
        assert!(dir.0.join("accounts.json").exists());
        assert_eq!(
            name_of(load_account_in(&dir.0, StoreMode::File).unwrap()),
            Some("Scoped".to_string())
        );
        delete_account_in(&dir.0, StoreMode::File).unwrap();
        assert!(load_account_in(&dir.0, StoreMode::File).unwrap().is_none());
    }

    #[test]
    fn secret_service_waits_long_only_at_a_local_desktop() {
        let set = |value: &str| Some(OsString::from(value));
        assert_eq!(
            secret_service_timeout(None, None, None, set("wayland-0")).as_secs(),
            60
        );
        assert_eq!(
            secret_service_timeout(set("10.0.0.1 1234 10.0.0.2 22"), None, set(":0"), None)
                .as_secs(),
            2
        );
        assert_eq!(secret_service_timeout(None, None, None, None).as_secs(), 2);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_keychain_roundtrip_in_an_isolated_keychain() {
        use security_framework::os::macos::keychain::CreateOptions;

        let dir = TempDir::new();
        std::fs::create_dir_all(&dir.0).unwrap();
        let path = dir.0.join("isolated.keychain-db");
        let mut keychain = CreateOptions::new()
            .password("ipatool-test-pass")
            .create(&path)
            .expect("create an isolated keychain");
        keychain.unlock(Some("ipatool-test-pass")).unwrap();

        let key1 = "account:111";
        let key2 = "account:222";
        let first = to_json(&sample_account("中文账号"));
        native::store_in(&keychain, key1, &first).unwrap();
        assert_eq!(native::load_from(&keychain, key1).unwrap(), Some(first));

        let mut large = sample_account("Large");
        large.password_token = "T".repeat(6000);
        let large = to_json(&large);
        native::store_in(&keychain, key2, &large).unwrap();
        assert_eq!(native::load_from(&keychain, key2).unwrap(), Some(large));

        native::delete_from(&keychain, key1).unwrap();
        assert_eq!(native::load_from(&keychain, key1).unwrap(), None);
        assert!(native::load_from(&keychain, key2).unwrap().is_some());
        native::delete_from(&keychain, key2).unwrap();
        native::delete_from(&keychain, key2).unwrap();

        let _ = std::process::Command::new("/usr/bin/security")
            .arg("delete-keychain")
            .arg(&path)
            .output();
    }
}
