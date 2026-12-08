//! Acquisition of the Apple binaries implementing the ADI (`CoreADI`) state
//! machine.
//!
//! Apple's official Android Apple Music APK contains self-contained x86-64
//! builds of `libCoreADI.so` and `libstoreservicescore.so` with no daemon or
//! kernel dependencies. Only those two entries (~2 MB compressed) are read from
//! the remote archive via HTTP range requests, verified against pinned SHA-256
//! digests, and cached locally.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::client::AppleClient;
use crate::error::ClientError;
use crate::ipa::partial_zip;
use crate::sap::hex_digest;

const APK_URL: &str = "https://apps.mzstatic.com/content/android-apple-music-apk/applemusic.apk";

/// Cap on any single extracted `.so` entry (all are < 8 MB uncompressed).
const MAX_ENTRY_SIZE: u64 = 16 << 20;

/// Cap on fallback full-archive download if a proxy strips `Range` headers.
const MAX_ARCHIVE_SIZE: usize = 512 << 20;

struct FileSpec {
    name: &'static str,
    member: &'static str,
    size: usize,
    digest: &'static str,
}

const REQUIRED: &[FileSpec] = &[
    FileSpec {
        name: "libCoreADI.so",
        member: "lib/x86_64/libCoreADI.so",
        size: 1_596_128,
        digest: "ece4ffa6bbe4239e8f0d4714da57e62ce5e3c581d19553a83d78ac897783b905",
    },
    FileSpec {
        name: "libstoreservicescore.so",
        member: "lib/x86_64/libstoreservicescore.so",
        size: 2_391_768,
        digest: "d8be230df34c0044758d43e33a8dabd3236b9a4258c4d48cb366911224d52f68",
    },
];

#[derive(Debug, Clone)]
pub struct Bundle {
    pub core_adi: Vec<u8>,
    pub store_services_core: Vec<u8>,
}

/// Returns the ADI bundle from `cache_dir`, downloading and caching it on a miss.
pub async fn load(client: &AppleClient, cache_dir: &Path) -> Result<Bundle, ClientError> {
    match read_cache(cache_dir) {
        Ok(bundle) => {
            tracing::debug!("using cached Apple ADI assets");
            return Ok(bundle);
        }
        Err(e) => tracing::debug!("Apple ADI asset cache unusable: {e}"),
    }

    let bundle = download(client).await?;

    if let Err(e) = write_cache(cache_dir, &bundle) {
        tracing::warn!("failed to cache Apple ADI assets: {e}");
    }

    Ok(bundle)
}

pub async fn download(client: &AppleClient) -> Result<Bundle, ClientError> {
    tracing::info!("downloading Apple ADI assets");

    let members: Vec<&str> = REQUIRED.iter().map(|s| s.member).collect();
    let entries = match partial_zip::read_remote_entries(
        client.http(),
        APK_URL,
        &members,
        MAX_ENTRY_SIZE,
    )
    .await
    {
        Ok(entries) => entries,
        Err(range_err) => {
            tracing::debug!(
                "range fetch of Apple ADI assets failed ({range_err}); falling back to full download"
            );
            download_full_archive(client, &members).await?
        }
    };

    let bundle = assemble_from_members(entries)?;
    validate(&bundle)?;

    tracing::info!("extracted Apple ADI assets");

    Ok(bundle)
}

