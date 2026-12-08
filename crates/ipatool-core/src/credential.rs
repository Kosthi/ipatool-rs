use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(any(target_os = "linux", test))]
use std::time::Duration;

use crate::error::IpaError;
use crate::model::account::Account;

const SERVICE_NAME: &str = "ipatool-rs";
const ACCOUNT_KEY: &str = "account";
const CREDENTIALS_FILE_NAME: &str = "credentials.json";
const STORE_MODE_ENV: &str = "IPATOOL_CREDENTIAL_STORE";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreMode {
    /// Prefer the platform native credential store; fall back to `credentials.json`
    /// when the native store is unavailable or refuses write access.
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
    /// Linux without D-Bus / Secret Service, WSL without a default collection, or
    /// an unsupported OS).
    Unavailable(String),
    /// The native credential store exists, but the operation failed (e.g. Keychain
    /// or keyring locked, prompt denied or timed out, payload too large, or OS/D-Bus
    /// error).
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
}

/// Validates `IPATOOL_CREDENTIAL_STORE` without accessing the underlying store.
pub fn validate_store_config() -> Result<(), IpaError> {
    StoreMode::from_env().map(|_| ())
}

pub fn store_account(account: &Account) -> Result<(), IpaError> {
    let mode = StoreMode::from_env()?;
    let file_path = default_credentials_file();
    store_account_with(&PlatformBackend, mode, &file_path, account)
}

pub fn load_account() -> Result<Option<Account>, IpaError> {
    let mode = StoreMode::from_env()?;
    let file_path = default_credentials_file();
    load_account_with(&PlatformBackend, mode, &file_path)
}

pub fn delete_account() -> Result<(), IpaError> {
    let mode = StoreMode::from_env()?;
    let file_path = default_credentials_file();
    delete_account_with(&PlatformBackend, mode, &file_path)
}

fn store_account_with(
    backend: &dyn NativeBackend,
    mode: StoreMode,
    file_path: &Path,
    account: &Account,
) -> Result<(), IpaError> {
    let json = serde_json::to_string(account)
        .map_err(|e| IpaError::Other(format!("failed to serialize account: {e}")))?;

    match mode {
        StoreMode::File => store_to_file(file_path, &json),
        StoreMode::Keyring => backend
            .store(SERVICE_NAME, ACCOUNT_KEY, &json)
            .map_err(|e| IpaError::Credential(e.into_message())),
        StoreMode::Auto => match backend.store(SERVICE_NAME, ACCOUNT_KEY, &json) {
            Ok(()) => {
                delete_file(file_path)?;
                Ok(())
            }
            Err(err) => {
                tracing::warn!(
                    "native credential store unavailable ({err}); falling back to {}",
                    file_path.display()
                );
                store_to_file(file_path, &json)?;
                // Best-effort removal of any older native entry (e.g. when Windows
                // rejects a >1280 UTF-16 credential blob while an older smaller blob
                // still exists in Credential Manager).
                if let Err(del_err) = backend.delete(SERVICE_NAME, ACCOUNT_KEY) {
                    tracing::debug!(
                        "unable to clear stale native credential after file fallback: {del_err}"
                    );
                }
                Ok(())
            }
        },
    }
}

fn load_account_with(
    backend: &dyn NativeBackend,
    mode: StoreMode,
    file_path: &Path,
) -> Result<Option<Account>, IpaError> {
    let json = match mode {
        StoreMode::File => load_from_file(file_path)?,
        StoreMode::Keyring => backend
            .load(SERVICE_NAME, ACCOUNT_KEY)
            .map_err(|e| IpaError::Credential(e.into_message()))?,
        StoreMode::Auto => {
            // Every successful `Auto` native write removes `credentials.json`, so an
            // existing fallback file holds a newer write that could not be persisted
            // natively (and may have been unable to delete a locked native entry).
            if let Some(file_secret) = load_from_file(file_path)? {
                Some(file_secret)
            } else {
                match backend.load(SERVICE_NAME, ACCOUNT_KEY) {
                    Ok(secret) => secret,
                    Err(NativeError::Unavailable(err)) => {
                        tracing::debug!("native credential store unavailable ({err})");
                        None
                    }
                    Err(NativeError::Failed(err)) => {
                        return Err(IpaError::Credential(err));
                    }
                }
            }
        }
    };

    match json {
        Some(raw) => {
            let account: Account = serde_json::from_str(&raw)
                .map_err(|e| IpaError::Other(format!("failed to parse stored account: {e}")))?;
            Ok(Some(account))
        }
        None => Ok(None),
    }
}

