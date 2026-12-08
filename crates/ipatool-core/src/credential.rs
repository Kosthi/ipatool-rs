use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::IpaError;
use crate::model::account::Account;

const SERVICE_NAME: &str = "ipatool-rs";
const ACCOUNT_KEY: &str = "account";
const CREDENTIALS_FILE_NAME: &str = "credentials.json";
const STORE_MODE_ENV: &str = "IPATOOL_CREDENTIAL_STORE";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreMode {
    /// Prefer the platform native credential store; fall back to `credentials.json`
    /// when the native store is unavailable or refuses access.
    Auto,
    /// Always use `~/.ipatool/credentials.json`.
    File,
    /// Always use the platform native credential store and fail if unavailable.
    Keyring,
}

impl StoreMode {
    fn from_env() -> Result<Self, IpaError> {
        let Some(raw) = std::env::var_os(STORE_MODE_ENV) else {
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

trait NativeBackend {
    fn store(&self, service: &str, account: &str, secret: &str) -> Result<(), String>;
    fn load(&self, service: &str, account: &str) -> Result<Option<String>, String>;
    fn delete(&self, service: &str, account: &str) -> Result<(), String>;
}

struct PlatformBackend;

impl NativeBackend for PlatformBackend {
    fn store(&self, service: &str, account: &str, secret: &str) -> Result<(), String> {
        native::store(service, account, secret)
    }

    fn load(&self, service: &str, account: &str) -> Result<Option<String>, String> {
        native::load(service, account)
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        native::delete(service, account)
    }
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
            .map_err(IpaError::Credential),
        StoreMode::Auto => match backend.store(SERVICE_NAME, ACCOUNT_KEY, &json) {
            Ok(()) => {
                if let Err(e) = delete_file(file_path) {
                    tracing::warn!(
                        "failed to remove stale fallback credentials file {}: {e}",
                        file_path.display()
                    );
                }
                Ok(())
            }
            Err(err) => {
                tracing::warn!(
                    "native credential store unavailable ({err}); falling back to {}",
                    file_path.display()
                );
                store_to_file(file_path, &json)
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
            .map_err(IpaError::Credential)?,
        StoreMode::Auto => match backend.load(SERVICE_NAME, ACCOUNT_KEY) {
            Ok(Some(secret)) => Some(secret),
            Ok(None) => load_from_file(file_path)?,
            Err(err) => {
                tracing::debug!(
                    "native credential store read failed ({err}); checking {}",
                    file_path.display()
                );
                load_from_file(file_path)?
            }
        },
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
            .map_err(IpaError::Credential),
        StoreMode::Auto => {
            let native_result = backend.delete(SERVICE_NAME, ACCOUNT_KEY);
            let file_result = delete_file(file_path);

            if let Err(err) = native_result {
                tracing::debug!("native credential delete skipped or failed: {err}");
            }
            file_result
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

#[cfg(target_os = "macos")]
mod native {
    use std::io::Write;
    use std::process::{Command, Output, Stdio};

    use super::{decode_security_secret, encode_hex};

    const SECURITY_BIN: &str = "/usr/bin/security";
    /// Marks entries created through `/usr/bin/security` (`apple-tool:` partition)
    /// so legacy entries created via `SecKeychainAddGenericPassword` can be
    /// upgraded automatically after a one-time read.
    const COMMENT_TAG: &str = "security-cli";
    /// `security -i` uses a 4096-byte line buffer internally; larger payloads
    /// are passed directly via `Command::args`.
    const INTERACTIVE_LINE_LIMIT: usize = 3800;
    const EXIT_ITEM_NOT_FOUND: i32 = 44;

    pub fn store(service: &str, account: &str, secret: &str) -> Result<(), String> {
        // Delete any existing entry first. `SecKeychainItemDelete` does not read
        // secret data, so replacing an entry created by an older ad-hoc signed
        // binary will not trigger a macOS Keychain password dialog.
        let _ = delete(service, account);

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
                .map_err(|e| format!("invoke {SECURITY_BIN}: {e}"))?
        };

        if !output.status.success() {
            return Err(format_security_error("add-generic-password", &output));
        }
        Ok(())
    }

    pub fn load(service: &str, account: &str) -> Result<Option<String>, String> {
        // Query attributes without `-w` first: this never prompts and tells us
        // both whether the item exists and whether it already belongs to the
        // `apple-tool:` partition.
        let meta = Command::new(SECURITY_BIN)
            .args(["find-generic-password", "-s", service, "-a", account])
            .output()
            .map_err(|e| format!("invoke {SECURITY_BIN}: {e}"))?;

        if is_not_found(&meta) {
            return Ok(None);
        }
        if !meta.status.success() {
            return Err(format_security_error("find-generic-password", &meta));
        }

        let meta_stdout = String::from_utf8_lossy(&meta.stdout);
        let is_apple_tool_entry =
            meta_stdout.contains(&format!("\"icmt\"<blob>=\"{COMMENT_TAG}\""));

        let output = Command::new(SECURITY_BIN)
            .args(["find-generic-password", "-s", service, "-a", account, "-w"])
            .output()
            .map_err(|e| format!("invoke {SECURITY_BIN}: {e}"))?;

        if is_not_found(&output) {
            return Ok(None);
        }
        if !output.status.success() {
            return Err(format_security_error("find-generic-password -w", &output));
        }

        let secret = decode_security_secret(&output.stdout)?;

        if !is_apple_tool_entry {
            // Re-store through `/usr/bin/security` so subsequent builds/upgrades
            // never prompt again even if the user clicked "Allow" once.
            let _ = store(service, account, &secret);
        }

        Ok(Some(secret))
    }

    pub fn delete(service: &str, account: &str) -> Result<(), String> {
        let output = Command::new(SECURITY_BIN)
            .args(["delete-generic-password", "-s", service, "-a", account])
            .output()
            .map_err(|e| format!("invoke {SECURITY_BIN}: {e}"))?;

        if output.status.success() || is_not_found(&output) {
            return Ok(());
        }
        Err(format_security_error("delete-generic-password", &output))
    }

    fn run_security_interactive(command_line: &str) -> Result<Output, String> {
        let mut child = Command::new(SECURITY_BIN)
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn {SECURITY_BIN} -i: {e}"))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(command_line.as_bytes())
                .map_err(|e| format!("write to {SECURITY_BIN} stdin: {e}"))?;
        }

        child
            .wait_with_output()
            .map_err(|e| format!("wait for {SECURITY_BIN}: {e}"))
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
    /// Runs `keyring` calls on a dedicated OS thread so `secret-service` / `zbus`
    /// blocking helpers never conflict with an active Tokio runtime.
    fn on_thread<T, F>(f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, String> + Send + 'static,
    {
        std::thread::spawn(f)
            .join()
            .map_err(|_| "keyring worker thread panicked".to_string())?
    }

    pub fn store(service: &str, account: &str, secret: &str) -> Result<(), String> {
        let service = service.to_owned();
        let account = account.to_owned();
        let secret = secret.to_owned();
        on_thread(move || {
            let entry = keyring::Entry::new(&service, &account).map_err(|e| e.to_string())?;
            entry.set_password(&secret).map_err(|e| e.to_string())
        })
    }

    pub fn load(service: &str, account: &str) -> Result<Option<String>, String> {
        let service = service.to_owned();
        let account = account.to_owned();
        on_thread(move || {
            let entry = keyring::Entry::new(&service, &account).map_err(|e| e.to_string())?;
            match entry.get_password() {
                Ok(secret) => Ok(Some(secret)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        })
    }

    pub fn delete(service: &str, account: &str) -> Result<(), String> {
        let service = service.to_owned();
        let account = account.to_owned();
        on_thread(move || {
            let entry = keyring::Entry::new(&service, &account).map_err(|e| e.to_string())?;
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        })
    }
}

#[cfg(windows)]
mod native {
    pub fn store(service: &str, account: &str, secret: &str) -> Result<(), String> {
        let entry = keyring::Entry::new(service, account).map_err(|e| e.to_string())?;
        entry.set_password(secret).map_err(|e| e.to_string())
    }

    pub fn load(service: &str, account: &str) -> Result<Option<String>, String> {
        let entry = keyring::Entry::new(service, account).map_err(|e| e.to_string())?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn delete(service: &str, account: &str) -> Result<(), String> {
        let entry = keyring::Entry::new(service, account).map_err(|e| e.to_string())?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod native {
    pub fn store(_service: &str, _account: &str, _secret: &str) -> Result<(), String> {
        Err("no native credential store on this platform".to_string())
    }

    pub fn load(_service: &str, _account: &str) -> Result<Option<String>, String> {
        Err("no native credential store on this platform".to_string())
    }

    pub fn delete(_service: &str, _account: &str) -> Result<(), String> {
        Err("no native credential store on this platform".to_string())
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
        fail_with: Option<&'static str>,
    }

    impl MockNative {
        fn failing(msg: &'static str) -> Self {
            Self {
                value: Mutex::new(None),
                fail_with: Some(msg),
            }
        }
    }

    impl NativeBackend for MockNative {
        fn store(&self, _service: &str, _account: &str, secret: &str) -> Result<(), String> {
            if let Some(err) = self.fail_with {
                return Err(err.to_string());
            }
            *self.value.lock().unwrap() = Some(secret.to_string());
            Ok(())
        }

        fn load(&self, _service: &str, _account: &str) -> Result<Option<String>, String> {
            if let Some(err) = self.fail_with {
                return Err(err.to_string());
            }
            Ok(self.value.lock().unwrap().clone())
        }

        fn delete(&self, _service: &str, _account: &str) -> Result<(), String> {
            if let Some(err) = self.fail_with {
                return Err(err.to_string());
            }
            *self.value.lock().unwrap() = None;
            Ok(())
        }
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
    fn auto_falls_back_to_restricted_file_when_native_fails() {
        let tmp = TempTestDir::new("fallback");
        let file_path = tmp.cred_file();
        let backend = MockNative::failing("keyctl_link: Permission denied");
        let account = sample_account("Gentoo User");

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

        // Revoke must succeed and remove the file even while native store keeps failing.
        delete_account_with(&backend, StoreMode::Auto, &file_path).expect("delete");
        assert!(!file_path.exists());
        assert!(
            load_account_with(&backend, StoreMode::Auto, &file_path)
                .expect("load after delete")
                .is_none()
        );
    }

    #[test]
    fn auto_prefers_native_and_cleans_up_stale_fallback_file() {
        let tmp = TempTestDir::new("prefer-native");
        let file_path = tmp.cred_file();
        let stale = sample_account("Stale File");
        let fresh = sample_account("Native Store");

        store_account_with(
            &MockNative::failing("offline"),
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
        let backend = MockNative::failing("no secret service");
        let account = sample_account("Strict");

        let err = store_account_with(&backend, StoreMode::Keyring, &file_path, &account)
            .expect_err("must fail without fallback");
        assert!(err.to_string().contains("no secret service"));
        assert!(!file_path.exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_security_cli_roundtrips_ascii_utf8_and_large_payloads() {
        let service = format!("ipatool-rs-test-{}", std::process::id());
        let _ = native::delete(&service, "account");

        // 1. Non-ASCII UTF-8 via `security -i` stdin path (< 3800 bytes)
        let small = serde_json::to_string(&sample_account("中文账号")).unwrap();
        native::store(&service, "account", &small).expect("macos store small");
        assert_eq!(
            native::load(&service, "account").expect("macos load small"),
            Some(small)
        );

        // 2. Large payload (> 3800 bytes) exercising direct argv fallback path
        let mut large_account = sample_account("Large Token");
        large_account.password_token = "T".repeat(3000);
        let large = serde_json::to_string(&large_account).unwrap();
        native::store(&service, "account", &large).expect("macos store large");
        assert_eq!(
            native::load(&service, "account").expect("macos load large"),
            Some(large)
        );

        native::delete(&service, "account").expect("macos delete");
        assert_eq!(
            native::load(&service, "account").expect("macos load missing"),
            None
        );
    }
}
