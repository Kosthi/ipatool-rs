//! Keeps the signed-in account in the platform credential store (macOS Keychain,
//! Linux Secret Service, Windows Credential Manager) or in
//! `~/.ipatool/credentials.json`, encrypted with a passphrase.
//!
//! `IPATOOL_CREDENTIAL_STORE` picks the store:
//! - `auto` (default): the native store. While it fails, the encrypted file
//!   is used instead, and a failing native store counts as empty.
//! - `file`: only the encrypted file.
//! - `keyring`: only the native store.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};

use crate::error::IpaError;
use crate::fs_util::{data_dir, ensure_restricted_dir, unique_temp_path};
use crate::model::account::Account;

const SERVICE_NAME: &str = "ipatool-rs";
const ACCOUNT_KEY: &str = "account";
const CREDENTIALS_FILE_NAME: &str = "credentials.json";
const STORE_MODE_ENV: &str = "IPATOOL_CREDENTIAL_STORE";

/// Format of `credentials.json`. It fixes the algorithms and [`KDF_COST`], so
/// changing either needs a new format.
const FILE_FORMAT: &str = "argon2id-xchacha20poly1305-v1";

/// Argon2id memory (KiB), passes and lanes: 64 MiB and 3 passes, the second
/// option RFC 9106 recommends.
#[cfg(not(test))]
const KDF_COST: (u32, u32, u32) = (64 * 1024, 3, 1);
#[cfg(test)]
const KDF_COST: (u32, u32, u32) = (8, 1, 1);

type PassphraseProvider = Box<dyn Fn() -> Result<String, IpaError> + Send + Sync>;

