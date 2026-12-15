use std::path::Path;
use std::sync::Arc;

use cookie_store::CookieStore;
use reqwest_cookie_store::CookieStoreMutex;

use crate::error::ClientError;
use crate::fs_util::write_private_atomic;

pub fn new_cookie_store(path: Option<&Path>) -> Result<Arc<CookieStoreMutex>, ClientError> {
    let store = if let Some(p) = path {
        if p.exists() {
            let file = std::fs::File::open(p)
                .map_err(|e| ClientError::UnexpectedResponse(format!("cookie file: {e}")))?;
            let reader = std::io::BufReader::new(file);
            #[allow(deprecated)]
            CookieStore::load_json(reader)
                .map_err(|e| ClientError::UnexpectedResponse(format!("cookie parse: {e}")))?
        } else {
            CookieStore::default()
        }
    } else {
        CookieStore::default()
    };

    Ok(Arc::new(CookieStoreMutex::new(store)))
}

pub fn save_cookie_store(store: &CookieStoreMutex, path: &Path) -> Result<(), ClientError> {
    let mut buf = Vec::new();
    {
        let guard = store.lock().unwrap();
        #[allow(deprecated)]
        guard
            .save_json(&mut buf)
            .map_err(|e| ClientError::UnexpectedResponse(format!("cookie save: {e}")))?;
    }
    write_private_atomic(path, &buf)
        .map_err(|e| ClientError::UnexpectedResponse(format!("cookie file write: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_cookie_store_writes_atomically_with_private_permissions() {
        let dir =
            std::env::temp_dir().join(format!("ipatool-cookie-jar-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let cookie_path = dir.join("accounts").join("12345").join("cookies.json");
        let jar = new_cookie_store(None).unwrap();
        save_cookie_store(&jar, &cookie_path).expect("save cookies");

        assert!(cookie_path.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&cookie_path)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let reloaded = new_cookie_store(Some(&cookie_path)).expect("reload cookies");
        save_cookie_store(&reloaded, &cookie_path).expect("re-save cookies");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
