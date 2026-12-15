use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;

use crate::api::download::{DownloadItem, Sinf};
use crate::client::AppleClient;
use crate::error::IpaError;
use crate::model::{PackageFormat, Platform};

const ZIP_LOCAL_FILE_HEADER_SIG: u32 = 0x0403_4b50;
const ZIP_CENTRAL_DIR_HEADER_SIG: u32 = 0x0201_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;
const ZIP_EOCD64_SIG: u32 = 0x0606_4b50;
const ZIP_EOCD64_LOCATOR_SIG: u32 = 0x0706_4b50;
const ZIP64_EXTRA_HEADER_ID: u16 = 0x0001;
const DEFAULT_DOS_DATE_1980_01_01: u16 = 0x0021;

/// Writes the patched IPA to a sibling `.patch-tmp` file and renames it onto `dest` only once
/// it is complete, so `dest` never holds a half-written or failed archive and never collides
/// with `.partial` resumable download staging files.
pub fn patch_ipa(
    src: &Path,
    dest: &Path,
    item: &DownloadItem,
    email: &str,
) -> Result<(), IpaError> {
    let temp = PathBuf::from(format!("{}.patch-tmp", dest.display()));
    if let Err(e) = write_patched_ipa(src, &temp, item, email) {
        std::fs::remove_file(&temp).ok();
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&temp, dest) {
        std::fs::remove_file(&temp).ok();
        return Err(e.into());
    }
    Ok(())
}

/// Validates that the top-level `Payload/<App>.app/Info.plist` inside `ipa_path` matches the
/// requested [`Platform`] slice (for example rejecting an `iPhoneOS` slice when `Platform::AppleTV`
/// was requested).
pub fn validate_ipa_platform_slice(
    ipa_path: &Path,
    expected_platform: Platform,
) -> Result<(), IpaError> {
    let file = std::fs::File::open(ipa_path)?;
    let mut zip = zip::ZipArchive::new(file)?;
    let app_dir = find_app_dir(&mut zip)?;
    let info_plist_path = format!("{app_dir}Info.plist");
    let mut entry = zip.by_name(&info_plist_path)?;
    let mut buf = Vec::new();
    entry.read_to_end(&mut buf)?;
    drop(entry);

    let dict: plist::Dictionary =
        plist::from_bytes(&buf).map_err(|e| IpaError::Other(format!("Info.plist: {e}")))?;

    if !expected_platform.matches_info_plist_slice(&dict) {
        let detected = Platform::detect_from_info_plist(&dict)
            .map(Platform::display_name)
            .unwrap_or("unknown");
        return Err(IpaError::Other(format!(
            "downloaded IPA slice targets {detected} rather than requested {} platform",
            expected_platform.display_name()
        )));
    }
    Ok(())
}

/// Validates the `Info.plist` platform slice and injects `iTunesMetadata.plist` and
/// `SC_Info/*.sinf` into a completed `.ipa.partial` file in place with zero 2x disk copy.
///
/// A wrong platform slice or a corrupt archive deletes `staged_partial_path`. A plain I/O
/// failure while patching (e.g. a full disk) keeps it, since [`patch_ipa_in_place`] leaves it
/// resumable: retrying after freeing space needs no re-download.
fn prepare_staged_ipa(
    staged_partial_path: &Path,
    item: &DownloadItem,
    email: &str,
    platform: Platform,
) -> Result<(), IpaError> {
    if let Err(err) = validate_ipa_platform_slice(staged_partial_path, platform) {
        if !matches!(err, IpaError::Io(_)) {
            let _ = std::fs::remove_file(staged_partial_path);
        }
        return Err(err);
    }
    if let Err(err) = patch_ipa_in_place(staged_partial_path, item, email) {
        if !matches!(err, IpaError::Io(_)) {
            let _ = std::fs::remove_file(staged_partial_path);
        }
        return Err(err);
    }
    Ok(())
}

/// Extracts the primary macOS FairPlay `dpInfo` blob from `sinfs`, if present.
///
/// Prefers the entry with `id == 0`, falling back to the first non-empty `dpInfo`.
pub fn mac_dp_info(sinfs: &[Sinf]) -> Option<Vec<u8>> {
    let primary = sinfs
        .iter()
        .find(|s| s.id == 0 && !s.dp_info.is_empty())
        .or_else(|| sinfs.iter().find(|s| !s.dp_info.is_empty()))?;

    let distinct_others = sinfs
        .iter()
        .filter(|s| !s.dp_info.is_empty() && s.dp_info != primary.dp_info)
        .count();
    if distinct_others > 0 {
        tracing::debug!(
            selected_sinf_id = primary.id,
            distinct_others,
            "multiple distinct dpInfo blobs present; using primary entry"
        );
    }

    Some(primary.dp_info.clone())
}

/// Returns the sibling staging path used while streaming macOS `.pkg` decryption
/// (`<staged_partial_path>.decrypted`).
pub fn decrypted_stage_path(staged_partial_path: &Path) -> PathBuf {
    let mut name = staged_partial_path.as_os_str().to_os_string();
    name.push(".decrypted");
    PathBuf::from(name)
}

/// Initializes a [`crate::sap::machine::store_agent::StoreAgent`] if `item` carries
/// macOS FairPlay `dpInfo`, or returns `Ok(None)` when no `dpInfo` is present.
pub async fn open_pkg_decrypter(
    client: &AppleClient,
    item: &DownloadItem,
) -> Result<Option<crate::sap::machine::store_agent::StoreAgent>, IpaError> {
    open_pkg_decrypter_with(
        client.http(),
        client.cache_dir(),
        client.hardware_id(),
        item,
    )
    .await
}

/// Same as [`open_pkg_decrypter`], taking cloned client fields so callers holding an
/// `AppleClient` mutex can release the lock before asset downloads or VM boot.
pub async fn open_pkg_decrypter_with(
    http: &reqwest::Client,
    cache_dir: &Path,
    hardware_id: &[u8],
    item: &DownloadItem,
) -> Result<Option<crate::sap::machine::store_agent::StoreAgent>, IpaError> {
    let Some(dp_info) = mac_dp_info(&item.sinfs) else {
        return Ok(None);
    };
    let agent = crate::sap::open_store_agent(http, cache_dir, hardware_id, &dp_info).await?;
    Ok(Some(agent))
}

