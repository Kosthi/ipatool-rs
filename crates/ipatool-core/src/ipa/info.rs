use std::io::Read;
use std::path::Path;

use serde::Serialize;

use crate::error::IpaError;
use crate::model::Platform;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IpaMetadata {
    pub display_name: String,
    pub bundle_id: String,
    pub bundle_version: String,
    pub build_version: Option<String>,
    pub file_size: u64,
    pub apple_id: Option<String>,
    pub external_version_id: Option<u64>,
    pub has_sinf: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
}

pub fn inspect_ipa(path: &Path) -> Result<IpaMetadata, IpaError> {
    let file = std::fs::File::open(path)?;
    let file_size = file.metadata()?.len();
    let mut zip = zip::ZipArchive::new(file)?;

    let mut info_plist_entry_name: Option<(String, String)> = None;
    let mut has_itunes_metadata = false;
    let mut has_sinf = false;

    for i in 0..zip.len() {
        let name = zip.by_index(i)?.name().to_string();
        if name == "iTunesMetadata.plist" {
            has_itunes_metadata = true;
            continue;
        }
        let Some(rest) = name.strip_prefix("Payload/") else {
            continue;
        };
        let Some((app_dir_name, inner_path)) = rest.split_once('/') else {
            continue;
        };
        if !app_dir_name.ends_with(".app") {
            continue;
        }
        if inner_path == "Info.plist" && info_plist_entry_name.is_none() {
            let stem = app_dir_name.trim_end_matches(".app").to_string();
            info_plist_entry_name = Some((name, stem));
        } else if inner_path.starts_with("SC_Info/") && inner_path.ends_with(".sinf") {
            has_sinf = true;
        }
    }

    let (info_plist_path, app_folder_stem) = info_plist_entry_name
        .ok_or_else(|| IpaError::Other("no Payload/<App>.app/Info.plist found in IPA".into()))?;

    let info_dict = read_plist_dict(&mut zip, &info_plist_path)
        .map_err(|e| IpaError::Other(format!("failed to parse {info_plist_path}: {e}")))?;

    let itunes_dict = if has_itunes_metadata {
        read_plist_dict(&mut zip, "iTunesMetadata.plist").ok()
    } else {
        None
    };

    let bundle_id = info_dict
        .get("CFBundleIdentifier")
        .and_then(|v| v.as_string())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| {
            itunes_dict
                .as_ref()
                .and_then(|d| d.get("softwareVersionBundleId"))
                .and_then(|v| v.as_string())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        })
        .ok_or_else(|| IpaError::Other("missing CFBundleIdentifier in Info.plist".into()))?;

    let build_version = non_empty_str(&info_dict, "CFBundleVersion").map(String::from);

    let bundle_version = non_empty_str(&info_dict, "CFBundleShortVersionString")
        .or_else(|| {
            itunes_dict
                .as_ref()
                .and_then(|d| non_empty_str(d, "bundleShortVersionString"))
        })
        .or(build_version.as_deref())
        .unwrap_or("1.0")
        .to_string();

    let display_name = usable_display_name(&info_dict, "CFBundleDisplayName")
        .or_else(|| {
            itunes_dict
                .as_ref()
                .and_then(|d| usable_display_name(d, "itemName"))
        })
        .or_else(|| usable_display_name(&info_dict, "CFBundleName"))
        .unwrap_or(&app_folder_stem)
        .to_string();

    let apple_id = itunes_dict.as_ref().and_then(apple_id_from_itunes_dict);

    let external_version_id = itunes_dict
        .as_ref()
        .and_then(|d| d.get("softwareVersionExternalIdentifier"))
        .and_then(|v| v.as_unsigned_integer());

    let platform = Platform::detect_from_info_plist(&info_dict);

    Ok(IpaMetadata {
        display_name,
        bundle_id,
        bundle_version,
        build_version,
        file_size,
        apple_id,
        external_version_id,
        has_sinf,
        platform,
    })
}

/// Reads the `apple-id` (or fallback `userName`) string from `iTunesMetadata.plist` inside an `.ipa` archive.
///
/// Looks up `iTunesMetadata.plist` in `O(1)` via the ZIP central directory, trims surrounding
/// whitespace, and returns `None` when the file is missing, unreadable, malformed, or lacks an
/// Apple ID field.
pub fn read_ipa_apple_id(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut zip = zip::ZipArchive::new(file).ok()?;
    let dict = read_plist_dict(&mut zip, "iTunesMetadata.plist").ok()?;
    apple_id_from_itunes_dict(&dict)
}

