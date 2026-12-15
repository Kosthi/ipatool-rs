use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const DATA_DIR_ENV: &str = "IPATOOL_DATA_DIR";
pub const CACHE_DIR_ENV: &str = "IPATOOL_CACHE_DIR";
pub const ACCOUNTS_LOCK_FILE_NAME: &str = "accounts.lock";

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Resolves the persistent application state directory:
/// - `IPATOOL_DATA_DIR` when set and non-empty
/// - iOS: `$HOME/Library/Application Support/ipatool`
/// - Desktop: `$HOME/.ipatool`
pub fn data_dir() -> PathBuf {
    if let Some(override_dir) = env_dir_override(std::env::var_os(DATA_DIR_ENV)) {
        return override_dir;
    }
    let home = resolved_home_dir();
    #[cfg(target_os = "ios")]
    {
        ios_data_dir(&home)
    }
    #[cfg(not(target_os = "ios"))]
    {
        desktop_data_dir(&home)
    }
}

/// Resolves the purgeable asset cache directory:
/// - `IPATOOL_CACHE_DIR` when set and non-empty
/// - iOS: `$HOME/Library/Caches/ipatool`
/// - Desktop: `$HOME/.ipatool/cache`
pub fn cache_dir() -> PathBuf {
    if let Some(override_dir) = env_dir_override(std::env::var_os(CACHE_DIR_ENV)) {
        return override_dir;
    }
    let home = resolved_home_dir();
    #[cfg(target_os = "ios")]
    {
        ios_cache_dir(&home)
    }
    #[cfg(not(target_os = "ios"))]
    {
        desktop_cache_dir(&home)
    }
}

fn env_dir_override(raw: Option<OsString>) -> Option<PathBuf> {
    raw.filter(|s| !s.is_empty()).map(PathBuf::from)
}