fn delete_account_with(
    backend: &dyn NativeBackend,
    mode: StoreMode,
    file_path: &Path,
) -> Result<(), IpaError> {
    match mode {
        StoreMode::File => delete_file(file_path),
        StoreMode::Keyring => backend
            .delete(SERVICE_NAME, ACCOUNT_KEY)
            .map_err(|e| IpaError::Credential(e.into_message())),
        StoreMode::Auto => {
            let native_result = backend.delete(SERVICE_NAME, ACCOUNT_KEY);
            let file_result = delete_file(file_path);

            file_result?;
            match native_result {
                Ok(()) => Ok(()),
                Err(NativeError::Unavailable(err)) => {
                    tracing::debug!("native credential delete skipped (store unavailable): {err}");
                    Ok(())
                }
                Err(NativeError::Failed(err)) => Err(IpaError::Credential(err)),
            }
        }
    }
}

fn default_credentials_file() -> PathBuf {
    default_data_dir().join(CREDENTIALS_FILE_NAME)
}

fn default_data_dir() -> PathBuf {
    home_dir_from_env(
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
        std::env::var_os("HOMEDRIVE"),
        std::env::var_os("HOMEPATH"),
    )
    .or_else(std::env::home_dir)
    .unwrap_or_else(|| PathBuf::from("."))
    .join(".ipatool")
}

fn home_dir_from_env(
    home: Option<OsString>,
    userprofile: Option<OsString>,
    homedrive: Option<OsString>,
    homepath: Option<OsString>,
) -> Option<PathBuf> {
    let non_empty = |val: Option<OsString>| val.filter(|s| !s.is_empty()).map(PathBuf::from);

    if let Some(p) = non_empty(home) {
        return Some(p);
    }
    if let Some(p) = non_empty(userprofile) {
        return Some(p);
    }
    if let (Some(drive), Some(path)) = (
        homedrive.filter(|s| !s.is_empty()),
        homepath.filter(|s| !s.is_empty()),
    ) {
        let mut combined = drive;
        combined.push(path);
        return Some(PathBuf::from(combined));
    }
    None
}

fn unique_temp_path(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{}.{seq}.partial", std::process::id()));
    PathBuf::from(name)
}

fn store_to_file(path: &Path, json: &str) -> Result<(), IpaError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_restricted_dir_all(parent)?;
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
        return Err(IpaError::Io(e));
    }

    Ok(())
}

fn create_restricted_dir_all(dir: &Path) -> Result<(), std::io::Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

fn load_from_file(path: &Path) -> Result<Option<String>, IpaError> {
    match std::fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(IpaError::Io(e)),
    }
}

fn delete_file(path: &Path) -> Result<(), IpaError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(IpaError::Io(e)),
    }
}