async fn download_full_archive(
    client: &AppleClient,
    members: &[&str],
) -> Result<HashMap<String, Vec<u8>>, ClientError> {
    let response = client.http().get(APK_URL).send().await?;
    if !response.status().is_success() {
        return Err(ClientError::Adi(format!(
            "Apple ADI archive download returned HTTP {}",
            response.status()
        )));
    }

    let archive = response.bytes().await?;
    if archive.len() > MAX_ARCHIVE_SIZE {
        return Err(ClientError::Adi(format!(
            "Apple ADI archive exceeds limit ({} bytes)",
            archive.len()
        )));
    }

    let mut zip = zip::ZipArchive::new(Cursor::new(archive.as_ref()))
        .map_err(|e| ClientError::Adi(format!("open ADI archive: {e}")))?;

    let mut out = HashMap::with_capacity(members.len());
    for &member in members {
        let mut entry = zip
            .by_name(member)
            .map_err(|e| ClientError::Adi(format!("archive missing {member}: {e}")))?;
        if entry.size() > MAX_ENTRY_SIZE {
            return Err(ClientError::Adi(format!(
                "{member} exceeds size limit ({} bytes)",
                entry.size()
            )));
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        (&mut entry)
            .take(MAX_ENTRY_SIZE + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| ClientError::Adi(format!("extract {member}: {e}")))?;
        if bytes.len() as u64 > MAX_ENTRY_SIZE {
            return Err(ClientError::Adi(format!("{member} exceeded size limit")));
        }
        out.insert(member.to_string(), bytes);
    }

    Ok(out)
}

fn assemble_from_members(mut entries: HashMap<String, Vec<u8>>) -> Result<Bundle, ClientError> {
    let mut by_name = HashMap::with_capacity(REQUIRED.len());
    for spec in REQUIRED {
        let bytes = entries
            .remove(spec.member)
            .ok_or_else(|| ClientError::Adi(format!("Apple ADI archive has no {}", spec.member)))?;
        by_name.insert(spec.name, bytes);
    }
    assemble(by_name)
}

fn assemble(mut found: HashMap<&'static str, Vec<u8>>) -> Result<Bundle, ClientError> {
    let mut take = |name: &str| {
        found
            .remove(name)
            .ok_or_else(|| ClientError::Adi(format!("Apple ADI bundle has no {name}")))
    };

    Ok(Bundle {
        core_adi: take("libCoreADI.so")?,
        store_services_core: take("libstoreservicescore.so")?,
    })
}

fn files(bundle: &Bundle) -> [(&'static str, &[u8]); 2] {
    [
        ("libCoreADI.so", bundle.core_adi.as_slice()),
        (
            "libstoreservicescore.so",
            bundle.store_services_core.as_slice(),
        ),
    ]
}

pub fn validate(bundle: &Bundle) -> Result<(), ClientError> {
    let contents: HashMap<&str, &[u8]> = files(bundle).into_iter().collect();

    for spec in REQUIRED {
        let data = contents
            .get(spec.name)
            .ok_or_else(|| ClientError::Adi(format!("Apple ADI asset {} is missing", spec.name)))?;

        if data.len() != spec.size {
            return Err(ClientError::Adi(format!(
                "Apple ADI asset {} has size {}, expected {}",
                spec.name,
                data.len(),
                spec.size
            )));
        }

        if hex_digest(data) != spec.digest {
            return Err(ClientError::Adi(format!(
                "Apple ADI asset {} failed integrity verification",
                spec.name
            )));
        }
    }

    Ok(())
}

fn cache_path(directory: &Path, name: &str) -> PathBuf {
    directory.join(name)
}

fn read_cache(directory: &Path) -> Result<Bundle, ClientError> {
    let mut found = HashMap::with_capacity(REQUIRED.len());
    for spec in REQUIRED {
        let data = std::fs::read(cache_path(directory, spec.name)).map_err(|e| {
            ClientError::Adi(format!("read cached Apple ADI asset {}: {e}", spec.name))
        })?;
        found.insert(spec.name, data);
    }

    let bundle = assemble(found)?;
    validate(&bundle)?;
    Ok(bundle)
}

fn unique_temp_path(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{}.{seq}.partial", std::process::id()));
    PathBuf::from(name)
}

fn write_cache(directory: &Path, bundle: &Bundle) -> Result<(), ClientError> {
    std::fs::create_dir_all(directory)
        .map_err(|e| ClientError::Adi(format!("create ADI asset cache: {e}")))?;

    for (name, data) in files(bundle) {
        let path = cache_path(directory, name);
        let temporary = unique_temp_path(&path);
        if let Err(e) = std::fs::write(&temporary, data) {
            let _ = std::fs::remove_file(&temporary);
            return Err(ClientError::Adi(format!("write {}: {e}", path.display())));
        }
        if let Err(e) = std::fs::rename(&temporary, &path) {
            let _ = std::fs::remove_file(&temporary);
            if std::fs::read(&path).is_ok_and(|existing| existing == data) {
                continue;
            }
            return Err(ClientError::Adi(format!("install {}: {e}", path.display())));
        }
    }

    Ok(())
}
