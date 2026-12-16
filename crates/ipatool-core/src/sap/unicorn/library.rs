//! Acquisition and loading of the prebuilt Unicorn shared library.

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use libloading::Library;

use super::artifact::{self, Artifact, Format, Patch, VERSION};
use super::patch;
use crate::client::AppleClient;
use crate::error::ClientError;
use crate::sap::hex_digest;

/// The largest of these archives is ~12 MB; anything much bigger is not what
/// we pinned.
const MAX_ARCHIVE: usize = 64 << 20;

/// Where a patch is needed, the digest-verified original is kept beside the
/// file that actually gets loaded, so the pinned digest stays checkable.
const ORIGINAL_SUFFIX: &str = ".original";

/// Everything that must be loaded, in order: dependencies first.
#[derive(Debug, Clone)]
pub struct Paths {
    pub dependencies: Vec<PathBuf>,
    pub library: PathBuf,
}

/// Returns the cached paths, downloading anything missing.
pub async fn ensure(client: &AppleClient, cache_dir: &Path) -> Result<Paths, ClientError> {
    ensure_with_http(client.http(), cache_dir).await
}

/// Same as [`ensure`], accepting a cloned HTTP client so callers holding an
/// `AppleClient` lock can release it before any network I/O.
pub async fn ensure_with_http(
    http: &reqwest::Client,
    cache_dir: &Path,
) -> Result<Paths, ClientError> {
    let artifact = artifact::current()?;
    let directory = cache_dir.join(format!("unicorn-{VERSION}"));

    let mut dependencies = Vec::with_capacity(artifact.dependencies.len());

    for dependency in artifact.dependencies {
        dependencies.push(ensure_one(http, &directory, dependency).await?);
    }

    Ok(Paths {
        dependencies,
        library: ensure_one(http, &directory, artifact).await?,
    })
}

async fn ensure_one(
    http: &reqwest::Client,
    directory: &Path,
    artifact: &Artifact,
) -> Result<PathBuf, ClientError> {
    let load_path = directory.join(artifact.filename);
    let original_path = match artifact.patch {
        Some(_) => directory.join(format!("{}{ORIGINAL_SUFFIX}", artifact.filename)),
        None => load_path.clone(),
    };

    let library = match verified(&original_path, artifact.library_digest) {
        Ok(library) => {
            tracing::debug!("using cached {}", artifact.filename);

            // The patched file is derived, not pinned, so it is rebuilt rather
            // than trusted whenever it is missing.
            if artifact.patch.is_some() && load_path.exists() {
                return Ok(load_path);
            }

            library
        }
        Err(e) => {
            tracing::debug!("{} cache unusable: {e}", artifact.filename);

            let library = download(http, artifact).await?;

            std::fs::create_dir_all(directory)
                .map_err(|e| ClientError::Sap(format!("create Unicorn cache: {e}")))?;
            write(&original_path, &library)?;

            library
        }
    };

    if let Some(kind) = artifact.patch {
        let mut patched = library;

        match kind {
            Patch::WindowsArm64TcgMasks => patch::patch_windows_arm64_tcg_masks(&mut patched)?,
        }

        write(&load_path, &patched)?;
    }

    Ok(load_path)
}

async fn download(http: &reqwest::Client, artifact: &Artifact) -> Result<Vec<u8>, ClientError> {
    tracing::info!("downloading {} (Unicorn {VERSION})", artifact.filename);

    let response = http.get(artifact.url).send().await?;

    if !response.status().is_success() {
        return Err(ClientError::Sap(format!(
            "Unicorn download returned HTTP {}",
            response.status()
        )));
    }

    let archive = response.bytes().await?;

    if archive.len() > MAX_ARCHIVE {
        return Err(ClientError::Sap(format!(
            "Unicorn archive is {} bytes, more than the {MAX_ARCHIVE} expected",
            archive.len()
        )));
    }

    // The archive is verified before it is parsed, so a substituted download
    // never reaches a decompressor.
    expect_digest(&archive, artifact.archive_digest, "Unicorn archive")?;

    let library = extract(&archive, artifact)?;

    expect_digest(&library, artifact.library_digest, artifact.filename)?;

    Ok(library)
}

