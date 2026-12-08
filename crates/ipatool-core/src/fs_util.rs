use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::IpaError;

const DATA_DIR_NAME: &str = ".ipatool";

/// Resolves the user's `~/.ipatool` data directory.
///
/// Fails if no home directory can be determined from environment variables or
/// OS user records, rather than silently falling back to the current working
/// directory.
pub fn data_dir() -> Result<PathBuf, IpaError> {
    home_dir_from_env(
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
        std::env::var_os("HOMEDRIVE"),
        std::env::var_os("HOMEPATH"),
    )
    .or_else(std::env::home_dir)
    .map(|home| home.join(DATA_DIR_NAME))
    .ok_or_else(|| {
        IpaError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "cannot determine home directory; set HOME (or USERPROFILE on Windows)",
        ))
    })
}

pub fn home_dir_from_env(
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

/// Creates `dir` (and any missing parents) and enforces `0700` permissions on
/// `dir` on Unix — even if `dir` already existed with looser permissions.
pub fn ensure_restricted_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Generates a randomized sibling `.partial` path for atomic writes.
///
/// Uses cryptographic randomness instead of `<pid>.<seq>` so container restarts
/// where `ipatool` runs as PID 1 never collide with a crashed run's leftover
/// file.
pub fn unique_temp_path(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);

    let mut rand_bytes = [0u8; 8];
    if getrandom::fill(&mut rand_bytes).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let fallback = nanos ^ ((std::process::id() as u64) << 32) ^ seq;
        rand_bytes = fallback.to_le_bytes();
    }

    let token = u64::from_le_bytes(rand_bytes);
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{token:016x}.partial"));
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[cfg(unix)]
    #[test]
    fn ensure_restricted_dir_tightens_existing_permissive_directory() {
        use std::os::unix::fs::PermissionsExt;

        let dir = unique_temp_path(&std::env::temp_dir().join("ipatool-rs-perm-test"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o755
        );

        ensure_restricted_dir(&dir).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