/// Creates `dir` and any missing parent directories with `0700` permissions on Unix
/// (without altering permissions of already-existing ancestor directories).
pub fn create_private_dir_all(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

        if dir.is_dir() {
            return Ok(());
        }
        let mut missing = Vec::new();
        let mut cur = Some(dir);
        while let Some(p) = cur {
            if p.as_os_str().is_empty() || p.exists() {
                break;
            }
            missing.push(p.to_path_buf());
            cur = p.parent();
        }
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(dir)?;
        for created in &missing {
            std::fs::set_permissions(created, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Atomically writes `bytes` to `path` with private permissions (`0600` on Unix).
///
/// Creates parent directories (`0700` on Unix) if missing, writes to `.{filename}.{pid}.{seq}.tmp`
/// in the same directory, flushes with `sync_all`, and renames into place. Cleans up the temporary
/// file if any step fails.
pub fn write_private_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let file_name = path.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("path has no file name: {}", path.display()),
        )
    })?;

    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent_dir) = parent {
        create_private_dir_all(parent_dir)?;
    }

    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = OsString::from(".");
    tmp_name.push(file_name);
    tmp_name.push(format!(".{}.{seq}.tmp", std::process::id()));

    let tmp_path = match parent {
        Some(parent_dir) => parent_dir.join(tmp_name),
        None => PathBuf::from(tmp_name),
    };

    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(&tmp_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

/// Cross-process exclusive file lock guard backed by [`std::fs::File::lock`].
#[derive(Debug)]
pub struct FileLockGuard {
    file: File,
}

impl FileLockGuard {
    /// Acquires an exclusive lock on `lock_path`, creating parent directories and the
    /// lock file if they do not yet exist.
    pub fn acquire(lock_path: &Path) -> std::io::Result<Self> {
        if let Some(parent) = lock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            create_private_dir_all(parent)?;
        }
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let file = opts.open(lock_path)?;
        file.lock()?;
        Ok(Self { file })
    }

    /// Acquires the exclusive `<data_dir>/accounts.lock` guard.
    pub fn acquire_accounts_lock(data_dir: &Path) -> std::io::Result<Self> {
        Self::acquire(&data_dir.join(ACCOUNTS_LOCK_FILE_NAME))
    }
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn resolved_home_dir() -> PathBuf {
    home_dir_from_env(
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
        std::env::var_os("HOMEDRIVE"),
        std::env::var_os("HOMEPATH"),
    )
    .or_else(std::env::home_dir)
    .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(any(target_os = "ios", test))]
pub(crate) fn ios_data_dir(home: &Path) -> PathBuf {
    home.join("Library")
        .join("Application Support")
        .join("ipatool")
}

#[cfg(any(target_os = "ios", test))]
pub(crate) fn ios_cache_dir(home: &Path) -> PathBuf {
    home.join("Library").join("Caches").join("ipatool")
}

#[cfg(any(not(target_os = "ios"), test))]
pub(crate) fn desktop_data_dir(home: &Path) -> PathBuf {
    home.join(".ipatool")
}

#[cfg(any(not(target_os = "ios"), test))]
pub(crate) fn desktop_cache_dir(home: &Path) -> PathBuf {
    desktop_data_dir(home).join("cache")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_dir_override_ignores_unset_and_empty_values() {
        assert_eq!(env_dir_override(None), None);
        assert_eq!(env_dir_override(Some(OsString::new())), None);
        assert_eq!(
            env_dir_override(Some(OsString::from("/tmp/custom-ipatool"))),
            Some(PathBuf::from("/tmp/custom-ipatool"))
        );
    }

    #[test]
    fn write_private_atomic_creates_private_file_and_leaves_no_temp_files() {
        let dir = std::env::temp_dir().join(format!(
            "ipatool-fs-util-test-{}-{}",
            std::process::id(),
            ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let target = dir.join("nested").join("secret.json");
        write_private_atomic(&target, b"first-payload").expect("initial atomic write");
        assert_eq!(std::fs::read(&target).unwrap(), b"first-payload");

        write_private_atomic(&target, b"second-payload").expect("overwrite atomic write");
        assert_eq!(std::fs::read(&target).unwrap(), b"second-payload");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let parent_mode = std::fs::metadata(dir.join("nested"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(parent_mode & 0o777, 0o700);
        }

        let entries: Vec<_> = std::fs::read_dir(dir.join("nested")).unwrap().collect();
        assert_eq!(entries.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_lock_guard_serializes_concurrent_threads() {
        use std::sync::{Arc, Barrier};

        let dir = std::env::temp_dir().join(format!(
            "ipatool-lock-test-{}-{}",
            std::process::id(),
            ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let counter_path = dir.join("counter.txt");
        std::fs::write(&counter_path, "0").unwrap();

        let threads = 6usize;
        let iterations = 15usize;
        let barrier = Arc::new(Barrier::new(threads));
        let mut handles = Vec::new();

        for _ in 0..threads {
            let dir_c = dir.clone();
            let counter_c = counter_path.clone();
            let bar = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                bar.wait();
                for _ in 0..iterations {
                    let _guard = FileLockGuard::acquire_accounts_lock(&dir_c).unwrap();
                    let val: usize = std::fs::read_to_string(&counter_c)
                        .unwrap()
                        .trim()
                        .parse()
                        .unwrap();
                    write_private_atomic(&counter_c, (val + 1).to_string().as_bytes()).unwrap();
                }
            }));
        }

        for h in handles {
            h.join().unwrap();
        }

        let final_val: usize = std::fs::read_to_string(&counter_path)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(final_val, threads * iterations);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefers_home_when_present() {
        let dir = home_dir_from_env(
            Some(OsString::from("/Users/alice")),
            Some(OsString::from(r"C:\Users\alice")),
            None,
            None,
        );
        assert_eq!(dir, Some(PathBuf::from("/Users/alice")));
    }

    #[test]
    fn falls_back_to_userprofile_when_home_unset_or_empty() {
        assert_eq!(
            home_dir_from_env(None, Some(OsString::from(r"C:\Users\bob")), None, None),
            Some(PathBuf::from(r"C:\Users\bob"))
        );
        assert_eq!(
            home_dir_from_env(
                Some(OsString::new()),
                Some(OsString::from(r"C:\Users\bob")),
                None,
                None,
            ),
            Some(PathBuf::from(r"C:\Users\bob"))
        );
    }

    #[test]
    fn falls_back_to_homedrive_and_homepath() {
        let dir = home_dir_from_env(
            None,
            None,
            Some(OsString::from("D:")),
            Some(OsString::from(r"\Users\carol")),
        );
        assert_eq!(dir, Some(PathBuf::from(r"D:\Users\carol")));
    }

    #[test]
    fn returns_none_when_all_env_vars_missing() {
        assert_eq!(home_dir_from_env(None, None, None, None), None);
        assert_eq!(
            home_dir_from_env(None, None, Some(OsString::from("C:")), None),
            None
        );
    }

    #[test]
    fn ios_separates_application_support_and_caches_directories() {
        let sandbox = Path::new("/var/mobile/Containers/Data/Application/1234-5678");
        assert_eq!(
            ios_data_dir(sandbox),
            sandbox.join("Library/Application Support/ipatool")
        );
        assert_eq!(
            ios_cache_dir(sandbox),
            sandbox.join("Library/Caches/ipatool")
        );
        assert_ne!(ios_data_dir(sandbox), ios_cache_dir(sandbox));
    }

    #[test]
    fn desktop_places_cache_under_dot_ipatool() {
        let home = Path::new("/home/alice");
        assert_eq!(
            desktop_data_dir(home),
            PathBuf::from("/home/alice/.ipatool")
        );
        assert_eq!(
            desktop_cache_dir(home),
            PathBuf::from("/home/alice/.ipatool/cache")
        );
    }
}