/// Pulls `artifact.member` out of the archive.
pub fn extract(archive: &[u8], artifact: &Artifact) -> Result<Vec<u8>, ClientError> {
    match artifact.format {
        Format::Zip => extract_zip(archive, artifact.member),
        Format::SevenZip => extract_7z(archive, artifact.member),
        Format::TarZstd => extract_tar_zstd(archive, artifact.member),
    }
    .ok_or_else(|| ClientError::Sap(format!("archive has no {}", artifact.member)))?
}

type Extracted = Option<Result<Vec<u8>, ClientError>>;

fn extract_zip(archive: &[u8], member: &str) -> Extracted {
    let mut zip = match zip::ZipArchive::new(Cursor::new(archive)) {
        Ok(zip) => zip,
        Err(e) => return Some(Err(ClientError::Sap(format!("open zip archive: {e}")))),
    };

    let mut entry = zip.by_name(member).ok()?;
    let mut out = Vec::with_capacity(entry.size() as usize);

    Some(
        entry
            .read_to_end(&mut out)
            .map(|_| out)
            .map_err(|e| ClientError::Sap(format!("extract {member}: {e}"))),
    )
}

fn extract_7z(archive: &[u8], member: &str) -> Extracted {
    let mut reader = match sevenz_rust2::ArchiveReader::new(
        Cursor::new(archive),
        sevenz_rust2::Password::empty(),
    ) {
        Ok(reader) => reader,
        Err(e) => return Some(Err(ClientError::Sap(format!("open 7z archive: {e}")))),
    };

    // Distinguishes "no such entry" from a real read failure, so a renamed
    // member in a future release is reported as such.
    if !reader
        .archive()
        .files
        .iter()
        .any(|entry| entry.name == member)
    {
        return None;
    }

    Some(
        reader
            .read_file(member)
            .map_err(|e| ClientError::Sap(format!("extract {member}: {e}"))),
    )
}