#[cfg(any(target_os = "macos", test))]
fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(any(target_os = "macos", test))]
fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(pairs.len());
    for &[hi, lo] in pairs {
        let hi = (hi as char).to_digit(16)?;
        let lo = (lo as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

/// Decodes stdout produced by `/usr/bin/security find-generic-password -w`.
///
/// Apple's `security` tool prints raw ASCII when every byte is printable ASCII,
/// and prints hex-encoded bytes when the secret contains non-ASCII UTF-8 or
/// control characters.
#[cfg(any(target_os = "macos", test))]
fn decode_security_secret(stdout: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(stdout)
        .map_err(|e| format!("keychain output is not valid UTF-8: {e}"))?;
    let trimmed = text.trim_end_matches(['\r', '\n']);

    if trimmed.starts_with('{') {
        return Ok(trimmed.to_string());
    }

    if let Some(bytes) = decode_hex(trimmed) {
        return String::from_utf8(bytes)
            .map_err(|e| format!("hex-decoded keychain secret is not valid UTF-8: {e}"));
    }

    Ok(trimmed.to_string())
}

#[cfg(any(target_os = "linux", test))]
const LINUX_HEADLESS_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(any(target_os = "linux", test))]
const LINUX_GUI_TIMEOUT: Duration = Duration::from_secs(15);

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

#[cfg(any(target_os = "linux", test))]
fn run_with_timeout<T, F>(timeout: Duration, f: F) -> Result<T, NativeError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, NativeError> + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(NativeError::Failed(format!(
            "secret service timed out after {}s (keyring may be locked)",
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

#[cfg(target_os = "macos")]
mod native {
    use std::io::Write;
    use std::process::{Command, Output, Stdio};

    use super::{NativeError, decode_security_secret, encode_hex};

    const SECURITY_BIN: &str = "/usr/bin/security";
    /// Marks entries created through `/usr/bin/security` (`apple-tool:` partition)
    /// so legacy entries created via `SecKeychainAddGenericPassword` can be
    /// upgraded automatically after a one-time read.
    const COMMENT_TAG: &str = "security-cli";
    /// `security -i` uses a 4096-byte line buffer internally; larger payloads
    /// are passed directly via `Command::args`.
    const INTERACTIVE_LINE_LIMIT: usize = 3800;
    const EXIT_ITEM_NOT_FOUND: i32 = 44;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum EntryState {
        Missing,
        AppleTool,
        Legacy,
    }

    pub fn store(service: &str, account: &str, secret: &str) -> Result<(), NativeError> {
        match find_entry_state(service, account)? {
            EntryState::Missing | EntryState::AppleTool => {
                // Update in place via `-U` without pre-deleting so a failed write
                // never destroys the existing Keychain entry.
                write_entry(service, account, secret)?;
                let _ = delete_raw(service, &staging_account(account));
                Ok(())
            }
            EntryState::Legacy => replace_legacy_entry(service, account, secret),
        }
    }

    pub fn load(service: &str, account: &str) -> Result<Option<String>, NativeError> {
        match find_entry_state(service, account)? {
            EntryState::Missing => {
                // If an earlier legacy replacement failed after deleting the primary
                // entry, recover seamlessly from the staged entry.
                let staging = staging_account(account);
                if find_entry_state(service, &staging)? == EntryState::Missing {
                    return Ok(None);
                }
                let Some(secret) = read_entry_secret(service, &staging)? else {
                    return Ok(None);
                };
                if write_entry(service, account, &secret).is_ok() {
                    let _ = delete_raw(service, &staging);
                }
                Ok(Some(secret))
            }
            state @ (EntryState::AppleTool | EntryState::Legacy) => {
                let Some(secret) = read_entry_secret(service, account)? else {
                    return Ok(None);
                };
                if state == EntryState::Legacy
                    && let Err(err) = replace_legacy_entry(service, account, &secret)
                {
                    tracing::debug!("skipping legacy keychain entry migration: {err}");
                }
                Ok(Some(secret))
            }
        }
    }

    pub fn delete(service: &str, account: &str) -> Result<(), NativeError> {
        delete_raw(service, account)?;
        let _ = delete_raw(service, &staging_account(account));
        Ok(())
    }

    fn staging_account(account: &str) -> String {
        format!("{account}.staging")
    }

    /// Replaces a legacy (non-`apple-tool:`) entry without ever leaving zero persisted
    /// copies in Keychain:
    /// 1. Write the secret to `<account>.staging` first (verifies Keychain is writable).
    /// 2. Delete the legacy `<account>` entry (`SecKeychainItemDelete` does not read
    ///    secret data, avoiding an extra Keychain ACL prompt).
    /// 3. Write `<account>` under the `apple-tool:` partition and remove `<account>.staging`.
    fn replace_legacy_entry(service: &str, account: &str, secret: &str) -> Result<(), NativeError> {
        let staging = staging_account(account);
        write_entry(service, &staging, secret)?;

        if let Err(err) = delete_raw(service, account) {
            let _ = delete_raw(service, &staging);
            return Err(err);
        }

        write_entry(service, account, secret)?;
        let _ = delete_raw(service, &staging);
        Ok(())
    }

    fn find_entry_state(service: &str, account: &str) -> Result<EntryState, NativeError> {
        // Query attributes without `-w`: this never prompts and works even when the
        // keychain is locked.
        let meta = Command::new(SECURITY_BIN)
            .args(["find-generic-password", "-s", service, "-a", account])
            .output()
            .map_err(|e| NativeError::Failed(format!("invoke {SECURITY_BIN}: {e}")))?;

        if is_not_found(&meta) {
            return Ok(EntryState::Missing);
        }
        if !meta.status.success() {
            return Err(NativeError::Failed(format_security_error(
                "find-generic-password",
                &meta,
            )));
        }

        let meta_stdout = String::from_utf8_lossy(&meta.stdout);
        if meta_stdout.contains(&format!("\"icmt\"<blob>=\"{COMMENT_TAG}\"")) {
            Ok(EntryState::AppleTool)
        } else {
            Ok(EntryState::Legacy)
        }
    }

    fn read_entry_secret(service: &str, account: &str) -> Result<Option<String>, NativeError> {
        let output = Command::new(SECURITY_BIN)
            .args(["find-generic-password", "-s", service, "-a", account, "-w"])
            .output()
            .map_err(|e| NativeError::Failed(format!("invoke {SECURITY_BIN}: {e}")))?;

        if is_not_found(&output) {
            return Ok(None);
        }
        if !output.status.success() {
            return Err(NativeError::Failed(format_security_error(
                "find-generic-password -w",
                &output,
            )));
        }

        decode_security_secret(&output.stdout)
            .map(Some)
            .map_err(NativeError::Failed)
    }

    fn write_entry(service: &str, account: &str, secret: &str) -> Result<(), NativeError> {
        let hex = encode_hex(secret.as_bytes());
        let interactive_line = format!(
            "add-generic-password -U -s {} -a {} -j {} -X {}\n",
            quote_security_arg(service),
            quote_security_arg(account),
            COMMENT_TAG,
            hex
        );

        let output = if interactive_line.len() <= INTERACTIVE_LINE_LIMIT {
            run_security_interactive(&interactive_line)?
        } else {
            Command::new(SECURITY_BIN)
                .args([
                    "add-generic-password",
                    "-U",
                    "-s",
                    service,
                    "-a",
                    account,
                    "-j",
                    COMMENT_TAG,
                    "-X",
                    &hex,
                ])
                .output()
                .map_err(|e| NativeError::Failed(format!("invoke {SECURITY_BIN}: {e}")))?
        };

        if !output.status.success() {
            return Err(NativeError::Failed(format_security_error(
                "add-generic-password",
                &output,
            )));
        }
        Ok(())
    }

    fn delete_raw(service: &str, account: &str) -> Result<(), NativeError> {
        let output = Command::new(SECURITY_BIN)
            .args(["delete-generic-password", "-s", service, "-a", account])
            .output()
            .map_err(|e| NativeError::Failed(format!("invoke {SECURITY_BIN}: {e}")))?;

        if output.status.success() || is_not_found(&output) {
            return Ok(());
        }
        Err(NativeError::Failed(format_security_error(
            "delete-generic-password",
            &output,
        )))
    }

    fn run_security_interactive(command_line: &str) -> Result<Output, NativeError> {
        let mut child = Command::new(SECURITY_BIN)
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| NativeError::Failed(format!("spawn {SECURITY_BIN} -i: {e}")))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(command_line.as_bytes())
                .map_err(|e| NativeError::Failed(format!("write to {SECURITY_BIN} stdin: {e}")))?;
        }

        child
            .wait_with_output()
            .map_err(|e| NativeError::Failed(format!("wait for {SECURITY_BIN}: {e}")))
    }

    fn quote_security_arg(value: &str) -> String {
        let mut quoted = String::with_capacity(value.len() + 2);
        quoted.push('"');
        for ch in value.chars() {
            if ch == '"' || ch == '\\' {
                quoted.push('\\');
            }
            quoted.push(ch);
        }
        quoted.push('"');
        quoted
    }

    fn is_not_found(output: &Output) -> bool {
        output.status.code() == Some(EXIT_ITEM_NOT_FOUND)
            || String::from_utf8_lossy(&output.stderr).contains("could not be found")
    }

    fn format_security_error(op: &str, output: &Output) -> String {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        if detail.is_empty() {
            format!("{op} exited with {}", output.status)
        } else {
            format!("{op}: {detail}")
        }
    }
}

#[cfg(target_os = "linux")]
mod native {
    use std::time::Duration;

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
}

#[cfg(windows)]
mod native {
    use super::NativeError;

    pub fn store(service: &str, account: &str, secret: &str) -> Result<(), NativeError> {
        let entry = keyring::Entry::new(service, account)
            .map_err(|e| NativeError::Failed(e.to_string()))?;
        entry
            .set_password(secret)
            .map_err(|e| NativeError::Failed(e.to_string()))
    }

    pub fn load(service: &str, account: &str) -> Result<Option<String>, NativeError> {
        let entry = keyring::Entry::new(service, account)
            .map_err(|e| NativeError::Failed(e.to_string()))?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(NativeError::Failed(e.to_string())),
        }
    }

    pub fn delete(service: &str, account: &str) -> Result<(), NativeError> {
        let entry = keyring::Entry::new(service, account)
            .map_err(|e| NativeError::Failed(e.to_string()))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(NativeError::Failed(e.to_string())),
        }
    }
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
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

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
        store_error: Mutex<Option<NativeError>>,
        load_error: Mutex<Option<NativeError>>,
        delete_error: Mutex<Option<NativeError>>,
        max_store_bytes: Option<usize>,
    }

    impl MockNative {
        fn unavailable(msg: &str) -> Self {
            let err = NativeError::Unavailable(msg.to_string());
            Self {
                value: Mutex::new(None),
                store_error: Mutex::new(Some(err.clone())),
                load_error: Mutex::new(Some(err.clone())),
                delete_error: Mutex::new(Some(err)),
                max_store_bytes: None,
            }
        }

        fn failing(msg: &str) -> Self {
            let err = NativeError::Failed(msg.to_string());
            Self {
                value: Mutex::new(None),
                store_error: Mutex::new(Some(err.clone())),
                load_error: Mutex::new(Some(err.clone())),
                delete_error: Mutex::new(Some(err)),
                max_store_bytes: None,
            }
        }

        fn with_size_limit(max_store_bytes: usize) -> Self {
            Self {
                max_store_bytes: Some(max_store_bytes),
                ..Self::default()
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
            if let Some(limit) = self.max_store_bytes
                && secret.len() > limit
            {
                return Err(NativeError::Failed(format!(
                    "secret exceeds limit of {limit} bytes"
                )));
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
    fn decodes_ascii_and_hex_security_outputs() {
        let ascii = b"{\"email\":\"a@b.com\"}\n";
        assert_eq!(
            decode_security_secret(ascii).unwrap(),
            "{\"email\":\"a@b.com\"}"
        );

        let utf8_json = "{\"name\":\"中文测试\"}";
        let hex_line = format!("{}\n", encode_hex(utf8_json.as_bytes()));
        assert_eq!(
            decode_security_secret(hex_line.as_bytes()).unwrap(),
            utf8_json
        );
    }

    #[test]
    fn auto_falls_back_to_restricted_file_when_native_is_unavailable() {
        let tmp = TempTestDir::new("fallback");
        let file_path = tmp.cred_file();
        let backend = MockNative::unavailable("no secret service provider or dbus session found");
        let account = sample_account("Gentoo User");

        // Before login on a headless box, load returns Ok(None) ("not logged in").
        assert!(
            load_account_with(&backend, StoreMode::Auto, &file_path)
                .expect("initial load")
                .is_none()
        );

        store_account_with(&backend, StoreMode::Auto, &file_path, &account).expect("store");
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

        let loaded = load_account_with(&backend, StoreMode::Auto, &file_path)
            .expect("load")
            .expect("account present");
        assert_eq!(loaded.email, account.email);
        assert_eq!(loaded.name, account.name);
        assert_eq!(loaded.password, account.password);

        // Revoke must succeed and remove the file when native store does not exist.
        delete_account_with(&backend, StoreMode::Auto, &file_path).expect("delete");
        assert!(!file_path.exists());
        assert!(
            load_account_with(&backend, StoreMode::Auto, &file_path)
                .expect("load after delete")
                .is_none()
        );
    }

    #[test]
    fn auto_fallback_clears_stale_native_entry_when_store_rejects_large_payload() {
        let tmp = TempTestDir::new("size-limit-shadow");
        let file_path = tmp.cred_file();
        let backend = MockNative::with_size_limit(300);

        let old = sample_account("Old Small");
        store_account_with(&backend, StoreMode::Auto, &file_path, &old).expect("store old");
        assert!(backend.value.lock().unwrap().is_some());
        assert!(!file_path.exists());

        let mut fresh = sample_account("New Oversized");
        fresh.password_token = "X".repeat(1500);
        store_account_with(&backend, StoreMode::Auto, &file_path, &fresh).expect("store fallback");

        assert!(
            backend.value.lock().unwrap().is_none(),
            "stale native entry must be deleted on fallback when delete is permitted"
        );
        assert!(file_path.exists());

        let loaded = load_account_with(&backend, StoreMode::Auto, &file_path)
            .expect("load")
            .expect("account present");
        assert_eq!(loaded.name, "New Oversized");
    }

    #[test]
    fn auto_fallback_file_is_not_shadowed_after_locked_keychain_unlocks() {
        let tmp = TempTestDir::new("locked-shadow");
        let file_path = tmp.cred_file();
        let backend = MockNative::default();

        // 1. Desktop login writes to native store.
        let old = sample_account("Desktop Old");
        store_account_with(&backend, StoreMode::Auto, &file_path, &old).expect("store desktop");

        // 2. Over SSH, keychain is locked so both store and delete fail; fallback writes file.
        backend.set_locked(Some(NativeError::Failed(
            "User interaction is not allowed".to_string(),
        )));
        let fresh = sample_account("SSH Fresh");
        store_account_with(&backend, StoreMode::Auto, &file_path, &fresh).expect("store ssh");
        assert!(file_path.exists());
        assert!(
            backend.value.lock().unwrap().is_some(),
            "locked keychain could not delete old native item"
        );

        // 3. Keychain unlocks later on desktop; newer fallback file must still win over stale native.
        backend.set_locked(None);
        let loaded = load_account_with(&backend, StoreMode::Auto, &file_path)
            .expect("load unlocked")
            .expect("account present");
        assert_eq!(loaded.name, "SSH Fresh");
    }

    #[test]
    fn auto_load_surfaces_native_access_errors_when_no_fallback_file_exists() {
        let tmp = TempTestDir::new("surface-load-err");
        let file_path = tmp.cred_file();
        let backend = MockNative::failing("User interaction is not allowed");

        let err = load_account_with(&backend, StoreMode::Auto, &file_path)
            .expect_err("locked keychain without fallback file must not report Ok(None)");
        assert!(err.to_string().contains("User interaction is not allowed"));
    }

    #[test]
    fn auto_delete_surfaces_native_failures_instead_of_silently_succeeding() {
        let tmp = TempTestDir::new("surface-delete-err");
        let file_path = tmp.cred_file();
        let backend = MockNative::default();

        store_account_with(&backend, StoreMode::Auto, &file_path, &sample_account("A"))
            .expect("seed native");
        backend.set_locked(Some(NativeError::Failed("keychain is locked".to_string())));

        let err = delete_account_with(&backend, StoreMode::Auto, &file_path)
            .expect_err("must not report successful revoke while native entry remains");
        assert!(err.to_string().contains("keychain is locked"));
        assert!(backend.value.lock().unwrap().is_some());
    }

    #[test]
    fn auto_prefers_native_and_cleans_up_stale_fallback_file() {
        let tmp = TempTestDir::new("prefer-native");
        let file_path = tmp.cred_file();
        let stale = sample_account("Stale File");
        let fresh = sample_account("Native Store");

        store_account_with(
            &MockNative::unavailable("offline"),
            StoreMode::Auto,
            &file_path,
            &stale,
        )
        .expect("seed fallback file");
        assert!(file_path.exists());

        let healthy = MockNative::default();
        store_account_with(&healthy, StoreMode::Auto, &file_path, &fresh).expect("store native");
        assert!(
            !file_path.exists(),
            "stale fallback file must be removed once native store succeeds"
        );

        let loaded = load_account_with(&healthy, StoreMode::Auto, &file_path)
            .expect("load native")
            .expect("account present");
        assert_eq!(loaded.name, "Native Store");
    }

    #[test]
    fn explicit_keyring_mode_surfaces_native_errors() {
        let tmp = TempTestDir::new("strict-keyring");
        let file_path = tmp.cred_file();
        let backend = MockNative::unavailable("no secret service");
        let account = sample_account("Strict");

        let err = store_account_with(&backend, StoreMode::Keyring, &file_path, &account)
            .expect_err("must fail without fallback");
        assert!(err.to_string().contains("no secret service"));
        assert!(!file_path.exists());
    }

    #[test]
    fn linux_timeout_and_error_classification_behave_as_expected() {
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
            linux_timeout_for_session(None, None, None, None),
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

        let err = run_with_timeout(Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_millis(250));
            Ok::<(), NativeError>(())
        })
        .expect_err("blocked worker must time out");
        assert!(err.to_string().contains("timed out"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_security_cli_roundtrips_legacy_migration_and_staging_recovery() {
        let service = format!("ipatool-rs-test-{}", std::process::id());
        let _ = native::delete(&service, "account");

        // 1. Non-ASCII UTF-8 via `security -i` stdin path (< 3800 bytes)
        let small = serde_json::to_string(&sample_account("中文账号")).unwrap();
        native::store(&service, "account", &small).expect("macos store small");
        assert_eq!(
            native::load(&service, "account").expect("macos load small"),
            Some(small)
        );

        // 2. Large payload (> 3800 bytes) exercising direct argv fallback path & in-place `-U`
        let mut large_account = sample_account("Large Token");
        large_account.password_token = "T".repeat(3000);
        let large = serde_json::to_string(&large_account).unwrap();
        native::store(&service, "account", &large).expect("macos store large");
        assert_eq!(
            native::load(&service, "account").expect("macos load large"),
            Some(large)
        );

        // 3. Legacy entry without `-j security-cli` migrates safely during `load`
        native::delete(&service, "account").expect("cleanup before legacy");
        let legacy_json = serde_json::to_string(&sample_account("Legacy Upgrade")).unwrap();
        let status = std::process::Command::new("/usr/bin/security")
            .args([
                "add-generic-password",
                "-U",
                "-s",
                &service,
                "-a",
                "account",
                "-w",
                &legacy_json,
            ])
            .status()
            .expect("seed legacy entry");
        assert!(status.success());

        assert_eq!(
            native::load(&service, "account").expect("macos load legacy"),
            Some(legacy_json.clone())
        );
        // Second load must find the upgraded `security-cli` tagged entry intact.
        assert_eq!(
            native::load(&service, "account").expect("macos load migrated"),
            Some(legacy_json)
        );

        // 4. Staged entry recovery if primary entry was deleted mid-replacement
        let staged_json = serde_json::to_string(&sample_account("Staged Recovery")).unwrap();
        native::store(&service, "account.staging", &staged_json).expect("seed staging");
        let _ = std::process::Command::new("/usr/bin/security")
            .args(["delete-generic-password", "-s", &service, "-a", "account"])
            .status();
        assert_eq!(
            native::load(&service, "account").expect("recover from staging"),
            Some(staged_json)
        );

        native::delete(&service, "account").expect("macos delete");
        assert_eq!(
            native::load(&service, "account").expect("macos load missing"),
            None
        );
    }
}
