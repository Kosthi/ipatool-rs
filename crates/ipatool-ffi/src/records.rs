use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ipatool_core::ipa::info::inspect_ipa;

use crate::error::FfiError;
use crate::types::FfiDownloadedIpa;

const RECORDS_FILENAME: &str = "records.json";

/// Manages persisted download history under `<data_dir>/downloads/` and reconciles
/// records against actual `.ipa` files on disk (including `.ipa` files imported via Files).
pub(crate) struct DownloadRegistry {
    downloads_dir: PathBuf,
    records_path: PathBuf,
}

impl DownloadRegistry {
    pub fn new(downloads_dir: PathBuf) -> Result<Self, FfiError> {
        std::fs::create_dir_all(&downloads_dir)?;
        let records_path = downloads_dir.join(RECORDS_FILENAME);
        Ok(Self {
            downloads_dir,
            records_path,
        })
    }

    pub fn downloads_dir(&self) -> &Path {
        &self.downloads_dir
    }

    pub fn upsert(&self, item: FfiDownloadedIpa) -> Result<(), FfiError> {
        let mut records = self.load_raw();
        records.retain(|existing| existing.id != item.id && existing.file_path != item.file_path);
        records.insert(0, item);
        self.save_raw(&records)
    }

    pub fn list(&self) -> Result<Vec<FfiDownloadedIpa>, FfiError> {
        let raw = self.load_raw();
        let mut by_filename: HashMap<String, FfiDownloadedIpa> = HashMap::new();
        let mut dirty = false;

        for mut entry in raw {
            let path = PathBuf::from(&entry.file_path);
            let resolved = if path.is_file() {
                Some(path)
            } else {
                // On iOS app updates, the container UUID inside `$HOME` can change!
                // Re-anchor by filename inside `self.downloads_dir` so records survive app upgrades!
                let candidate = self.downloads_dir.join(&entry.id);
                if candidate.is_file() {
                    entry.file_path = candidate.to_string_lossy().into_owned();
                    dirty = true;
                    Some(candidate)
                } else {
                    None
                }
            };

            if let Some(valid_path) = resolved {
                if let Ok(meta) = std::fs::metadata(&valid_path)
                    && meta.len() != entry.file_size
                {
                    entry.file_size = meta.len();
                    dirty = true;
                }
                by_filename.insert(entry.id.clone(), entry);
            } else {
                dirty = true;
            }
        }

        // Discover any `.ipa` files placed directly into `downloads_dir` (e.g. via iOS Files app).
        if let Ok(read_dir) = std::fs::read_dir(&self.downloads_dir) {
            for dir_entry in read_dir.flatten() {
                let path = dir_entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !file_name.ends_with(".ipa") || by_filename.contains_key(file_name) {
                    continue;
                }
                if let Ok(meta) = inspect_ipa(&path) {
                    let mtime_unix = dir_entry
                        .metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or_else(now_unix);
                    let discovered = FfiDownloadedIpa {
                        id: file_name.to_string(),
                        app_id: 0,
                        display_name: meta.display_name,
                        bundle_id: meta.bundle_id,
                        version: meta.bundle_version,
                        build_version: meta.build_version,
                        external_version_id: meta.external_version_id.map(|n| n.to_string()),
                        artwork_url: None,
                        apple_id: meta.apple_id,
                        file_path: path.to_string_lossy().into_owned(),
                        file_size: meta.file_size,
                        downloaded_at_unix: mtime_unix,
                        has_sinf: meta.has_sinf,
                    };
                    by_filename.insert(file_name.to_string(), discovered);
                    dirty = true;
                }
            }
        }

        let mut list: Vec<FfiDownloadedIpa> = by_filename.into_values().collect();
        list.sort_by(|a, b| {
            b.downloaded_at_unix
                .cmp(&a.downloaded_at_unix)
                .then_with(|| a.id.cmp(&b.id))
        });

        if dirty {
            let _ = self.save_raw(&list);
        }

        Ok(list)
    }

    pub fn delete(&self, id: &str) -> Result<(), FfiError> {
        let mut records = self.load_raw();
        let mut removed_paths = Vec::new();
        records.retain(|entry| {
            if entry.id == id {
                removed_paths.push(PathBuf::from(&entry.file_path));
                false
            } else {
                true
            }
        });

        // Also check direct filename inside `downloads_dir` (handles container UUID changes or imported files).
        if let Some(safe_name) = Path::new(id).file_name() {
            removed_paths.push(self.downloads_dir.join(safe_name));
        }

        for path in removed_paths {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(FfiError::Io {
                        message: e.to_string(),
                    });
                }
            }
        }

        self.save_raw(&records)
    }

    fn load_raw(&self) -> Vec<FfiDownloadedIpa> {
        let Ok(raw) = std::fs::read_to_string(&self.records_path) else {
            return Vec::new();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    fn save_raw(&self, records: &[FfiDownloadedIpa]) -> Result<(), FfiError> {
        let json = serde_json::to_string_pretty(records).map_err(|e| FfiError::Internal {
            message: format!("serialize download records: {e}"),
        })?;
        let tmp = self.records_path.with_extension("json.tmp");
        std::fs::write(&tmp, json.as_bytes())?;
        std::fs::rename(&tmp, &self.records_path)?;
        Ok(())
    }
}

pub(crate) fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