fn extract_tar_zstd(archive: &[u8], member: &str) -> Extracted {
    let decoder = match ruzstd::decoding::StreamingDecoder::new(Cursor::new(archive)) {
        Ok(decoder) => decoder,
        Err(e) => return Some(Err(ClientError::Sap(format!("open zstd stream: {e}")))),
    };

    let mut tar = tar::Archive::new(decoder);

    let entries = match tar.entries() {
        Ok(entries) => entries,
        Err(e) => return Some(Err(ClientError::Sap(format!("read tar archive: {e}")))),
    };

    for entry in entries {
        let mut entry = match entry {
            Ok(entry) => entry,
            Err(e) => return Some(Err(ClientError::Sap(format!("read tar entry: {e}")))),
        };

        let path = match entry.path() {
            Ok(path) => path.to_string_lossy().into_owned(),
            Err(e) => return Some(Err(ClientError::Sap(format!("read tar entry path: {e}")))),
        };

        if path != member {
            continue;
        }

        let mut out = Vec::new();

        return Some(
            entry
                .read_to_end(&mut out)
                .map(|_| out)
                .map_err(|e| ClientError::Sap(format!("extract {member}: {e}"))),
        );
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

fn write(path: &Path, data: &[u8]) -> Result<(), ClientError> {
    let temporary = unique_temp_path(path);

    if let Err(e) = std::fs::write(&temporary, data) {
        let _ = std::fs::remove_file(&temporary);
        return Err(ClientError::Sap(format!("write {}: {e}", path.display())));
    }

    if let Err(e) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        // On Windows a loaded DLL cannot be renamed over; if a concurrent
        // caller already installed the exact same verified bytes, reuse it.
        if std::fs::read(path).is_ok_and(|existing| existing == data) {
            return Ok(());
        }
        return Err(ClientError::Sap(format!("install {}: {e}", path.display())));
    }

    Ok(())
}

fn verified(path: &Path, digest: &str) -> Result<Vec<u8>, ClientError> {
    let data = std::fs::read(path)
        .map_err(|e| ClientError::Sap(format!("read {}: {e}", path.display())))?;

    expect_digest(&data, digest, "cached Unicorn library")?;

    Ok(data)
}

fn expect_digest(data: &[u8], expected: &str, label: &str) -> Result<(), ClientError> {
    if hex_digest(data) != expected {
        return Err(ClientError::Sap(format!(
            "{label} failed integrity verification"
        )));
    }

    Ok(())
}

/// Opens the library, and any dependency it needs loaded first.
///
/// # Safety
///
/// Loading a shared library runs its initializers. The paths must be ones
/// produced by [`ensure`], whose contents have been verified against pinned
/// digests.
pub unsafe fn open(paths: &Paths) -> Result<(Vec<Library>, Library), ClientError> {
    let mut dependencies = Vec::with_capacity(paths.dependencies.len());

    // Dependencies are plain support libraries; only the Unicorn DLL itself
    // needs its imports rewritten.
    for path in &paths.dependencies {
        dependencies.push(unsafe { open_one(path) }?);
    }

    let library = unsafe { open_unicorn(&paths.library) }?;

    Ok((dependencies, library))
}

#[cfg(not(target_os = "windows"))]
unsafe fn open_unicorn(path: &Path) -> Result<Library, ClientError> {
    unsafe { open_one(path) }
}

/// Loads Unicorn and rewrites the imports it cannot be called through as
/// shipped. See [`super::windows`].
#[cfg(target_os = "windows")]
unsafe fn open_unicorn(path: &Path) -> Result<Library, ClientError> {
    use libloading::os::windows::Library as WindowsLibrary;

    let loaded = unsafe { WindowsLibrary::new(path) }
        .map_err(|e| ClientError::Sap(format!("load {}: {e}", path.display())))?;

    let handle = loaded.into_raw();

    // Reconstructed before preparing, so a failure below still unloads the DLL
    // rather than leaking the handle taken out of `loaded`.
    //
    // SAFETY: `handle` came from a successful `LoadLibraryExW` just above and
    // has not been used since.
    let library = Library::from(unsafe { WindowsLibrary::from_raw(handle) });

    // SAFETY: the module stays loaded for as long as `library` is alive, and it
    // is returned to the caller on success.
    unsafe { super::windows::prepare(handle as *const u8) }?;

    Ok(library)
}

unsafe fn open_one(path: &Path) -> Result<Library, ClientError> {
    unsafe { Library::new(path) }
        .map_err(|e| ClientError::Sap(format!("load {}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_a_digest_mismatch() {
        let error = expect_digest(b"not the library", "00".repeat(32).as_str(), "test")
            .unwrap_err()
            .to_string();

        assert!(error.contains("failed integrity verification"), "{error}");
    }

    #[test]
    fn accepts_a_matching_digest() {
        let data = b"payload";

        assert!(expect_digest(data, &hex_digest(data), "test").is_ok());
    }

    #[test]
    fn concurrent_writes_do_not_collide() {
        let dir =
            std::env::temp_dir().join(format!("ipatool-rs-write-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let target = dir.join("libunicorn.dll");
        let payload = b"verified-library-bytes";

        let handles: Vec<_> = (0..8)
            .map(|_| {
                let target = target.clone();
                std::thread::spawn(move || write(&target, payload))
            })
            .collect();

        for handle in handles {
            handle
                .join()
                .expect("thread panicked")
                .expect("write failed");
        }

        assert_eq!(std::fs::read(&target).expect("read target"), payload);
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .expect("read dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(entries.len(), 1, "leftover temp files: {entries:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Downloads every platform's artifact — including the ones this machine
    /// cannot load — and checks that each archive matches its digest, yields
    /// the member it claims to, and that the extracted library matches its own
    /// digest. For Windows ARM64 the TCG patch is applied too, which is what
    /// confirms the pinned build still has the layout the patch expects.
    ///
    /// This is the only check the Windows entries get without a Windows
    /// machine: the archive handling and the patch are verified here, but
    /// loading the DLL is not.
    ///
    /// `cargo test -p ipatool-core -- --ignored live_every_platform`
    #[tokio::test]
    #[ignore = "downloads every platform's Unicorn build (~60 MB)"]
    async fn live_every_platform_artifact_is_extractable() {
        let client = crate::client::AppleClient::for_tests();

        for artifact in artifact::ALL {
            for artifact in std::iter::once(*artifact).chain(artifact.dependencies) {
                let library = download(client.http(), artifact)
                    .await
                    .unwrap_or_else(|e| panic!("{}: {e}", artifact.url));

                assert!(!library.is_empty(), "{}", artifact.url);

                if let Some(Patch::WindowsArm64TcgMasks) = artifact.patch {
                    let mut patched = library.clone();
                    patch::patch_windows_arm64_tcg_masks(&mut patched)
                        .unwrap_or_else(|e| panic!("patch {}: {e}", artifact.filename));

                    assert_ne!(patched, library, "the patch changed nothing");
                }
            }
        }
    }
}
