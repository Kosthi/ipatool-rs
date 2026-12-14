use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Resolves the persistent application state directory:
/// - iOS: `$HOME/Library/Application Support/ipatool`
/// - Desktop: `$HOME/.ipatool`
pub fn data_dir() -> PathBuf {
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
/// - iOS: `$HOME/Library/Caches/ipatool`
/// - Desktop: `$HOME/.ipatool/cache`
pub fn cache_dir() -> PathBuf {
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