static PASSPHRASE_PROVIDER: Mutex<Option<PassphraseProvider>> = Mutex::new(None);
static PASSPHRASE: Mutex<Option<String>> = Mutex::new(None);
/// Set once a native store operation in this process has failed.
static NATIVE_FAILED: AtomicBool = AtomicBool::new(false);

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
        match raw.to_string_lossy().trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Self::Auto),
            "file" => Ok(Self::File),
            "keyring" | "native" => Ok(Self::Keyring),
            other => Err(IpaError::Credential(format!(
                "invalid {STORE_MODE_ENV} value '{other}' (expected 'auto', 'file', or 'keyring')"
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

fn note_failure<T>(result: Result<T, String>) -> Result<T, String> {
    if result.is_err() {
        NATIVE_FAILED.store(true, Ordering::Relaxed);
    }
    result
}

impl NativeStore for PlatformStore {
    fn store(&self, secret: &str) -> Result<(), String> {
        note_failure(native::store(secret))
    }

    fn load(&self) -> Result<Option<String>, String> {
        note_failure(native::load())
    }

    fn delete(&self) -> Result<(), String> {
        note_failure(native::delete())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Registers how to get the passphrase for `~/.ipatool/credentials.json`, such as
/// a command-line flag or a terminal prompt. It is called the first time the file
/// is read or written, and not again once it has returned a passphrase.
pub fn set_passphrase_provider(
    provider: impl Fn() -> Result<String, IpaError> + Send + Sync + 'static,
) {
    *lock(&PASSPHRASE_PROVIDER) = Some(Box::new(provider));
}

/// Gets the passphrase now if credentials go to the encrypted file: always in
/// `file` mode, and in `auto` mode once the native store has failed in this
/// process. Lets an interactive caller prompt before it takes over the terminal.
pub fn unlock_file_store() -> Result<(), IpaError> {
    let needed = match StoreMode::from_env()? {
        StoreMode::File => true,
        StoreMode::Auto => NATIVE_FAILED.load(Ordering::Relaxed),
        StoreMode::Keyring => false,
    };
    if needed {
        file_passphrase()?;
    }
    Ok(())
}

fn file_passphrase() -> Result<String, IpaError> {
    let mut cached = lock(&PASSPHRASE);
    if let Some(passphrase) = cached.as_ref() {
        return Ok(passphrase.clone());
    }
    let guard = lock(&PASSPHRASE_PROVIDER);
    let Some(provider) = guard.as_ref() else {
        return Err(IpaError::Credential(
            "the credentials file needs a passphrase, but none was provided".to_string(),
        ));
    };
    let passphrase = provider()?;
    if passphrase.is_empty() {
        return Err(IpaError::Credential(
            "the credentials file passphrase must not be empty".to_string(),
        ));
    }
    *cached = Some(passphrase.clone());
    Ok(passphrase)
}

/// Checks `IPATOOL_CREDENTIAL_STORE` (and, in `file` mode, that the home directory
/// resolves) before interactive flows such as a two-factor login.
pub fn validate_store_config() -> Result<(), IpaError> {
    if StoreMode::from_env()? == StoreMode::File {
        default_credentials_file()?;
    }
    Ok(())
}

pub fn store_account(account: &Account) -> Result<StoreLocation, IpaError> {
    store_account_with(
        &PlatformStore,
        StoreMode::from_env()?,
        default_credentials_file(),
        account,
    )
}

pub fn load_account() -> Result<Option<Account>, IpaError> {
    load_account_with(
        &PlatformStore,
        StoreMode::from_env()?,
        default_credentials_file(),
    )
}

pub fn delete_account() -> Result<(), IpaError> {
    delete_account_with(
        &PlatformStore,
        StoreMode::from_env()?,
        default_credentials_file(),
    )
}

fn store_account_with(
    native: &dyn NativeStore,
    mode: StoreMode,
    file: Result<PathBuf, IpaError>,
    account: &Account,
) -> Result<StoreLocation, IpaError> {
    let native_err = match mode {
        StoreMode::File => None,
        StoreMode::Auto | StoreMode::Keyring => match native.store(&to_json(account)?) {
            Ok(()) => {
                // A file left by an earlier fallback would otherwise come back
                // whenever the native store fails.
                if mode == StoreMode::Auto
                    && let Ok(path) = &file
                    && let Err(err) = remove_file(path)
                {
                    tracing::warn!("{err}");
                }
                return Ok(StoreLocation::Native);
            }
            Err(err) if mode == StoreMode::Keyring => return Err(IpaError::Credential(err)),
            Err(err) => {
                tracing::warn!(
                    "native credential store failed ({err}); using the encrypted credentials file"
                );
                Some(err)
            }
        },
    };

    let saved = file.and_then(|path| {
        write_file(&path, &seal(account, &file_passphrase()?)?)?;
        Ok(path)
    });
    match (saved, native_err) {
        (Ok(path), _) => Ok(StoreLocation::File(path)),
        (Err(err), None) => Err(err),
        (Err(err), Some(native_err)) => Err(IpaError::Credential(format!(
            "native credential store failed ({native_err}), and so did the credentials file ({err})"
        ))),
    }
}

fn load_account_with(
    native: &dyn NativeStore,
    mode: StoreMode,
    file: Result<PathBuf, IpaError>,
) -> Result<Option<Account>, IpaError> {
    if mode != StoreMode::File {
        match native.load() {
            Ok(Some(raw)) => return from_json(raw.as_bytes()).map(Some),
            Ok(None) if mode == StoreMode::Keyring => return Ok(None),
            Ok(None) => {}
            Err(err) if mode == StoreMode::Keyring => return Err(IpaError::Credential(err)),
            Err(err) => tracing::debug!("native credential store failed ({err})"),
        }
    }
    match read_file(&file?)? {
        Some(raw) => open(&raw, &file_passphrase()?).map(Some),
        None => Ok(None),
    }
}

fn delete_account_with(
    native: &dyn NativeStore,
    mode: StoreMode,
    file: Result<PathBuf, IpaError>,
) -> Result<(), IpaError> {
    if mode != StoreMode::File
        && let Err(err) = native.delete()
    {
        if mode == StoreMode::Keyring {
            return Err(IpaError::Credential(err));
        }
        tracing::warn!("native credential store failed ({err})");
    }
    if mode != StoreMode::Keyring {
        remove_file(&file?)?;
    }
    Ok(())
}

fn to_json(account: &Account) -> Result<String, IpaError> {
    serde_json::to_string(account)
        .map_err(|e| IpaError::Other(format!("failed to serialize account: {e}")))
}

fn from_json(raw: &[u8]) -> Result<Account, IpaError> {
    serde_json::from_slice(raw)
        .map_err(|e| IpaError::Other(format!("failed to parse stored account: {e}")))
}

fn default_credentials_file() -> Result<PathBuf, IpaError> {
    Ok(data_dir()?.join(CREDENTIALS_FILE_NAME))
}

/// Writes through a temporary file, so a crash never leaves a truncated file,
/// with `0600` permissions on Unix.
fn write_file(path: &Path, contents: &str) -> Result<(), IpaError> {
    let fail = |e: std::io::Error| {
        IpaError::Credential(format!(
            "failed to write credentials file {}: {e}",
            path.display()
        ))
    };
    if let Some(parent) = path.parent() {
        ensure_restricted_dir(parent).map_err(fail)?;
    }
    let temp = unique_temp_path(path);
    let result = (|| -> std::io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(fail)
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

/// The contents of `credentials.json`.
#[derive(Serialize, Deserialize)]
struct SealedFile {
    format: String,
    salt: String,
    nonce: String,
    ciphertext: String,
}

fn seal(account: &Account, passphrase: &str) -> Result<String, IpaError> {
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 24];
    getrandom::fill(&mut salt)
        .and_then(|()| getrandom::fill(&mut nonce))
        .map_err(|e| IpaError::Credential(format!("failed to generate random bytes: {e}")))?;
    let ciphertext = file_cipher(passphrase, &salt)?
        .encrypt(XNonce::from_slice(&nonce), to_json(account)?.as_bytes())
        .map_err(|_| IpaError::Credential("failed to encrypt credentials".to_string()))?;
    let sealed = SealedFile {
        format: FILE_FORMAT.to_string(),
        salt: BASE64.encode(salt),
        nonce: BASE64.encode(nonce),
        ciphertext: BASE64.encode(ciphertext),
    };
    serde_json::to_string(&sealed)
        .map_err(|e| IpaError::Other(format!("failed to serialize credentials: {e}")))
}

fn open(raw: &str, passphrase: &str) -> Result<Account, IpaError> {
    let damaged = || {
        IpaError::Credential(
            "the credentials file is damaged (run `ipatool auth login` to replace it)".to_string(),
        )
    };
    let sealed: SealedFile = serde_json::from_str(raw).map_err(|_| damaged())?;
    if sealed.format != FILE_FORMAT {
        return Err(IpaError::Credential(format!(
            "unsupported credentials file format '{}'",
            sealed.format
        )));
    }
    let salt = BASE64.decode(&sealed.salt).map_err(|_| damaged())?;
    let nonce = BASE64
        .decode(&sealed.nonce)
        .ok()
        .filter(|nonce| nonce.len() == 24)
        .ok_or_else(damaged)?;
    let ciphertext = BASE64.decode(&sealed.ciphertext).map_err(|_| damaged())?;
    let plaintext = file_cipher(passphrase, &salt)?
        .decrypt(XNonce::from_slice(&nonce), ciphertext.as_slice())
        .map_err(|_| {
            IpaError::Credential(
                "could not decrypt the credentials file: wrong passphrase? (run `ipatool auth \
                 login` to replace it)"
                    .to_string(),
            )
        })?;
    from_json(&plaintext)
}

fn file_cipher(passphrase: &str, salt: &[u8]) -> Result<XChaCha20Poly1305, IpaError> {
    let (m_cost, t_cost, p_cost) = KDF_COST;
    let mut key = [0u8; 32];
    argon2::Params::new(m_cost, t_cost, p_cost, Some(key.len()))
        .and_then(|params| {
            argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
                .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        })
        .map_err(|e| IpaError::Credential(format!("failed to derive the credentials key: {e}")))?;
    Ok(XChaCha20Poly1305::new(Key::from_slice(&key)))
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

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod native {
    const UNSUPPORTED: &str = "no native credential store on this platform";

    pub fn store(_secret: &str) -> Result<(), String> {
        Err(UNSUPPORTED.to_string())
    }

    pub fn load() -> Result<Option<String>, String> {
        Err(UNSUPPORTED.to_string())
    }

    pub fn delete() -> Result<(), String> {
        Err(UNSUPPORTED.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;

    use super::*;

    const TEST_PASSPHRASE: &str = "correct horse battery staple";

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

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            set_passphrase_provider(|| Ok(TEST_PASSPHRASE.to_string()));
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
        error: Mutex<Option<String>>,
    }

    impl MockNative {
        fn holding(account: &Account) -> Self {
            let native = Self::default();
            *native.value.lock().unwrap() = Some(to_json(account).unwrap());
            native
        }

        fn failing() -> Self {
            let native = Self::default();
            native.set_failing(true);
            native
        }

        fn set_failing(&self, failing: bool) {
            *self.error.lock().unwrap() = failing.then(|| "keyring is locked".to_string());
        }

        fn value(&self) -> Option<String> {
            self.value.lock().unwrap().clone()
        }

        fn check(&self) -> Result<(), String> {
            self.error.lock().unwrap().clone().map_or(Ok(()), Err)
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
        assert_eq!(
            StoreMode::parse_env_value(Some(OsString::from("keyring"))).unwrap(),
            StoreMode::Keyring
        );
        let err = StoreMode::parse_env_value(Some(OsString::from("keychain"))).unwrap_err();
        assert!(err.to_string().contains("invalid IPATOOL_CREDENTIAL_STORE"));
    }

    #[test]
    fn auto_uses_the_native_store_and_removes_an_older_file() {
        let dir = TempDir::new();
        let path = dir.cred_file();
        let native = MockNative::default();

        store_account_with(
            &native,
            StoreMode::File,
            Ok(path.clone()),
            &sample_account("Old"),
        )
        .unwrap();
        assert!(path.exists());

        let location = store_account_with(
            &native,
            StoreMode::Auto,
            Ok(path.clone()),
            &sample_account("New"),
        )
        .unwrap();
        assert_eq!(location, StoreLocation::Native);
        assert!(!path.exists());
        assert_eq!(
            name_of(load_account_with(&native, StoreMode::Auto, Ok(path)).unwrap()),
            Some("New".to_string())
        );
    }

    #[test]
    fn auto_load_prefers_the_native_entry_over_the_file() {
        let dir = TempDir::new();
        let path = dir.cred_file();
        let native = MockNative::holding(&sample_account("Native"));
        write_file(
            &path,
            &seal(&sample_account("File"), TEST_PASSPHRASE).unwrap(),
        )
        .unwrap();

        assert_eq!(
            name_of(load_account_with(&native, StoreMode::Auto, Ok(path)).unwrap()),
            Some("Native".to_string())
        );
    }

    #[test]
    fn auto_falls_back_to_the_encrypted_file_while_native_fails() {
        let dir = TempDir::new();
        let path = dir.cred_file();
        let native = MockNative::failing();
        let account = sample_account("Fallback");

        let location =
            store_account_with(&native, StoreMode::Auto, Ok(path.clone()), &account).unwrap();
        assert_eq!(location, StoreLocation::File(path.clone()));

        let raw = std::fs::read_to_string(&path).unwrap();
        for secret in [
            account.email.as_str(),
            account.password_token.as_str(),
            account.password.as_deref().unwrap(),
        ] {
            assert!(
                !raw.contains(secret),
                "{secret} must not be stored in clear"
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let loaded = load_account_with(&native, StoreMode::Auto, Ok(path.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(to_json(&loaded).unwrap(), to_json(&account).unwrap());
        delete_account_with(&native, StoreMode::Auto, Ok(path.clone())).unwrap();
        assert!(!path.exists());
        assert!(
            load_account_with(&native, StoreMode::Auto, Ok(path))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn keyring_mode_reports_native_failures_and_never_writes_the_file() {
        let dir = TempDir::new();
        let path = dir.cred_file();
        let native = MockNative::failing();

        let err = store_account_with(
            &native,
            StoreMode::Keyring,
            Ok(path.clone()),
            &sample_account("A"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("keyring is locked"));
        assert!(!path.exists());
        assert!(load_account_with(&native, StoreMode::Keyring, Ok(path.clone())).is_err());
        assert!(delete_account_with(&native, StoreMode::Keyring, Ok(path)).is_err());
    }

    #[test]
    fn file_mode_leaves_the_native_store_alone() {
        let dir = TempDir::new();
        let path = dir.cred_file();
        let native = MockNative::holding(&sample_account("Native"));
        let before = native.value();

        let location = store_account_with(
            &native,
            StoreMode::File,
            Ok(path.clone()),
            &sample_account("File"),
        )
        .unwrap();
        assert_eq!(location, StoreLocation::File(path.clone()));
        assert_eq!(
            name_of(load_account_with(&native, StoreMode::File, Ok(path.clone())).unwrap()),
            Some("File".to_string())
        );
        delete_account_with(&native, StoreMode::File, Ok(path.clone())).unwrap();
        assert!(!path.exists());
        assert_eq!(native.value(), before);
    }

    #[test]
    fn sealed_file_opens_only_with_its_passphrase_and_unmodified() {
        let account = sample_account("Sealed");
        let raw = seal(&account, "right").unwrap();
        assert_eq!(
            to_json(&open(&raw, "right").unwrap()).unwrap(),
            to_json(&account).unwrap()
        );

        let err = open(&raw, "wrong").unwrap_err();
        assert!(err.to_string().contains("wrong passphrase"));

        let mut sealed: SealedFile = serde_json::from_str(&raw).unwrap();
        let mut ciphertext = BASE64.decode(&sealed.ciphertext).unwrap();
        ciphertext[0] ^= 1;
        sealed.ciphertext = BASE64.encode(ciphertext);
        assert!(open(&serde_json::to_string(&sealed).unwrap(), "right").is_err());

        sealed.nonce = BASE64.encode([0u8; 3]);
        assert!(
            open(&serde_json::to_string(&sealed).unwrap(), "right")
                .unwrap_err()
                .to_string()
                .contains("damaged")
        );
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

        let first = to_json(&sample_account("中文账号")).unwrap();
        native::store_in(&keychain, &first).unwrap();
        assert_eq!(native::load_from(&keychain).unwrap(), Some(first));

        let mut large = sample_account("Large");
        large.password_token = "T".repeat(6000);
        let large = to_json(&large).unwrap();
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
