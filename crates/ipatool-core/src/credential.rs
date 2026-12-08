//! Keeps the signed-in account in the platform credential store (macOS Keychain,
//! Linux Secret Service, Windows Credential Manager) or in
//! `~/.ipatool/credentials.json`, a plain-text file created with `0600`
//! permissions on Unix.
//!
//! The password is stored too, so an expired session can be renewed without
//! a prompt.
//!
//! `IPATOOL_CREDENTIAL_STORE` picks the store:
//! - `auto` (default): the native store. While it fails, the file is used
//!   instead.
//! - `file`: only the file.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::IpaError;
use crate::fs_util::data_dir;
use crate::model::account::Account;

const SERVICE_NAME: &str = "ipatool-rs";
const ACCOUNT_KEY: &str = "account";
const CREDENTIALS_FILE_NAME: &str = "credentials.json";
const STORE_MODE_ENV: &str = "IPATOOL_CREDENTIAL_STORE";

/// Where [`store_account`] saved the credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreLocation {
    Native,
    File(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreMode {
    Auto,
    File,
}

impl StoreMode {
    fn from_env() -> Result<Self, IpaError> {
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

/// The native credential store, which holds one entry.
trait NativeStore {
    fn store(&self, secret: &str) -> Result<(), String>;
    fn load(&self) -> Result<Option<String>, String>;
    fn delete(&self) -> Result<(), String>;
}

struct PlatformStore;

impl NativeStore for PlatformStore {
    fn store(&self, secret: &str) -> Result<(), String> {
        native::store(secret)
    }

    fn load(&self) -> Result<Option<String>, String> {
        native::load()
    }

    fn delete(&self) -> Result<(), String> {
        native::delete()
    }
}

pub fn store_account(account: &Account) -> Result<StoreLocation, IpaError> {
    store_account_with(
        &PlatformStore,
        StoreMode::from_env()?,
        &credentials_file(),
        account,
    )
}

pub fn load_account() -> Result<Option<Account>, IpaError> {
    load_account_with(&PlatformStore, StoreMode::from_env()?, &credentials_file())
}

pub fn delete_account() -> Result<(), IpaError> {
    delete_account_with(&PlatformStore, StoreMode::from_env()?, &credentials_file())
}

fn store_account_with(
    native: &dyn NativeStore,
    mode: StoreMode,
    file: &Path,
    account: &Account,
) -> Result<StoreLocation, IpaError> {
    let json = serde_json::to_string(account)
        .map_err(|e| IpaError::Other(format!("failed to serialize account: {e}")))?;

    let mut native_err = None;
    if mode == StoreMode::Auto {
        match native.store(&json) {
            Ok(()) => {
                // A file left by an earlier fallback would otherwise come back
                // whenever the native store fails.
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

fn load_account_with(
    native: &dyn NativeStore,
    mode: StoreMode,
    file: &Path,
) -> Result<Option<Account>, IpaError> {
    let mut native_err = None;
    if mode == StoreMode::Auto {
        match native.load() {
            Ok(Some(raw)) => return from_json(&raw).map(Some),
            Ok(None) => {}
            Err(err) => native_err = Some(err),
        }
    }

    match (read_file(file)?, native_err) {
        (Some(raw), _) => from_json(&raw).map(Some),
        // Reported rather than treated as signed out: the account may still be
        // in a keyring that is only locked.
        (None, Some(err)) => Err(IpaError::Credential(format!(
            "native credential store failed ({err}); unlock it, or run `ipatool auth login` \
             to save the credentials to {}",
            file.display()
        ))),
        (None, None) => Ok(None),
    }
}

fn delete_account_with(
    native: &dyn NativeStore,
    mode: StoreMode,
    file: &Path,
) -> Result<(), IpaError> {
    if mode == StoreMode::Auto
        && let Err(err) = native.delete()
    {
        tracing::warn!("native credential store failed ({err})");
    }
    remove_file(file)
}

fn from_json(raw: &str) -> Result<Account, IpaError> {
    serde_json::from_str(raw)
        .map_err(|e| IpaError::Other(format!("failed to parse stored account: {e}")))
}

fn credentials_file() -> PathBuf {
    data_dir().join(CREDENTIALS_FILE_NAME)
}

/// Writes the file, created with `0600` permissions on Unix.
fn write_file(path: &Path, contents: &str) -> Result<(), IpaError> {
    let write = || -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(path)?.write_all(contents.as_bytes())
    };
    write().map_err(|e| {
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

    use super::{ACCOUNT_KEY, SERVICE_NAME};

    const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

    pub fn store(secret: &str) -> Result<(), String> {
        store_in(&default_keychain()?, secret)
    }

    pub fn load() -> Result<Option<String>, String> {
        load_from(&default_keychain()?)
    }

    pub fn delete() -> Result<(), String> {
        delete_from(&default_keychain()?)
    }

    fn default_keychain() -> Result<SecKeychain, String> {
        SecKeychain::default().map_err(|e| failure("open the default keychain", e))
    }

    /// Replaces the entry instead of updating it: updating an entry another
    /// `ipatool` build created asks for keychain access, deleting it does not.
    pub(super) fn store_in(keychain: &SecKeychain, secret: &str) -> Result<(), String> {
        delete_from(keychain)?;
        keychain
            .add_generic_password(SERVICE_NAME, ACCOUNT_KEY, secret.as_bytes())
            .map_err(|e| failure("add keychain entry", e))
    }

    pub(super) fn load_from(keychain: &SecKeychain) -> Result<Option<String>, String> {
        match find_generic_password(
            Some(std::slice::from_ref(keychain)),
            SERVICE_NAME,
            ACCOUNT_KEY,
        ) {
            Ok((password, _)) => String::from_utf8(password.to_vec())
                .map(Some)
                .map_err(|e| format!("keychain entry is not UTF-8: {e}")),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(failure("read keychain entry", e)),
        }
    }

    pub(super) fn delete_from(keychain: &SecKeychain) -> Result<(), String> {
        let result = ItemSearchOptions::new()
            .keychains(std::slice::from_ref(keychain))
            .class(ItemClass::generic_password())
            .service(SERVICE_NAME)
            .account(ACCOUNT_KEY)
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

#[cfg(any(target_os = "linux", windows))]
mod native {
    use super::{ACCOUNT_KEY, SERVICE_NAME};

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

    fn entry() -> Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE_NAME, ACCOUNT_KEY).map_err(|e| e.to_string())
    }

    pub fn store(secret: &str) -> Result<(), String> {
        let secret = secret.to_owned();
        run(move || entry()?.set_password(&secret).map_err(|e| e.to_string()))
    }

    pub fn load() -> Result<Option<String>, String> {
        run(|| match entry()?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        })
    }

    pub fn delete() -> Result<(), String> {
        run(|| match entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        })
    }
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

        fn cred_file(&self) -> PathBuf {
            self.0.join(".ipatool").join(CREDENTIALS_FILE_NAME)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Default)]
    struct MockNative {
        value: Mutex<Option<String>>,
        failing: bool,
    }

    impl MockNative {
        fn holding(account: &Account) -> Self {
            Self {
                value: Mutex::new(Some(to_json(account))),
                failing: false,
            }
        }

        fn failing() -> Self {
            Self {
                failing: true,
                ..Self::default()
            }
        }

        fn value(&self) -> Option<String> {
            self.value.lock().unwrap().clone()
        }

        fn check(&self) -> Result<(), String> {
            if self.failing {
                Err("keyring is locked".to_string())
            } else {
                Ok(())
            }
        }
    }

    impl NativeStore for MockNative {
        fn store(&self, secret: &str) -> Result<(), String> {
            self.check()?;
            *self.value.lock().unwrap() = Some(secret.to_string());
            Ok(())
        }

        fn load(&self) -> Result<Option<String>, String> {
            self.check()?;
            Ok(self.value())
        }

        fn delete(&self) -> Result<(), String> {
            self.check()?;
            *self.value.lock().unwrap() = None;
            Ok(())
        }
    }

    fn name_of(account: Option<Account>) -> Option<String> {
        account.map(|account| account.name)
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
    fn auto_uses_the_native_store_and_removes_an_older_file() {
        let dir = TempDir::new();
        let path = dir.cred_file();
        let native = MockNative::default();

        store_account_with(&native, StoreMode::File, &path, &sample_account("Old")).unwrap();
        assert!(path.exists());

        let location =
            store_account_with(&native, StoreMode::Auto, &path, &sample_account("New")).unwrap();
        assert_eq!(location, StoreLocation::Native);
        assert!(!path.exists());
        assert_eq!(
            name_of(load_account_with(&native, StoreMode::Auto, &path).unwrap()),
            Some("New".to_string())
        );
    }

    #[test]
    fn auto_load_prefers_the_native_entry_over_the_file() {
        let dir = TempDir::new();
        let path = dir.cred_file();
        let native = MockNative::holding(&sample_account("Native"));
        write_file(&path, &to_json(&sample_account("File"))).unwrap();

        assert_eq!(
            name_of(load_account_with(&native, StoreMode::Auto, &path).unwrap()),
            Some("Native".to_string())
        );
    }

    #[test]
    fn auto_falls_back_to_the_file_while_native_fails() {
        let dir = TempDir::new();
        let path = dir.cred_file();
        let native = MockNative::failing();
        let account = sample_account("Fallback");

        let location = store_account_with(&native, StoreMode::Auto, &path, &account).unwrap();
        assert_eq!(location, StoreLocation::File(path.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // The password is kept so an expired session can be renewed unattended.
        let loaded = load_account_with(&native, StoreMode::Auto, &path)
            .unwrap()
            .unwrap();
        assert_eq!(to_json(&loaded), to_json(&account));

        delete_account_with(&native, StoreMode::Auto, &path).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn auto_load_reports_a_native_failure_when_there_is_no_file() {
        let dir = TempDir::new();
        let path = dir.cred_file();

        let err = load_account_with(&MockNative::failing(), StoreMode::Auto, &path).unwrap_err();
        assert!(err.to_string().contains("keyring is locked"));
        assert!(
            load_account_with(&MockNative::default(), StoreMode::Auto, &path)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn file_mode_leaves_the_native_store_alone() {
        let dir = TempDir::new();
        let path = dir.cred_file();
        let native = MockNative::holding(&sample_account("Native"));
        let before = native.value();

        let location =
            store_account_with(&native, StoreMode::File, &path, &sample_account("File")).unwrap();
        assert_eq!(location, StoreLocation::File(path.clone()));
        assert_eq!(
            name_of(load_account_with(&native, StoreMode::File, &path).unwrap()),
            Some("File".to_string())
        );
        delete_account_with(&native, StoreMode::File, &path).unwrap();
        assert!(!path.exists());
        assert_eq!(native.value(), before);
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

        let first = to_json(&sample_account("中文账号"));
        native::store_in(&keychain, &first).unwrap();
        assert_eq!(native::load_from(&keychain).unwrap(), Some(first));

        let mut large = sample_account("Large");
        large.password_token = "T".repeat(6000);
        let large = to_json(&large);
        native::store_in(&keychain, &large).unwrap();
        assert_eq!(native::load_from(&keychain).unwrap(), Some(large));

        native::delete_from(&keychain).unwrap();
        assert_eq!(native::load_from(&keychain).unwrap(), None);
        native::delete_from(&keychain).unwrap();

        let _ = std::process::Command::new("/usr/bin/security")
            .arg("delete-keychain")
            .arg(&path)
            .output();
    }
}