fn prepare_staged_macos_pkg_with_decrypt<F>(
    staged_partial_path: &Path,
    decrypt: Option<F>,
    cancel: Option<&CancellationToken>,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<(), IpaError>
where
    F: FnMut(&mut [u8]) -> Result<(), IpaError>,
{
    let Some(mut decrypt_chunk) = decrypt else {
        return match crate::sap::assets::xar::validate_archive(staged_partial_path) {
            Ok(()) => Ok(()),
            Err(IpaError::Io(io_err)) => Err(IpaError::Io(io_err)),
            Err(err) => Err(IpaError::Other(format!(
                "download response does not contain dpInfo and package is not a valid XAR .pkg: {err}"
            ))),
        };
    };

    // If a previous run crashed after renaming `.decrypted` onto `.partial` but before
    // publishing to the final destination, `.partial` is already a valid plaintext XAR:
    // avoid double-decrypting it into garbage on resume.
    if crate::sap::assets::xar::validate_archive(staged_partial_path).is_ok() {
        return Ok(());
    }

    let total_bytes = std::fs::metadata(staged_partial_path)?.len();
    let decrypted = decrypted_stage_path(staged_partial_path);
    let _ = std::fs::remove_file(&decrypted);

    let decrypt_res = (|| -> Result<(), IpaError> {
        let mut src = std::io::BufReader::new(std::fs::File::open(staged_partial_path)?);
        let mut dst = std::io::BufWriter::new(std::fs::File::create(&decrypted)?);
        let mut first_chunk = true;
        crate::sap::machine::store_agent::decrypt_stream_with(
            &mut src,
            &mut dst,
            cancel,
            |chunk| {
                decrypt_chunk(chunk)?;
                if first_chunk {
                    first_chunk = false;
                    crate::sap::assets::xar::validate_header_prefix(chunk, total_bytes).map_err(
                        |reason| {
                            IpaError::Other(format!(
                                "decrypted macOS .pkg failed XAR header validation: {reason}"
                            ))
                        },
                    )?;
                }
                Ok(())
            },
            |done| {
                on_progress(done, total_bytes);
            },
        )?;
        dst.flush()?;
        Ok(())
    })();

    if let Err(err) = decrypt_res {
        let _ = std::fs::remove_file(&decrypted);
        return Err(err);
    }

    if let Err(err) = crate::sap::assets::xar::validate_archive(&decrypted) {
        let _ = std::fs::remove_file(&decrypted);
        return match err {
            IpaError::Io(io_err) => Err(IpaError::Io(io_err)),
            other => Err(IpaError::Other(format!(
                "decrypted macOS .pkg failed XAR validation: {other}"
            ))),
        };
    }

    std::fs::rename(&decrypted, staged_partial_path)?;
    Ok(())
}

/// Validates and prepares a completed `.partial` download in place without renaming it
/// to its final destination path, invoking `on_progress(done, total)` while decrypting
/// macOS `.pkg` chunks:
/// - [`PackageFormat::Ipa`]: verifies the `Info.plist` platform slice and injects
///   `iTunesMetadata.plist` and `SC_Info/*.sinf` in place with zero 2x disk copy.
/// - [`PackageFormat::Pkg`]: decrypts FairPlay-protected macOS `.pkg` archives (when
///   `agent` is `Some`) via a sibling `.partial.decrypted` file, validates XAR structure,
///   and atomically replaces `staged_partial_path` while preserving the original `.partial`
///   across failures and cancellations.
#[allow(clippy::too_many_arguments)]
pub fn prepare_staged_package_with_progress(
    staged_partial_path: &Path,
    item: &DownloadItem,
    email: &str,
    platform: Platform,
    format: PackageFormat,
    agent: Option<crate::sap::machine::store_agent::StoreAgent>,
    cancel: Option<&CancellationToken>,
    on_progress: impl FnMut(u64, u64),
) -> Result<(), IpaError> {
    match format {
        PackageFormat::Ipa => prepare_staged_ipa(staged_partial_path, item, email, platform),
        PackageFormat::Pkg => {
            match agent {
                Some(mut agent) => prepare_staged_macos_pkg_with_decrypt(
                    staged_partial_path,
                    Some(|chunk: &mut [u8]| agent.decrypt_chunk(chunk).map_err(IpaError::from)),
                    cancel,
                    on_progress,
                ),
                None => prepare_staged_macos_pkg_with_decrypt::<
                    fn(&mut [u8]) -> Result<(), IpaError>,
                >(staged_partial_path, None, cancel, on_progress),
            }
        }
    }
}

/// Finalizes a completed `.partial` download into `final_dest_path` by preparing it in
/// place via [`prepare_staged_package_with_progress`] and atomically renaming it onto
/// `final_dest_path`.
#[allow(clippy::too_many_arguments)]
pub fn finalize_downloaded_package_with_progress(
    staged_partial_path: &Path,
    final_dest_path: &Path,
    item: &DownloadItem,
    email: &str,
    platform: Platform,
    format: PackageFormat,
    agent: Option<crate::sap::machine::store_agent::StoreAgent>,
    cancel: Option<&CancellationToken>,
    on_progress: impl FnMut(u64, u64),
) -> Result<(), IpaError> {
    prepare_staged_package_with_progress(
        staged_partial_path,
        item,
        email,
        platform,
        format,
        agent,
        cancel,
        on_progress,
    )?;
    std::fs::rename(staged_partial_path, final_dest_path)?;
    Ok(())
}

/// Appends `iTunesMetadata.plist` and `SC_Info/*.sinf` directly onto `ipa_path` in place by
/// overwriting the trailing Central Directory with the new `Stored` entries followed immediately
/// by the updated Central Directory and EOCD (with full ZIP64 support).
///
/// This avoids duplicating multi-gigabyte IPA payloads on flash-constrained mobile devices while
/// keeping local file headers strictly contiguous (required by iOS `StreamingZip` / `installd`).
/// If validation fails, `ipa_path` is untouched; if the trailing write fails mid-flight, a
/// best-effort rollback restores the original Central Directory tail. If even that fails, the
/// file is cut back to the start of the Central Directory, so a resumed download re-fetches
/// just the small tail instead of keeping corrupt bytes.
pub fn patch_ipa_in_place(
    ipa_path: &Path,
    item: &DownloadItem,
    email: &str,
) -> Result<(), IpaError> {
    let metadata_bytes = build_itunes_metadata_bytes(&item.metadata, email)?;

    let (sinf_targets, central_dir_start, old_entry_count, archive_comment) = {
        let src_file = std::fs::File::open(ipa_path)?;
        let mut src_zip = zip::ZipArchive::new(src_file)?;

        let sinf_targets = resolve_sinf_paths(&mut src_zip, &item.sinfs)?;
        let mut new_names: HashSet<&str> = HashSet::with_capacity(1 + sinf_targets.len());
        new_names.insert("iTunesMetadata.plist");
        for (path, _) in &sinf_targets {
            if !new_names.insert(path.as_str()) {
                return Err(IpaError::Zip(zip::result::ZipError::InvalidArchive(
                    "Duplicate filename",
                )));
            }
        }

        let count = src_zip.len();
        if count == 0 {
            return Err(IpaError::Other("no .app directory found in IPA".into()));
        }

        let mut min_cd_start = u64::MAX;
        let mut max_payload_end = 0u64;
        for i in 0..count {
            let entry = src_zip.by_index_raw(i)?;
            if new_names.contains(entry.name()) {
                return Err(IpaError::Zip(zip::result::ZipError::InvalidArchive(
                    "Duplicate filename",
                )));
            }
            let cd_pos = entry.central_header_start();
            min_cd_start = min_cd_start.min(cd_pos);
            let payload_end = entry
                .data_start()
                .checked_add(entry.compressed_size())
                .ok_or_else(|| IpaError::Other("ZIP entry offset overflow".into()))?;
            max_payload_end = max_payload_end.max(payload_end);
        }

        if max_payload_end > min_cd_start {
            return Err(IpaError::Other(
                "non-standard ZIP layout: entry payload extends past central directory start"
                    .into(),
            ));
        }

        let comment = src_zip.comment().to_vec();
        (sinf_targets, min_cd_start, count, comment)
    };

    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(ipa_path)?;
    let original_len = file.metadata()?.len();
    if central_dir_start >= original_len {
        return Err(IpaError::Other(
            "invalid central directory offset in IPA".into(),
        ));
    }

    let tail_len = usize::try_from(original_len - central_dir_start)
        .map_err(|_| IpaError::Other("central directory tail exceeds addressable memory".into()))?;
    let mut old_tail = vec![0u8; tail_len];
    file.seek(SeekFrom::Start(central_dir_start))?;
    file.read_exact(&mut old_tail)?;

    let (old_cd_end_rel, had_zip64_eocd) = parse_existing_cd_span(&old_tail, old_entry_count)?;
    let old_cd_bytes = &old_tail[..old_cd_end_rel];

    let mut to_append: Vec<(&str, &[u8])> = Vec::with_capacity(1 + sinf_targets.len());
    to_append.push(("iTunesMetadata.plist", &metadata_bytes));
    for (path, sinf) in &sinf_targets {
        to_append.push((path.as_str(), sinf.sinf.as_slice()));
    }

    let new_tail = build_appended_tail(
        central_dir_start,
        old_entry_count,
        old_cd_bytes,
        had_zip64_eocd,
        &archive_comment,
        &to_append,
    )?;

    let write_res = (|| -> std::io::Result<()> {
        file.seek(SeekFrom::Start(central_dir_start))?;
        file.write_all(&new_tail)?;
        file.set_len(central_dir_start + new_tail.len() as u64)?;
        file.flush()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        // Best-effort rollback so the original unpatched archive stays readable.
        let rollback = (|| -> std::io::Result<()> {
            file.seek(SeekFrom::Start(central_dir_start))?;
            file.write_all(&old_tail)?;
            file.set_len(original_len)?;
            file.flush()
        })();
        if rollback.is_err() {
            let _ = file.set_len(central_dir_start);
        }
        return Err(IpaError::Io(err));
    }

    Ok(())
}

fn parse_existing_cd_span(old_tail: &[u8], entry_count: usize) -> Result<(usize, bool), IpaError> {
    let mut pos = 0usize;
    for _ in 0..entry_count {
        if pos + 46 > old_tail.len() {
            return Err(IpaError::Other(
                "truncated central directory header in IPA".into(),
            ));
        }
        let sig = u32::from_le_bytes(old_tail[pos..pos + 4].try_into().unwrap());
        if sig != ZIP_CENTRAL_DIR_HEADER_SIG {
            return Err(IpaError::Other(format!(
                "unexpected central directory header signature {sig:#010x}"
            )));
        }
        let name_len =
            u16::from_le_bytes(old_tail[pos + 28..pos + 30].try_into().unwrap()) as usize;
        let extra_len =
            u16::from_le_bytes(old_tail[pos + 30..pos + 32].try_into().unwrap()) as usize;
        let comment_len =
            u16::from_le_bytes(old_tail[pos + 32..pos + 34].try_into().unwrap()) as usize;
        pos = pos
            .checked_add(46 + name_len + extra_len + comment_len)
            .ok_or_else(|| IpaError::Other("central directory size overflow".into()))?;
    }

    if pos + 4 > old_tail.len() {
        return Err(IpaError::Other(
            "missing EOCD signature after central directory".into(),
        ));
    }
    let next_sig = u32::from_le_bytes(old_tail[pos..pos + 4].try_into().unwrap());
    match next_sig {
        ZIP_EOCD_SIG => Ok((pos, false)),
        ZIP_EOCD64_SIG => Ok((pos, true)),
        other => Err(IpaError::Other(format!(
            "unexpected record signature after central directory: {other:#010x}"
        ))),
    }
}

struct AppendedEntryMeta<'a> {
    name: &'a str,
    crc32: u32,
    size: u64,
    local_header_offset: u64,
}

fn build_appended_tail(
    central_dir_start: u64,
    old_entry_count: usize,
    old_cd_bytes: &[u8],
    had_zip64_eocd: bool,
    archive_comment: &[u8],
    entries: &[(&str, &[u8])],
) -> Result<Vec<u8>, IpaError> {
    let payload_sum: usize = entries.iter().map(|(n, d)| 30 + n.len() + d.len()).sum();
    let cd_added_est: usize = entries.iter().map(|(n, _)| 74 + n.len()).sum();
    let mut out = Vec::with_capacity(
        payload_sum + old_cd_bytes.len() + cd_added_est + 98 + archive_comment.len(),
    );

    let mut metas = Vec::with_capacity(entries.len());

    for &(name, data) in entries {
        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| IpaError::Other("ZIP entry filename exceeds 65535 bytes".into()))?;
        let local_header_offset = central_dir_start + out.len() as u64;
        let size = data.len() as u64;
        let crc = crc32_ieee(data);
        let flags: u16 = if name.is_ascii() { 0 } else { 1 << 11 };

        let mut local_extra = Vec::new();
        let (version_needed, size_32) = if size >= u32::MAX as u64 {
            local_extra.extend_from_slice(&ZIP64_EXTRA_HEADER_ID.to_le_bytes());
            local_extra.extend_from_slice(&16u16.to_le_bytes());
            local_extra.extend_from_slice(&size.to_le_bytes());
            local_extra.extend_from_slice(&size.to_le_bytes());
            (45u16, u32::MAX)
        } else {
            (20u16, size as u32)
        };

        out.extend_from_slice(&ZIP_LOCAL_FILE_HEADER_SIG.to_le_bytes());
        out.extend_from_slice(&version_needed.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // Stored (0)
        out.extend_from_slice(&0u16.to_le_bytes()); // DOS time 00:00:00
        out.extend_from_slice(&DEFAULT_DOS_DATE_1980_01_01.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size_32.to_le_bytes());
        out.extend_from_slice(&size_32.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&(local_extra.len() as u16).to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&local_extra);
        out.extend_from_slice(data);

        metas.push(AppendedEntryMeta {
            name,
            crc32: crc,
            size,
            local_header_offset,
        });
    }

    let new_cd_start = central_dir_start + out.len() as u64;
    out.extend_from_slice(old_cd_bytes);

    for meta in &metas {
        let name_bytes = meta.name.as_bytes();
        let name_len = name_bytes.len() as u16;
        let flags: u16 = if meta.name.is_ascii() { 0 } else { 1 << 11 };

        let need_size64 = meta.size >= u32::MAX as u64;
        let need_offset64 = meta.local_header_offset >= u32::MAX as u64;

        let mut cd_extra = Vec::new();
        if need_size64 || need_offset64 {
            let mut payload = Vec::with_capacity(24);
            if need_size64 {
                payload.extend_from_slice(&meta.size.to_le_bytes());
                payload.extend_from_slice(&meta.size.to_le_bytes());
            }
            if need_offset64 {
                payload.extend_from_slice(&meta.local_header_offset.to_le_bytes());
            }
            cd_extra.extend_from_slice(&ZIP64_EXTRA_HEADER_ID.to_le_bytes());
            cd_extra.extend_from_slice(&(payload.len() as u16).to_le_bytes());
            cd_extra.extend_from_slice(&payload);
        }

        let version_needed: u16 = if cd_extra.is_empty() { 20 } else { 45 };
        // Upper byte 3 = Unix, matching zip::ZipWriter on Unix/macOS/iOS.
        let version_made_by: u16 = (3 << 8) | version_needed;
        let size_32 = if need_size64 {
            u32::MAX
        } else {
            meta.size as u32
        };
        let offset_32 = if need_offset64 {
            u32::MAX
        } else {
            meta.local_header_offset as u32
        };
        // Regular file 0o100644 in upper 16 bits.
        let external_attrs: u32 = 0o100644u32 << 16;

        out.extend_from_slice(&ZIP_CENTRAL_DIR_HEADER_SIG.to_le_bytes());
        out.extend_from_slice(&version_made_by.to_le_bytes());
        out.extend_from_slice(&version_needed.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // Stored (0)
        out.extend_from_slice(&0u16.to_le_bytes()); // DOS time
        out.extend_from_slice(&DEFAULT_DOS_DATE_1980_01_01.to_le_bytes());
        out.extend_from_slice(&meta.crc32.to_le_bytes());
        out.extend_from_slice(&size_32.to_le_bytes());
        out.extend_from_slice(&size_32.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&(cd_extra.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // file comment len
        out.extend_from_slice(&0u16.to_le_bytes()); // disk number start
        out.extend_from_slice(&0u16.to_le_bytes()); // internal file attributes
        out.extend_from_slice(&external_attrs.to_le_bytes());
        out.extend_from_slice(&offset_32.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&cd_extra);
    }

    let cd_end = central_dir_start + out.len() as u64;
    let new_cd_size = cd_end - new_cd_start;
    let total_entries = (old_entry_count + metas.len()) as u64;

    let needs_zip64 = had_zip64_eocd
        || total_entries >= u16::MAX as u64
        || new_cd_size >= u32::MAX as u64
        || new_cd_start >= u32::MAX as u64;

    if needs_zip64 {
        let zip64_eocd_offset = central_dir_start + out.len() as u64;
        // Zip64 End of Central Directory Record (56 bytes)
        out.extend_from_slice(&ZIP_EOCD64_SIG.to_le_bytes());
        out.extend_from_slice(&44u64.to_le_bytes()); // remaining size of record
        out.extend_from_slice(&((3u16 << 8) | 45u16).to_le_bytes()); // version made by
        out.extend_from_slice(&45u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u32.to_le_bytes()); // disk number
        out.extend_from_slice(&0u32.to_le_bytes()); // disk with CD
        out.extend_from_slice(&total_entries.to_le_bytes());
        out.extend_from_slice(&total_entries.to_le_bytes());
        out.extend_from_slice(&new_cd_size.to_le_bytes());
        out.extend_from_slice(&new_cd_start.to_le_bytes());

        // Zip64 End of Central Directory Locator (20 bytes)
        out.extend_from_slice(&ZIP_EOCD64_LOCATOR_SIG.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // disk with Zip64 EOCD
        out.extend_from_slice(&zip64_eocd_offset.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes()); // total number of disks
    }

    let comment_len = u16::try_from(archive_comment.len())
        .map_err(|_| IpaError::Other("ZIP archive comment exceeds 65535 bytes".into()))?;
    let entries_16 = if total_entries >= u16::MAX as u64 {
        u16::MAX
    } else {
        total_entries as u16
    };
    let cd_size_32 = if new_cd_size >= u32::MAX as u64 {
        u32::MAX
    } else {
        new_cd_size as u32
    };
    let cd_start_32 = if new_cd_start >= u32::MAX as u64 {
        u32::MAX
    } else {
        new_cd_start as u32
    };

    // Classic End of Central Directory Record (22 bytes + comment)
    out.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // disk where CD starts
    out.extend_from_slice(&entries_16.to_le_bytes());
    out.extend_from_slice(&entries_16.to_le_bytes());
    out.extend_from_slice(&cd_size_32.to_le_bytes());
    out.extend_from_slice(&cd_start_32.to_le_bytes());
    out.extend_from_slice(&comment_len.to_le_bytes());
    out.extend_from_slice(archive_comment);

    Ok(out)
}

/// Standard IEEE 802.3 CRC-32 (`0xEDB88320` reflected polynomial) used by ZIP.
fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn write_patched_ipa(
    src: &Path,
    dest: &Path,
    item: &DownloadItem,
    email: &str,
) -> Result<(), IpaError> {
    let src_file = std::fs::File::open(src)?;
    let mut src_zip = zip::ZipArchive::new(src_file)?;

    let dest_file = std::fs::File::create(dest)?;
    let mut dest_zip = zip::ZipWriter::new(dest_file);

    for i in 0..src_zip.len() {
        let entry = src_zip.by_index(i)?;
        if entry.is_dir() {
            let opts =
                zip::write::SimpleFileOptions::default().compression_method(entry.compression());
            dest_zip.add_directory(entry.name().to_string(), opts)?;
        } else {
            dest_zip.raw_copy_file(entry)?;
        }
    }

    write_itunes_metadata(&mut dest_zip, &item.metadata, email)?;
    write_sinfs(&mut dest_zip, &mut src_zip, &item.sinfs)?;

    dest_zip.finish()?;
    Ok(())
}

fn build_itunes_metadata_bytes(
    metadata: &HashMap<String, plist::Value>,
    email: &str,
) -> Result<Vec<u8>, IpaError> {
    let mut meta_dict = plist::Dictionary::new();
    for (k, v) in metadata {
        meta_dict.insert(k.clone(), v.clone());
    }
    meta_dict.insert("apple-id".into(), plist::Value::String(email.into()));
    meta_dict.insert("userName".into(), plist::Value::String(email.into()));

    let mut buf = Vec::new();
    plist::to_writer_binary(&mut buf, &meta_dict)
        .map_err(|e| IpaError::Other(format!("plist serialize: {e}")))?;
    Ok(buf)
}

fn write_itunes_metadata(
    zip: &mut zip::ZipWriter<std::fs::File>,
    metadata: &HashMap<String, plist::Value>,
    email: &str,
) -> Result<(), IpaError> {
    let buf = build_itunes_metadata_bytes(metadata, email)?;

    let opts =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("iTunesMetadata.plist", opts)?;
    zip.write_all(&buf)?;

    Ok(())
}

fn resolve_sinf_paths<'a>(
    src_zip: &mut zip::ZipArchive<std::fs::File>,
    sinfs: &'a [Sinf],
) -> Result<Vec<(String, &'a Sinf)>, IpaError> {
    let app_dir = find_app_dir(src_zip)?;

    let manifest_path = format!("{app_dir}SC_Info/Manifest.plist");
    match read_manifest_sinf_paths(src_zip, &manifest_path) {
        Ok(sinf_paths) => {
            if sinf_paths.len() != sinfs.len() {
                return Err(IpaError::Other(format!(
                    "sinf count mismatch: manifest has {}, response has {}",
                    sinf_paths.len(),
                    sinfs.len()
                )));
            }

            let resolved = sinfs
                .iter()
                .zip(sinf_paths.iter())
                .map(|(sinf, sinf_path)| (format!("{app_dir}{sinf_path}"), sinf))
                .collect();
            return Ok(resolved);
        }
        Err(IpaError::Zip(zip::result::ZipError::FileNotFound)) => {}
        Err(err) => return Err(err),
    }

    let info_plist_path = format!("{app_dir}Info.plist");
    let executable = read_bundle_executable(src_zip, &info_plist_path)?;

    let sinf = sinfs
        .first()
        .ok_or_else(|| IpaError::Other("missing sinf data".into()))?;
    let sinf_path = format!("{app_dir}SC_Info/{executable}.sinf");
    Ok(vec![(sinf_path, sinf)])
}

fn write_sinfs(
    dest_zip: &mut zip::ZipWriter<std::fs::File>,
    src_zip: &mut zip::ZipArchive<std::fs::File>,
    sinfs: &[Sinf],
) -> Result<(), IpaError> {
    for (full_path, sinf) in resolve_sinf_paths(src_zip, sinfs)? {
        write_sinf_file(dest_zip, &full_path, sinf)?;
    }
    Ok(())
}

fn find_app_dir(zip: &mut zip::ZipArchive<std::fs::File>) -> Result<String, IpaError> {
    for i in 0..zip.len() {
        let name = zip.by_index_raw(i)?.name().to_string();
        let Some(rest) = name.strip_prefix("Payload/") else {
            continue;
        };
        let Some((app_name, file_name)) = rest.split_once('/') else {
            continue;
        };
        if app_name.ends_with(".app") && file_name == "Info.plist" {
            return Ok(format!("Payload/{app_name}/"));
        }
    }
    Err(IpaError::Other("no .app directory found in IPA".into()))
}

fn write_sinf_file(
    zip: &mut zip::ZipWriter<std::fs::File>,
    path: &str,
    sinf: &Sinf,
) -> Result<(), IpaError> {
    let opts =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file(path, opts)?;
    zip.write_all(&sinf.sinf)?;
    Ok(())
}

fn read_manifest_sinf_paths(
    zip: &mut zip::ZipArchive<std::fs::File>,
    path: &str,
) -> Result<Vec<String>, IpaError> {
    let mut entry = zip.by_name(path)?;
    let mut buf = Vec::new();
    entry
        .read_to_end(&mut buf)
        .map_err(|e| IpaError::Other(format!("read {path}: {e}")))?;
    drop(entry);

    let dict: plist::Dictionary =
        plist::from_bytes(&buf).map_err(|e| IpaError::Other(format!("manifest plist: {e}")))?;

    let paths = dict
        .get("SinfPaths")
        .and_then(|v| v.as_array())
        .ok_or_else(|| IpaError::Other("missing SinfPaths".into()))?;

    paths
        .iter()
        .map(|v| {
            v.as_string()
                .map(String::from)
                .ok_or_else(|| IpaError::Other("SinfPaths entry not a string".into()))
        })
        .collect()
}

fn read_bundle_executable(
    zip: &mut zip::ZipArchive<std::fs::File>,
    info_plist_path: &str,
) -> Result<String, IpaError> {
    let mut entry = zip.by_name(info_plist_path)?;
    let mut buf = Vec::new();
    entry
        .read_to_end(&mut buf)
        .map_err(|e| IpaError::Other(format!("read {info_plist_path}: {e}")))?;
    drop(entry);

    let dict: plist::Dictionary =
        plist::from_bytes(&buf).map_err(|e| IpaError::Other(format!("Info.plist: {e}")))?;

    dict.get("CFBundleExecutable")
        .and_then(|v| v.as_string())
        .map(String::from)
        .ok_or_else(|| IpaError::Other("missing CFBundleExecutable".into()))
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn item_with_sinfs(sinfs: Vec<Sinf>) -> DownloadItem {
        let mut metadata = HashMap::new();
        metadata.insert("itemName".into(), plist::Value::String("Demo App".into()));
        metadata.insert(
            "softwareVersionBundleId".into(),
            plist::Value::String("com.example.demo".into()),
        );
        metadata.insert(
            "bundleShortVersionString".into(),
            plist::Value::String("1.2.3".into()),
        );
        DownloadItem {
            url: "https://example.invalid/app.ipa".into(),
            sinfs,
            metadata,
        }
    }

    fn sinf(bytes: &[u8]) -> Sinf {
        Sinf {
            id: 1,
            sinf: bytes.to_vec(),
            dp_info: Vec::new(),
        }
    }

    fn temp_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "ipatool-rs-{name}-{}-{nanos}.ipa",
            std::process::id()
        ))
    }

    fn write_info_plist_with_executable(
        writer: &mut zip::ZipWriter<File>,
        path: &str,
        executable: &str,
    ) {
        let mut info = plist::Dictionary::new();
        info.insert(
            "CFBundleExecutable".into(),
            plist::Value::String(executable.into()),
        );
        info.insert(
            "CFBundleIdentifier".into(),
            plist::Value::String("com.example.demo".into()),
        );
        info.insert(
            "CFBundleShortVersionString".into(),
            plist::Value::String("1.2.3".into()),
        );
        let mut buf = Vec::new();
        plist::to_writer_binary(&mut buf, &info).unwrap();

        writer
            .start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&buf).unwrap();
    }

    fn write_info_plist(writer: &mut zip::ZipWriter<File>, path: &str) {
        write_info_plist_with_executable(writer, path, "DemoExec");
    }

    fn write_manifest(writer: &mut zip::ZipWriter<File>, paths: &[&str]) {
        let mut manifest = plist::Dictionary::new();
        manifest.insert(
            "SinfPaths".into(),
            plist::Value::Array(
                paths
                    .iter()
                    .map(|path| plist::Value::String((*path).into()))
                    .collect(),
            ),
        );
        let mut buf = Vec::new();
        plist::to_writer_binary(&mut buf, &manifest).unwrap();

        writer
            .start_file(
                "Payload/Demo.app/SC_Info/Manifest.plist",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(&buf).unwrap();
    }

    fn write_malformed_manifest(writer: &mut zip::ZipWriter<File>) {
        writer
            .start_file(
                "Payload/Demo.app/SC_Info/Manifest.plist",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(b"not a plist").unwrap();
    }

    fn write_base_ipa(path: &Path, manifest_paths: Option<&[&str]>) {
        let file = File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);

        writer
            .start_file(
                "Payload/Demo.app/DemoExec",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .unix_permissions(0o755),
            )
            .unwrap();
        writer.write_all(b"demo executable").unwrap();

        write_info_plist(&mut writer, "Payload/Demo.app/Info.plist");

        if let Some(paths) = manifest_paths {
            write_manifest(&mut writer, paths);
        }

        writer.finish().unwrap();
    }

    fn write_ipa_with_explicit_directories(path: &Path) {
        let file = File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);

        let dir_opts = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
        writer.add_directory("Payload/", dir_opts).unwrap();
        writer.add_directory("Payload/Demo.app/", dir_opts).unwrap();

        writer
            .start_file(
                "Payload/Demo.app/DemoExec",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .unix_permissions(0o755),
            )
            .unwrap();
        writer.write_all(b"demo executable").unwrap();

        write_info_plist(&mut writer, "Payload/Demo.app/Info.plist");

        writer.finish().unwrap();
    }

    fn write_ipa_with_malformed_manifest(path: &Path) {
        let file = File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);

        writer
            .start_file(
                "Payload/Demo.app/DemoExec",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(b"demo executable").unwrap();

        write_info_plist(&mut writer, "Payload/Demo.app/Info.plist");
        write_malformed_manifest(&mut writer);

        writer.finish().unwrap();
    }

    fn write_ipa_with_nested_app_before_top_level(path: &Path) {
        let file = File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);

        write_info_plist_with_executable(
            &mut writer,
            "Payload/Demo.app/PlugIns/Clip.app/Info.plist",
            "ClipExec",
        );

        writer
            .start_file(
                "Payload/Demo.app/DemoExec",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(b"demo executable").unwrap();

        write_info_plist(&mut writer, "Payload/Demo.app/Info.plist");

        writer.finish().unwrap();
    }

    fn assert_zip_archives_equivalent(copy_patched: &Path, in_place_patched: &Path) {
        let mut zip_a = zip::ZipArchive::new(File::open(copy_patched).unwrap()).unwrap();
        let mut zip_b = zip::ZipArchive::new(File::open(in_place_patched).unwrap()).unwrap();

        assert_eq!(zip_a.len(), zip_b.len());
        assert_eq!(zip_a.comment(), zip_b.comment());

        for i in 0..zip_a.len() {
            let mut a = zip_a.by_index(i).unwrap();
            let mut b = zip_b.by_index(i).unwrap();
            assert_eq!(a.name(), b.name(), "entry {i} name mismatch");
            assert_eq!(a.is_dir(), b.is_dir(), "entry {} dir mismatch", a.name());
            assert_eq!(
                a.compression(),
                b.compression(),
                "entry {} compression mismatch",
                a.name()
            );
            assert_eq!(a.crc32(), b.crc32(), "entry {} crc32 mismatch", a.name());
            assert_eq!(a.size(), b.size(), "entry {} size mismatch", a.name());

            let mut bytes_a = Vec::new();
            let mut bytes_b = Vec::new();
            a.read_to_end(&mut bytes_a).unwrap();
            b.read_to_end(&mut bytes_b).unwrap();
            assert_eq!(bytes_a, bytes_b, "entry {} content mismatch", a.name());
        }

        // Also confirm inspect_ipa parses identical application metadata from both archives.
        let mut meta_a = crate::ipa::info::inspect_ipa(copy_patched).unwrap();
        let mut meta_b = crate::ipa::info::inspect_ipa(in_place_patched).unwrap();
        meta_a.file_size = 0;
        meta_b.file_size = 0;
        assert_eq!(meta_a, meta_b);

        // Verify local file headers in `in_place_patched` are strictly contiguous up to `PK\x01\x02`
        // with zero dead central-directory gap bytes (required by iOS StreamingZip / installd).
        let raw = std::fs::read(in_place_patched).unwrap();
        let mut offset = 0usize;
        for _ in 0..zip_b.len() {
            let sig = u32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap());
            assert_eq!(
                sig, ZIP_LOCAL_FILE_HEADER_SIG,
                "expected contiguous local file header at offset {offset}"
            );
            let flags = u16::from_le_bytes(raw[offset + 6..offset + 8].try_into().unwrap());
            let comp_size =
                u32::from_le_bytes(raw[offset + 18..offset + 22].try_into().unwrap()) as usize;
            let name_len =
                u16::from_le_bytes(raw[offset + 26..offset + 28].try_into().unwrap()) as usize;
            let extra_len =
                u16::from_le_bytes(raw[offset + 28..offset + 30].try_into().unwrap()) as usize;
            assert_eq!(
                flags & 0x0008,
                0,
                "test archive entries have no streaming data descriptor"
            );
            offset += 30 + name_len + extra_len + comp_size;
        }
        let cd_sig = u32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap());
        assert_eq!(
            cd_sig, ZIP_CENTRAL_DIR_HEADER_SIG,
            "central directory must start immediately after the last local entry"
        );
    }

    #[test]
    fn patches_ipa_without_explicit_app_directory_entry() {
        let src = temp_path("src-no-dir");
        let dest = temp_path("dest-no-dir");
        write_base_ipa(&src, None);

        patch_ipa(
            &src,
            &dest,
            &item_with_sinfs(vec![sinf(b"fallback-sinf")]),
            "user@example.com",
        )
        .unwrap();

        let file = File::open(&dest).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        archive
            .by_name("Payload/Demo.app/SC_Info/DemoExec.sinf")
            .unwrap();
        archive.by_name("iTunesMetadata.plist").unwrap();

        std::fs::remove_file(src).ok();
        std::fs::remove_file(dest).ok();
    }

    #[test]
    fn rejects_malformed_manifest_instead_of_fallback() {
        let src = temp_path("src-bad-manifest");
        let dest = temp_path("dest-bad-manifest");
        write_ipa_with_malformed_manifest(&src);

        let err = patch_ipa(
            &src,
            &dest,
            &item_with_sinfs(vec![sinf(b"fallback-sinf")]),
            "user@example.com",
        )
        .unwrap_err();

        assert!(err.to_string().contains("manifest plist"));

        std::fs::remove_file(src).ok();
        std::fs::remove_file(dest).ok();
    }

    #[test]
    fn rejects_manifest_sinf_count_mismatch() {
        let src = temp_path("src-mismatch");
        let dest = temp_path("dest-mismatch");
        write_base_ipa(&src, Some(&["SC_Info/DemoExec.sinf", "SC_Info/Extra.sinf"]));

        let err = patch_ipa(
            &src,
            &dest,
            &item_with_sinfs(vec![sinf(b"only-one")]),
            "user@example.com",
        )
        .unwrap_err();

        assert!(err.to_string().contains("sinf count mismatch"));

        std::fs::remove_file(src).ok();
        std::fs::remove_file(dest).ok();
    }

    #[test]
    fn failed_patch_leaves_no_dest_or_partial_file() {
        let src = temp_path("src-failed-atomic");
        let dest = temp_path("dest-failed-atomic");
        write_base_ipa(&src, Some(&["SC_Info/DemoExec.sinf", "SC_Info/Extra.sinf"]));

        patch_ipa(
            &src,
            &dest,
            &item_with_sinfs(vec![sinf(b"only-one")]),
            "user@example.com",
        )
        .unwrap_err();

        assert!(!dest.exists());
        assert!(!dest.with_extension("ipa.partial").exists());

        std::fs::remove_file(src).ok();
    }

    #[test]
    fn failed_patch_keeps_existing_dest_intact() {
        let src = temp_path("src-failed-keep");
        let dest = temp_path("dest-failed-keep");
        write_base_ipa(&src, Some(&["SC_Info/DemoExec.sinf", "SC_Info/Extra.sinf"]));
        std::fs::write(&dest, b"previous good ipa").unwrap();

        patch_ipa(
            &src,
            &dest,
            &item_with_sinfs(vec![sinf(b"only-one")]),
            "user@example.com",
        )
        .unwrap_err();

        assert_eq!(std::fs::read(&dest).unwrap(), b"previous good ipa");

        std::fs::remove_file(src).ok();
        std::fs::remove_file(dest).ok();
    }

    #[test]
    fn chooses_top_level_app_when_nested_app_appears_first() {
        let src = temp_path("src-nested-app-first");
        let dest = temp_path("dest-nested-app-first");
        write_ipa_with_nested_app_before_top_level(&src);

        patch_ipa(
            &src,
            &dest,
            &item_with_sinfs(vec![sinf(b"top-level-sinf")]),
            "user@example.com",
        )
        .unwrap();

        let file = File::open(&dest).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut top_level_sinf = archive
            .by_name("Payload/Demo.app/SC_Info/DemoExec.sinf")
            .unwrap();
        let mut data = Vec::new();
        top_level_sinf.read_to_end(&mut data).unwrap();
        drop(top_level_sinf);

        assert_eq!(data, b"top-level-sinf");
        assert!(
            archive
                .by_name("Payload/Demo.app/PlugIns/Clip.app/SC_Info/ClipExec.sinf")
                .is_err()
        );

        std::fs::remove_file(src).ok();
        std::fs::remove_file(dest).ok();
    }

    #[test]
    fn preserves_explicit_directory_entry_metadata() {
        let src = temp_path("src-explicit-dirs");
        let dest = temp_path("dest-explicit-dirs");
        write_ipa_with_explicit_directories(&src);

        patch_ipa(
            &src,
            &dest,
            &item_with_sinfs(vec![sinf(b"fallback-sinf")]),
            "user@example.com",
        )
        .unwrap();

        let file = File::open(&dest).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let app_dir = archive.by_name("Payload/Demo.app/").unwrap();

        assert_eq!(app_dir.unix_mode().unwrap() & 0o170000, 0o040000);
        assert_eq!(app_dir.unix_mode().unwrap() & 0o777, 0o755);

        std::fs::remove_file(src).ok();
        std::fs::remove_file(dest).ok();
    }

    #[test]
    fn raw_copies_existing_entries_and_preserves_metadata() {
        let src = temp_path("src-raw");
        let dest = temp_path("dest-raw");
        write_base_ipa(&src, None);

        patch_ipa(
            &src,
            &dest,
            &item_with_sinfs(vec![sinf(b"fallback-sinf")]),
            "user@example.com",
        )
        .unwrap();

        let file = File::open(&dest).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut executable = archive.by_name("Payload/Demo.app/DemoExec").unwrap();
        let mut data = Vec::new();
        executable.read_to_end(&mut data).unwrap();

        assert_eq!(data, b"demo executable");
        assert_eq!(executable.compression(), zip::CompressionMethod::Deflated);
        assert_eq!(executable.unix_mode().unwrap() & 0o777, 0o755);

        std::fs::remove_file(src).ok();
        std::fs::remove_file(dest).ok();
    }

    #[test]
    fn patch_ipa_in_place_matches_patch_ipa_for_fallback_and_manifest_sinfs() {
        // Case 1: Fallback via Info.plist CFBundleExecutable + explicit directory entries
        let src_a = temp_path("inplace-fallback-src");
        let copy_dest_a = temp_path("inplace-fallback-copy");
        let inplace_a = temp_path("inplace-fallback-target");
        write_ipa_with_explicit_directories(&src_a);
        std::fs::copy(&src_a, &inplace_a).unwrap();

        let item_a = item_with_sinfs(vec![sinf(b"fallback-sinf-payload")]);
        patch_ipa(&src_a, &copy_dest_a, &item_a, "user@example.com").unwrap();
        patch_ipa_in_place(&inplace_a, &item_a, "user@example.com").unwrap();
        assert_zip_archives_equivalent(&copy_dest_a, &inplace_a);

        // Verify explicit directory permissions in `inplace_a` were preserved bit-for-bit.
        let mut archive = zip::ZipArchive::new(File::open(&inplace_a).unwrap()).unwrap();
        {
            let app_dir = archive.by_name("Payload/Demo.app/").unwrap();
            assert_eq!(app_dir.unix_mode().unwrap() & 0o777, 0o755);
        }
        {
            let exec = archive.by_name("Payload/Demo.app/DemoExec").unwrap();
            assert_eq!(exec.unix_mode().unwrap() & 0o777, 0o755);
        }
        drop(archive);

        std::fs::remove_file(&src_a).ok();
        std::fs::remove_file(&copy_dest_a).ok();
        std::fs::remove_file(&inplace_a).ok();

        // Case 2: Multi-SINF Manifest.plist (main binary + App Extension framework)
        let src_b = temp_path("inplace-manifest-src");
        let copy_dest_b = temp_path("inplace-manifest-copy");
        let inplace_b = temp_path("inplace-manifest-target");
        write_base_ipa(
            &src_b,
            Some(&[
                "SC_Info/DemoExec.sinf",
                "PlugIns/Widget.appex/SC_Info/Widget.sinf",
            ]),
        );
        std::fs::copy(&src_b, &inplace_b).unwrap();

        let item_b = item_with_sinfs(vec![sinf(b"main-sinf-bytes"), sinf(b"widget-sinf-bytes")]);
        patch_ipa(&src_b, &copy_dest_b, &item_b, "multi@example.com").unwrap();
        patch_ipa_in_place(&inplace_b, &item_b, "multi@example.com").unwrap();
        assert_zip_archives_equivalent(&copy_dest_b, &inplace_b);

        std::fs::remove_file(&src_b).ok();
        std::fs::remove_file(&copy_dest_b).ok();
        std::fs::remove_file(&inplace_b).ok();
    }

    #[test]
    fn patch_ipa_in_place_leaves_original_archive_intact_on_validation_failure() {
        let inplace = temp_path("inplace-validation-fail");
        write_base_ipa(
            &inplace,
            Some(&["SC_Info/DemoExec.sinf", "SC_Info/Second.sinf"]),
        );
        let original_bytes = std::fs::read(&inplace).unwrap();

        let err = patch_ipa_in_place(
            &inplace,
            &item_with_sinfs(vec![sinf(b"only-one-sinf")]),
            "user@example.com",
        )
        .unwrap_err();
        assert!(err.to_string().contains("sinf count mismatch"));
        assert_eq!(std::fs::read(&inplace).unwrap(), original_bytes);

        // Rejects double-patching cleanly without corrupting the already-patched IPA.
        let ok_item = item_with_sinfs(vec![sinf(b"sinf-1"), sinf(b"sinf-2")]);
        patch_ipa_in_place(&inplace, &ok_item, "user@example.com").unwrap();
        let patched_bytes = std::fs::read(&inplace).unwrap();
        assert!(patch_ipa_in_place(&inplace, &ok_item, "user@example.com").is_err());
        assert_eq!(std::fs::read(&inplace).unwrap(), patched_bytes);

        std::fs::remove_file(&inplace).ok();
    }

    fn build_valid_test_xar(payload: &[u8]) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;

        let toc = format!(
            r#"<xar><toc><file id="1"><name>Distribution</name><data><offset>0</offset><length>{}</length></data></file></toc></xar>"#,
            payload.len()
        );
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(toc.as_bytes()).unwrap();
        let toc_compressed = encoder.finish().unwrap();

        let mut out = Vec::new();
        out.extend_from_slice(b"xar!");
        out.extend_from_slice(&28u16.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&(toc_compressed.len() as u64).to_be_bytes());
        out.extend_from_slice(&(toc.len() as u64).to_be_bytes());
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&toc_compressed);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn finalize_unencrypted_pkg_validates_xar_and_publishes_without_ipa_patching() {
        let partial = temp_path("macos-raw.pkg.partial");
        let dest = temp_path("macos-final.pkg");
        let valid_xar = build_valid_test_xar(b"macos-installer-pkg-payload");
        std::fs::write(&partial, &valid_xar).unwrap();

        let item = DownloadItem {
            url: "https://example.invalid/Xcode.pkg".into(),
            sinfs: Vec::new(),
            metadata: HashMap::new(),
        };

        finalize_downloaded_package_with_progress(
            &partial,
            &dest,
            &item,
            "mac@example.com",
            Platform::MacOS,
            PackageFormat::Pkg,
            None,
            None,
            |_, _| {},
        )
        .unwrap();

        assert!(!partial.exists());
        assert_eq!(std::fs::read(&dest).unwrap(), valid_xar);
        std::fs::remove_file(&dest).ok();
    }

    #[test]
    fn finalize_appletv_ipa_rejects_ios_slice_and_accepts_tvos_slice() {
        let write_platform_ipa = |path: &Path, supported_platform: &str| {
            let file = File::create(path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file(
                    "Payload/Demo.app/DemoExec",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            writer.write_all(b"tvos-or-ios-exec").unwrap();

            let mut info = plist::Dictionary::new();
            info.insert(
                "CFBundleExecutable".into(),
                plist::Value::String("DemoExec".into()),
            );
            info.insert(
                "CFBundleIdentifier".into(),
                plist::Value::String("com.example.demo".into()),
            );
            info.insert(
                "CFBundleShortVersionString".into(),
                plist::Value::String("1.0".into()),
            );
            info.insert(
                "CFBundleSupportedPlatforms".into(),
                plist::Value::Array(vec![plist::Value::String(supported_platform.into())]),
            );
            let mut buf = Vec::new();
            plist::to_writer_binary(&mut buf, &info).unwrap();
            writer
                .start_file(
                    "Payload/Demo.app/Info.plist",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            writer.write_all(&buf).unwrap();
            writer.finish().unwrap();
        };

        // 1. iPhoneOS slice must be rejected when AppleTV was requested.
        let wrong_partial = temp_path("tvos-wrong.ipa.partial");
        let wrong_dest = temp_path("tvos-wrong.ipa");
        write_platform_ipa(&wrong_partial, "iPhoneOS");

        let err = finalize_downloaded_package_with_progress(
            &wrong_partial,
            &wrong_dest,
            &item_with_sinfs(vec![sinf(b"sinf-bytes")]),
            "tv@example.com",
            Platform::AppleTV,
            PackageFormat::Ipa,
            None,
            None,
            |_, _| {},
        )
        .unwrap_err();
        assert!(err.to_string().contains("tvOS"));
        assert!(!wrong_dest.exists());

        // 2. AppleTVOS slice succeeds and receives iTunesMetadata.plist + SC_Info/*.sinf.
        let right_partial = temp_path("tvos-right.ipa.partial");
        let right_dest = temp_path("tvos-right.ipa");
        write_platform_ipa(&right_partial, "AppleTVOS");

        finalize_downloaded_package_with_progress(
            &right_partial,
            &right_dest,
            &item_with_sinfs(vec![sinf(b"tv-sinf-bytes")]),
            "tv@example.com",
            Platform::AppleTV,
            PackageFormat::Ipa,
            None,
            None,
            |_, _| {},
        )
        .unwrap();

        let meta = crate::ipa::info::inspect_ipa(&right_dest).unwrap();
        assert!(meta.has_sinf);
        assert_eq!(meta.platform, Some(Platform::AppleTV));
        std::fs::remove_file(&right_dest).ok();
    }

    #[test]
    fn finalize_keeps_partial_on_io_error_and_drops_it_on_corrupt_archive() {
        let item = item_with_sinfs(vec![sinf(b"sinf-bytes")]);
        let finalize = |partial: &Path, dest: &Path| {
            finalize_downloaded_package_with_progress(
                partial,
                dest,
                &item,
                "user@example.com",
                Platform::IPhone,
                PackageFormat::Ipa,
                None,
                None,
                |_, _| {},
            )
        };

        // 1. A write failure (here a read-only file) keeps the `.partial` for a retry.
        let partial = temp_path("finalize-io.ipa.partial");
        let dest = temp_path("finalize-io.ipa");
        write_base_ipa(&partial, None);
        let original_bytes = std::fs::read(&partial).unwrap();
        let writable = std::fs::metadata(&partial).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&partial, read_only).unwrap();

        // Privileged runs ignore the read-only bit; there is no write failure to observe then.
        if std::fs::OpenOptions::new()
            .write(true)
            .open(&partial)
            .is_err()
        {
            let err = finalize(&partial, &dest).unwrap_err();
            assert!(matches!(err, IpaError::Io(_)), "{err}");
            assert_eq!(std::fs::read(&partial).unwrap(), original_bytes);
            assert!(!dest.exists());
        }

        // Once the cause is fixed, the kept `.partial` finalizes without a re-download.
        std::fs::set_permissions(&partial, writable).unwrap();
        finalize(&partial, &dest).unwrap();
        assert!(!partial.exists());
        assert!(crate::ipa::info::inspect_ipa(&dest).unwrap().has_sinf);
        std::fs::remove_file(&dest).ok();

        // 2. A corrupt archive (manifest/sinf mismatch) cannot succeed on retry: it is deleted.
        let corrupt = temp_path("finalize-corrupt.ipa.partial");
        write_base_ipa(
            &corrupt,
            Some(&["SC_Info/DemoExec.sinf", "SC_Info/Extra.sinf"]),
        );
        let err = finalize(&corrupt, &dest).unwrap_err();
        assert!(!matches!(err, IpaError::Io(_)), "{err}");
        assert!(!corrupt.exists());
        assert!(!dest.exists());
    }

    #[test]
    fn prepare_staged_package_patches_in_place_without_renaming() {
        let partial = temp_path("staged-only.ipa.partial");
        let existing_dest = temp_path("staged-only.ipa");
        std::fs::write(&existing_dest, b"original-finished-package").unwrap();
        write_base_ipa(&partial, None);

        prepare_staged_package_with_progress(
            &partial,
            &item_with_sinfs(vec![sinf(b"staged-sinf")]),
            "user@example.com",
            Platform::IPhone,
            PackageFormat::Ipa,
            None,
            None,
            |_, _| {},
        )
        .unwrap();

        assert!(partial.exists());
        assert!(crate::ipa::info::inspect_ipa(&partial).unwrap().has_sinf);
        assert_eq!(
            std::fs::read(&existing_dest).unwrap(),
            b"original-finished-package"
        );

        std::fs::remove_file(&partial).ok();
        std::fs::remove_file(&existing_dest).ok();
    }

    #[test]
    fn mac_dp_info_prefers_id_zero_and_tolerates_additional_entries() {
        assert_eq!(mac_dp_info(&[]), None);
        assert_eq!(
            mac_dp_info(&[Sinf {
                id: 0,
                sinf: b"ios".to_vec(),
                dp_info: Vec::new(),
            }]),
            None
        );

        assert_eq!(
            mac_dp_info(&[
                Sinf {
                    id: 1,
                    sinf: Vec::new(),
                    dp_info: b"secondary".to_vec(),
                },
                Sinf {
                    id: 0,
                    sinf: Vec::new(),
                    dp_info: b"primary".to_vec(),
                },
            ]),
            Some(b"primary".to_vec())
        );

        // Falls back to the first non-empty entry when no `id == 0` exists.
        assert_eq!(
            mac_dp_info(&[
                Sinf {
                    id: 2,
                    sinf: Vec::new(),
                    dp_info: b"first".to_vec(),
                },
                Sinf {
                    id: 3,
                    sinf: Vec::new(),
                    dp_info: b"second".to_vec(),
                },
            ]),
            Some(b"first".to_vec())
        );
    }

    #[test]
    fn prepare_staged_macos_pkg_without_dp_info_rejects_encrypted_bytes_and_keeps_partial() {
        let partial = temp_path("encrypted-no-dpinfo.pkg.partial");
        let ciphertext = [0x5B, 0x08, 0x58, 0xAC, 0x61, 0xDD].repeat(8);
        std::fs::write(&partial, &ciphertext).unwrap();

        let err = prepare_staged_package_with_progress(
            &partial,
            &item_with_sinfs(Vec::new()),
            "mac@example.com",
            Platform::MacOS,
            PackageFormat::Pkg,
            None,
            None,
            |_, _| {},
        )
        .unwrap_err();
        assert!(err.to_string().contains("dpInfo"), "{err}");
        assert_eq!(std::fs::read(&partial).unwrap(), ciphertext);
        std::fs::remove_file(&partial).ok();
    }

    #[test]
    fn prepare_staged_macos_pkg_decrypts_stream_and_reports_progress() {
        let partial = temp_path("decrypt-ok.pkg.partial");
        let decrypted_stage = decrypted_stage_path(&partial);
        let plaintext = build_valid_test_xar(&vec![0x42u8; 40_000]);
        let ciphertext: Vec<u8> = plaintext.iter().map(|b| b ^ 0xA5).collect();
        std::fs::write(&partial, &ciphertext).unwrap();

        let mut progress = Vec::new();
        prepare_staged_macos_pkg_with_decrypt(
            &partial,
            Some(|chunk: &mut [u8]| {
                for b in chunk.iter_mut() {
                    *b ^= 0xA5;
                }
                Ok(())
            }),
            None,
            |done, total| progress.push((done, total)),
        )
        .unwrap();

        assert!(!decrypted_stage.exists());
        assert_eq!(std::fs::read(&partial).unwrap(), plaintext);
        assert_eq!(
            progress.last().copied(),
            Some((plaintext.len() as u64, plaintext.len() as u64))
        );
        assert!(progress.len() >= 2);
        std::fs::remove_file(&partial).ok();
    }

    #[test]
    fn prepare_staged_macos_pkg_fast_fails_on_first_chunk_and_keeps_partial() {
        let partial = temp_path("decrypt-bad-key.pkg.partial");
        let decrypted_stage = decrypted_stage_path(&partial);
        let ciphertext = vec![0x77u8; 3 * crate::sap::machine::store_agent::STORE_AGENT_CHUNK_SIZE];
        std::fs::write(&partial, &ciphertext).unwrap();

        let mut chunks_seen = 0usize;
        let err = prepare_staged_macos_pkg_with_decrypt(
            &partial,
            Some(|chunk: &mut [u8]| {
                chunks_seen += 1;
                for b in chunk.iter_mut() {
                    *b ^= 0x11;
                }
                Ok(())
            }),
            None,
            |_, _| {},
        )
        .unwrap_err();

        assert!(err.to_string().contains("XAR header"), "{err}");
        assert_eq!(chunks_seen, 1, "must fail fast on the first 32 KiB chunk");
        assert!(!decrypted_stage.exists());
        assert_eq!(
            std::fs::read(&partial).unwrap(),
            ciphertext,
            "original .partial must be preserved"
        );
        std::fs::remove_file(&partial).ok();
    }

    #[test]
    fn prepare_staged_macos_pkg_keeps_partial_on_cancel_and_post_validation_error() {
        // 1. Cancellation cleans up `.partial.decrypted` and keeps `.partial`.
        let partial = temp_path("decrypt-cancel.pkg.partial");
        let decrypted_stage = decrypted_stage_path(&partial);
        let plaintext = build_valid_test_xar(&vec![0x11u8; 70_000]);
        let ciphertext: Vec<u8> = plaintext.iter().map(|b| b ^ 0x5A).collect();
        std::fs::write(&partial, &ciphertext).unwrap();

        let cancel = CancellationToken::new();
        let err = prepare_staged_macos_pkg_with_decrypt(
            &partial,
            Some(|chunk: &mut [u8]| {
                for b in chunk.iter_mut() {
                    *b ^= 0x5A;
                }
                cancel.cancel();
                Ok(())
            }),
            Some(&cancel),
            |_, _| {},
        )
        .unwrap_err();
        assert!(err.to_string().contains("cancelled"), "{err}");
        assert!(!decrypted_stage.exists());
        assert_eq!(std::fs::read(&partial).unwrap(), ciphertext);
        std::fs::remove_file(&partial).ok();

        // 2. Post-stream XAR validation failure (valid header, truncated heap) keeps `.partial`.
        let trunc_partial = temp_path("decrypt-truncated.pkg.partial");
        let trunc_decrypted = decrypted_stage_path(&trunc_partial);
        let full_xar = build_valid_test_xar(&vec![0x22u8; 4096]);
        let truncated_plain = &full_xar[..full_xar.len() - 1024];
        let truncated_cipher: Vec<u8> = truncated_plain.iter().map(|b| b ^ 0x33).collect();
        std::fs::write(&trunc_partial, &truncated_cipher).unwrap();

        let err = prepare_staged_macos_pkg_with_decrypt(
            &trunc_partial,
            Some(|chunk: &mut [u8]| {
                for b in chunk.iter_mut() {
                    *b ^= 0x33;
                }
                Ok(())
            }),
            None,
            |_, _| {},
        )
        .unwrap_err();
        assert!(err.to_string().contains("XAR validation"), "{err}");
        assert!(!trunc_decrypted.exists());
        assert_eq!(std::fs::read(&trunc_partial).unwrap(), truncated_cipher);
        std::fs::remove_file(&trunc_partial).ok();
    }

    #[test]
    fn prepare_staged_macos_pkg_skips_redecrypt_when_partial_is_already_plaintext_xar() {
        let partial = temp_path("already-plaintext.pkg.partial");
        let plaintext = build_valid_test_xar(b"already-decrypted-before-crash");
        std::fs::write(&partial, &plaintext).unwrap();

        let mut calls = 0usize;
        prepare_staged_macos_pkg_with_decrypt(
            &partial,
            Some(|_chunk: &mut [u8]| {
                calls += 1;
                Ok(())
            }),
            None,
            |_, _| {},
        )
        .unwrap();

        assert_eq!(
            calls, 0,
            "already-valid plaintext XAR must not be decrypted again"
        );
        assert_eq!(std::fs::read(&partial).unwrap(), plaintext);
        std::fs::remove_file(&partial).ok();
    }
}