fn apple_id_from_itunes_dict(dict: &plist::Dictionary) -> Option<String> {
    non_empty_str(dict, "apple-id")
        .or_else(|| non_empty_str(dict, "userName"))
        .or_else(|| {
            dict.iter()
                .find(|(k, _)| {
                    k.eq_ignore_ascii_case("apple-id") || k.eq_ignore_ascii_case("userName")
                })
                .and_then(|(_, v)| v.as_string())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(String::from)
}

fn read_plist_dict(
    zip: &mut zip::ZipArchive<std::fs::File>,
    entry_name: &str,
) -> Result<plist::Dictionary, String> {
    let entry = zip.by_name(entry_name).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    entry
        .take(8 * 1024 * 1024)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    plist::from_bytes(&buf).map_err(|e| e.to_string())
}

fn non_empty_str<'a>(dict: &'a plist::Dictionary, key: &str) -> Option<&'a str> {
    dict.get(key)
        .and_then(|v| v.as_string())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn usable_display_name<'a>(dict: &'a plist::Dictionary, key: &str) -> Option<&'a str> {
    non_empty_str(dict, key).filter(|s| !s.contains("$(") && !s.contains("${"))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn write_test_ipa(
        path: &Path,
        info: &plist::Dictionary,
        itunes_meta: Option<&plist::Dictionary>,
        with_sinf: bool,
    ) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);

        let mut info_bytes = Vec::new();
        plist::to_writer_binary(&mut info_bytes, info).unwrap();
        zip.start_file("Payload/DemoApp.app/Info.plist", opts)
            .unwrap();
        zip.write_all(&info_bytes).unwrap();

        if with_sinf {
            zip.start_file("Payload/DemoApp.app/SC_Info/DemoApp.sinf", opts)
                .unwrap();
            zip.write_all(b"sinf-bytes").unwrap();
        }

        if let Some(meta) = itunes_meta {
            let mut meta_bytes = Vec::new();
            plist::to_writer_binary(&mut meta_bytes, meta).unwrap();
            zip.start_file("iTunesMetadata.plist", opts).unwrap();
            zip.write_all(&meta_bytes).unwrap();
        }

        zip.finish().unwrap();
    }

    #[test]
    fn extracts_metadata_from_patched_app_store_ipa() {
        let tmp =
            std::env::temp_dir().join(format!("ipatool_info_test_{}.ipa", std::process::id()));

        let mut info = plist::Dictionary::new();
        info.insert(
            "CFBundleIdentifier".into(),
            plist::Value::String("com.example.demo".into()),
        );
        info.insert(
            "CFBundleShortVersionString".into(),
            plist::Value::String("2.4.1".into()),
        );
        info.insert(
            "CFBundleVersion".into(),
            plist::Value::String("2410".into()),
        );
        info.insert(
            "CFBundleDisplayName".into(),
            plist::Value::String("$(PRODUCT_NAME)".into()),
        );

        let mut meta = plist::Dictionary::new();
        meta.insert(
            "itemName".into(),
            plist::Value::String("Demo Super App".into()),
        );
        meta.insert(
            "apple-id".into(),
            plist::Value::String("user@example.com".into()),
        );
        meta.insert(
            "softwareVersionExternalIdentifier".into(),
            plist::Value::Integer(854321000u64.into()),
        );

        write_test_ipa(&tmp, &info, Some(&meta), true);

        let parsed = inspect_ipa(&tmp).unwrap();
        std::fs::remove_file(&tmp).ok();

        assert_eq!(parsed.display_name, "Demo Super App");
        assert_eq!(parsed.bundle_id, "com.example.demo");
        assert_eq!(parsed.bundle_version, "2.4.1");
        assert_eq!(parsed.build_version.as_deref(), Some("2410"));
        assert_eq!(parsed.apple_id.as_deref(), Some("user@example.com"));
        assert_eq!(parsed.external_version_id, Some(854321000));
        assert!(parsed.has_sinf);
        assert!(parsed.file_size > 0);
    }

    #[test]
    fn read_ipa_apple_id_handles_valid_missing_and_corrupt_archives() {
        let base =
            std::env::temp_dir().join(format!("ipatool_read_apple_id_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);

        // 1. Valid IPA with trimmed whitespace and mixed-case `apple-id` key/value.
        let valid_ipa = base.join("valid.ipa");
        {
            let mut zip_buf = std::io::Cursor::new(Vec::new());
            {
                let mut zip = zip::ZipWriter::new(&mut zip_buf);
                let mut meta = plist::Dictionary::new();
                meta.insert(
                    "Apple-ID".into(),
                    plist::Value::String("  Alice@Example.COM \n".into()),
                );
                let mut plist_bytes = Vec::new();
                plist::to_writer_binary(&mut plist_bytes, &meta).unwrap();
                zip.start_file("iTunesMetadata.plist", opts).unwrap();
                zip.write_all(&plist_bytes).unwrap();
                zip.finish().unwrap();
            }
            std::fs::write(&valid_ipa, zip_buf.into_inner()).unwrap();
        }
        assert_eq!(
            crate::ipa::read_ipa_apple_id(&valid_ipa).as_deref(),
            Some("Alice@Example.COM")
        );

        // 2. Valid ZIP + `iTunesMetadata.plist` missing `apple-id` (or blank whitespace).
        let missing_field_ipa = base.join("missing_apple_id.ipa");
        {
            let mut zip_buf = std::io::Cursor::new(Vec::new());
            {
                let mut zip = zip::ZipWriter::new(&mut zip_buf);
                let mut meta = plist::Dictionary::new();
                meta.insert("itemName".into(), plist::Value::String("Demo".into()));
                let mut plist_bytes = Vec::new();
                plist::to_writer_xml(&mut plist_bytes, &meta).unwrap();
                zip.start_file("iTunesMetadata.plist", opts).unwrap();
                zip.write_all(&plist_bytes).unwrap();
                zip.finish().unwrap();
            }
            std::fs::write(&missing_field_ipa, zip_buf.into_inner()).unwrap();
        }
        assert_eq!(crate::ipa::read_ipa_apple_id(&missing_field_ipa), None);

        let blank_field_ipa = base.join("blank_apple_id.ipa");
        {
            let mut zip_buf = std::io::Cursor::new(Vec::new());
            {
                let mut zip = zip::ZipWriter::new(&mut zip_buf);
                let mut meta = plist::Dictionary::new();
                meta.insert("apple-id".into(), plist::Value::String("   \t ".into()));
                let mut plist_bytes = Vec::new();
                plist::to_writer_binary(&mut plist_bytes, &meta).unwrap();
                zip.start_file("iTunesMetadata.plist", opts).unwrap();
                zip.write_all(&plist_bytes).unwrap();
                zip.finish().unwrap();
            }
            std::fs::write(&blank_field_ipa, zip_buf.into_inner()).unwrap();
        }
        assert_eq!(crate::ipa::read_ipa_apple_id(&blank_field_ipa), None);

        // 3. Valid ZIP without `iTunesMetadata.plist` at all.
        let no_meta_ipa = base.join("no_metadata.ipa");
        {
            let mut zip_buf = std::io::Cursor::new(Vec::new());
            {
                let mut zip = zip::ZipWriter::new(&mut zip_buf);
                zip.start_file("Payload/App.app/Info.plist", opts).unwrap();
                zip.write_all(b"dummy").unwrap();
                zip.finish().unwrap();
            }
            std::fs::write(&no_meta_ipa, zip_buf.into_inner()).unwrap();
        }
        assert_eq!(crate::ipa::read_ipa_apple_id(&no_meta_ipa), None);

        // 4. Corrupt non-ZIP file and nonexistent path silently degrade to `None`.
        let corrupt_ipa = base.join("corrupt.ipa");
        std::fs::write(&corrupt_ipa, b"definitely not a zip archive").unwrap();
        assert_eq!(crate::ipa::read_ipa_apple_id(&corrupt_ipa), None);
        assert_eq!(
            crate::ipa::read_ipa_apple_id(&base.join("nonexistent.ipa")),
            None
        );

        // 5. Fallback to `userName` when `apple-id` is absent.
        let username_ipa = base.join("username_fallback.ipa");
        {
            let mut zip_buf = std::io::Cursor::new(Vec::new());
            {
                let mut zip = zip::ZipWriter::new(&mut zip_buf);
                let mut meta = plist::Dictionary::new();
                meta.insert(
                    "userName".into(),
                    plist::Value::String(" fallback@example.jp ".into()),
                );
                let mut plist_bytes = Vec::new();
                plist::to_writer_binary(&mut plist_bytes, &meta).unwrap();
                zip.start_file("iTunesMetadata.plist", opts).unwrap();
                zip.write_all(&plist_bytes).unwrap();
                zip.finish().unwrap();
            }
            std::fs::write(&username_ipa, zip_buf.into_inner()).unwrap();
        }
        assert_eq!(
            crate::ipa::read_ipa_apple_id(&username_ipa).as_deref(),
            Some("fallback@example.jp")
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
