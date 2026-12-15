//! Minimal XAR reader.
//!
//! Only enough of the format to locate one entry's raw bytes in the archive
//! heap: a 28-byte header, a zlib-compressed XML table of contents, then the
//! heap itself. Entries are read by HTTP range request rather than downloaded,
//! so nothing here streams the archive.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::error::{ClientError, IpaError};

const MAGIC: &[u8; 4] = b"xar!";
pub const HEADER_LEN: usize = 28;
const MAX_TOC_COMPRESSED: u64 = 64 << 20;

/// A table-of-contents entry, with `offset` relative to the start of the heap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub offset: u64,
    pub length: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct Header {
    pub size: u64,
    pub toc_compressed: u64,
    pub toc_uncompressed: u64,
    pub checksum_alg: u32,
}

impl Header {
    /// Absolute offset of the archive heap.
    pub fn heap(&self) -> u64 {
        self.size + self.toc_compressed
    }
}

pub fn parse_header(data: &[u8]) -> Result<Header, ClientError> {
    parse_header_reason(data).map_err(ClientError::Sap)
}

fn parse_header_reason(data: &[u8]) -> Result<Header, String> {
    if data.len() < HEADER_LEN {
        return Err(format!(
            "XAR header is {} bytes, expected at least {HEADER_LEN}",
            data.len()
        ));
    }

    if &data[0..4] != MAGIC {
        return Err("not a XAR archive".into());
    }

    let size = u16::from_be_bytes([data[4], data[5]]) as u64;
    let toc_compressed = u64::from_be_bytes(data[8..16].try_into().unwrap());
    let toc_uncompressed = u64::from_be_bytes(data[16..24].try_into().unwrap());
    let checksum_alg = u32::from_be_bytes(data[24..28].try_into().unwrap());

    if size < HEADER_LEN as u64 {
        return Err(format!("XAR header size {size} is too small"));
    }

    Ok(Header {
        size,
        toc_compressed,
        toc_uncompressed,
        checksum_alg,
    })
}

/// Validates a XAR archive header prefix against the total archive length
/// `archive_len`, suitable for fast-failing after decrypting the first chunk.
pub fn validate_header_prefix(prefix: &[u8], archive_len: u64) -> Result<Header, String> {
    let header = parse_header_reason(prefix)?;
    if header.toc_compressed == 0 || header.toc_compressed > MAX_TOC_COMPRESSED {
        return Err(format!(
            "XAR table of contents compressed size {} is invalid",
            header.toc_compressed
        ));
    }
    let heap = header
        .size
        .checked_add(header.toc_compressed)
        .ok_or_else(|| "XAR header range overflows".to_string())?;
    if heap > archive_len {
        return Err(format!(
            "XAR table of contents ends at {heap}, past file size {archive_len}"
        ));
    }
    Ok(header)
}

/// Validates that `path` is a structurally sound XAR archive (`.pkg`):
/// checks the `xar!` magic, header bounds, zlib-compressed XML TOC,
/// `toc_uncompressed` length, presence of at least one `<file>` entry,
/// and heap bounds for every entry.
pub fn validate_archive(path: &Path) -> Result<(), IpaError> {
    let mut file = std::fs::File::open(path)?;
    let file_len = file.metadata()?.len();

    if file_len < HEADER_LEN as u64 {
        return Err(IpaError::Other(format!(
            "XAR archive is {file_len} bytes, expected at least {HEADER_LEN}"
        )));
    }

    let mut header_buf = [0u8; HEADER_LEN];
    file.read_exact(&mut header_buf)?;
    let header = validate_header_prefix(&header_buf, file_len).map_err(IpaError::Other)?;
    let heap = header.heap();

    file.seek(SeekFrom::Start(header.size))?;
    let mut toc_compressed = vec![0u8; header.toc_compressed as usize];
    file.read_exact(&mut toc_compressed)?;

    let toc = inflate_toc_reason(&toc_compressed).map_err(IpaError::Other)?;
    if header.toc_uncompressed != 0 && toc.len() as u64 != header.toc_uncompressed {
        return Err(IpaError::Other(format!(
            "XAR table of contents decompressed to {} bytes, header declared {}",
            toc.len(),
            header.toc_uncompressed
        )));
    }

    let heap_len = file_len - heap;
    let mut reader = Reader::from_reader(toc.as_slice());
    let mut path_stack: Vec<String> = Vec::new();
    let mut file_count = 0usize;
    let mut in_file_data = false;
    let mut cur_offset: Option<u64> = None;
    let mut cur_length: Option<u64> = None;
    let mut buffer = Vec::new();

    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|e| IpaError::Other(format!("parse XAR table of contents: {e}")))?;

        match event {
            Event::Start(tag) => {
                let name = String::from_utf8_lossy(tag.name().as_ref()).into_owned();
                if name == "file" {
                    file_count += 1;
                }
                path_stack.push(name);
                if path_suffix(&path_stack).as_slice() == ["file", "data"] {
                    in_file_data = true;
                    cur_offset = None;
                    cur_length = None;
                }
            }
            Event::End(tag) => {
                let name = String::from_utf8_lossy(tag.name().as_ref()).into_owned();
                if name == "data" && in_file_data {
                    in_file_data = false;
                    if let (Some(offset), Some(length)) = (cur_offset, cur_length) {
                        let end = offset
                            .checked_add(length)
                            .ok_or_else(|| IpaError::Other("XAR entry range overflows".into()))?;
                        if end > heap_len {
                            return Err(IpaError::Other(format!(
                                "XAR entry ends at heap offset {end}, past heap size {heap_len}"
                            )));
                        }
                    }
                }
                path_stack.pop();
            }
            Event::Text(text) => {
                let value = text
                    .unescape()
                    .map_err(|e| IpaError::Other(format!("decode XAR text: {e}")))?;
                let trimmed = value.trim();
                match path_suffix(&path_stack).as_slice() {
                    ["data", "offset"] if in_file_data => cur_offset = trimmed.parse().ok(),
                    ["data", "length"] if in_file_data => cur_length = trimmed.parse().ok(),
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }

    if file_count == 0 {
        return Err(IpaError::Other(
            "XAR archive table of contents contains no files".into(),
        ));
    }

    Ok(())
}

fn inflate_toc_reason(compressed: &[u8]) -> Result<Vec<u8>, String> {
    let mut toc = Vec::new();
    flate2::read::ZlibDecoder::new(compressed)
        .read_to_end(&mut toc)
        .map_err(|e| format!("decompress XAR table of contents: {e}"))?;

    Ok(toc)
}

pub fn inflate_toc(compressed: &[u8]) -> Result<Vec<u8>, ClientError> {
    inflate_toc_reason(compressed).map_err(ClientError::Sap)
}

/// Finds a top-level-or-nested entry by name. Entries nest, and only the
/// innermost `<data>` belongs to the file that encloses it, so this tracks a
/// stack rather than scanning the document flat.
pub fn find_entry(toc: &[u8], wanted: &str) -> Result<Entry, ClientError> {
    #[derive(Default)]
    struct Pending {
        name: Option<String>,
        offset: Option<u64>,
        length: Option<u64>,
    }

    let mut reader = Reader::from_reader(toc);
    let mut stack: Vec<Pending> = Vec::new();
    let mut path: Vec<String> = Vec::new();
    let mut buffer = Vec::new();

    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|e| ClientError::Sap(format!("parse XAR table of contents: {e}")))?;

        match event {
            Event::Start(tag) => {
                let name = String::from_utf8_lossy(tag.name().as_ref()).into_owned();
                if name == "file" {
                    stack.push(Pending::default());
                }
                path.push(name);
            }
            Event::End(tag) => {
                let name = String::from_utf8_lossy(tag.name().as_ref()).into_owned();
                path.pop();

                if name == "file"
                    && let Some(pending) = stack.pop()
                    && pending.name.as_deref() == Some(wanted)
                    && let (Some(offset), Some(length)) = (pending.offset, pending.length)
                {
                    return Ok(Entry {
                        name: wanted.to_string(),
                        offset,
                        length,
                    });
                }
            }
            Event::Text(text) => {
                let Some(pending) = stack.last_mut() else {
                    continue;
                };

                let value = text
                    .unescape()
                    .map_err(|e| ClientError::Sap(format!("decode XAR text: {e}")))?
                    .into_owned();

                match path_suffix(&path).as_slice() {
                    ["file", "name"] => pending.name = Some(value),
                    ["data", "offset"] => pending.offset = value.parse().ok(),
                    ["data", "length"] => pending.length = value.parse().ok(),
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }

        buffer.clear();
    }

    Err(ClientError::Sap(format!(
        "XAR archive has no entry named {wanted}"
    )))
}

fn path_suffix(path: &[String]) -> Vec<&str> {
    path.iter()
        .rev()
        .take(2)
        .rev()
        .map(String::as_str)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_header() {
        let mut data = vec![0u8; HEADER_LEN];
        data[0..4].copy_from_slice(MAGIC);
        data[4..6].copy_from_slice(&28u16.to_be_bytes());
        data[8..16].copy_from_slice(&4259u64.to_be_bytes());

        let header = parse_header(&data).unwrap();
        assert_eq!(header.size, 28);
        assert_eq!(header.toc_compressed, 4259);
        assert_eq!(header.heap(), 4287);
    }

    #[test]
    fn rejects_foreign_archive() {
        assert!(parse_header(&[0u8; HEADER_LEN]).is_err());
    }

    /// Mirrors the shape of the real update package: a nested `Payload` whose
    /// sibling entries carry their own `<data>` blocks.
    #[test]
    fn finds_nested_entry_without_crossing_siblings() {
        let toc = br#"<xar><toc>
            <file id="1">
                <name>Distribution</name>
                <data><offset>10</offset><length>20</length></data>
            </file>
            <file id="2">
                <name>package.pkg</name>
                <file id="3">
                    <name>Payload</name>
                    <data><offset>4175029</offset><length>1271969659</length></data>
                </file>
                <file id="4">
                    <name>Bom</name>
                    <data><offset>9492</offset><length>4123602</length></data>
                </file>
            </file>
        </toc></xar>"#;

        assert_eq!(
            find_entry(toc, "Payload").unwrap(),
            Entry {
                name: "Payload".to_string(),
                offset: 4175029,
                length: 1271969659,
            }
        );
    }

    #[test]
    fn reports_missing_entry() {
        let toc = br#"<xar><toc><file><name>Bom</name>
            <data><offset>1</offset><length>2</length></data></file></toc></xar>"#;

        assert!(find_entry(toc, "Payload").is_err());
    }

    fn build_xar_with_header_size(
        header_size: u16,
        toc_xml: &[u8],
        declared_uncompressed: Option<u64>,
        heap_payload: &[u8],
        checksum_alg: u32,
    ) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write;

        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(toc_xml).unwrap();
        let toc_compressed = encoder.finish().unwrap();

        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&header_size.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&(toc_compressed.len() as u64).to_be_bytes());
        out.extend_from_slice(
            &declared_uncompressed
                .unwrap_or(toc_xml.len() as u64)
                .to_be_bytes(),
        );
        out.extend_from_slice(&checksum_alg.to_be_bytes());
        if (header_size as usize) > HEADER_LEN {
            out.resize(header_size as usize, 0);
        }
        out.extend_from_slice(&toc_compressed);
        out.extend_from_slice(heap_payload);
        out
    }

    fn build_xar(toc_xml: &[u8], heap_payload: &[u8], checksum_alg: u32) -> Vec<u8> {
        build_xar_with_header_size(HEADER_LEN as u16, toc_xml, None, heap_payload, checksum_alg)
    }

    fn temp_xar(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("ipatool-xar-test-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn validate_archive_accepts_nested_files_sha1_and_extended_header() {
        let toc = br#"<xar><toc>
            <checksum style="sha1"><offset>0</offset><size>20</size></checksum>
            <file id="1">
                <name>Distribution</name>
                <data><offset>20</offset><length>5</length></data>
            </file>
            <file id="2">
                <name>app.pkg</name>
                <ea><name>com.apple.quarantine</name><offset>0</offset><length>999999</length></ea>
                <file id="3">
                    <name>Payload</name>
                    <data><offset>25</offset><length>4</length></data>
                </file>
            </file>
        </toc></xar>"#;

        let heap = vec![0u8; 29];

        // SHA-1 legacy archive with standard 28-byte header.
        let sha1_path = temp_xar("valid-sha1.pkg", &build_xar(toc, &heap, 1));
        validate_archive(&sha1_path).unwrap();
        let _ = std::fs::remove_file(&sha1_path);

        // SHA-256 archive with extended header (header.size > 28).
        let ext_archive = build_xar_with_header_size(36, toc, None, &heap, 3);
        let ext_path = temp_xar("valid-ext.pkg", &ext_archive);
        validate_archive(&ext_path).unwrap();
        let _ = std::fs::remove_file(&ext_path);
    }

    #[test]
    fn validate_header_prefix_fast_fails_bad_magic_and_truncated_archive() {
        let toc = br#"<xar><toc><file id="1"><name>A</name><data><offset>0</offset><length>4</length></data></file></toc></xar>"#;
        let archive = build_xar(toc, b"1234", 1);

        assert!(validate_header_prefix(&archive[..HEADER_LEN], archive.len() as u64).is_ok());
        assert!(validate_header_prefix(&archive[..HEADER_LEN], HEADER_LEN as u64).is_err());
        assert!(validate_header_prefix(&[0x5Bu8; 64], 1024).is_err());
    }

    #[test]
    fn validate_archive_rejects_encrypted_or_corrupt_pkg() {
        let path = temp_xar(
            "encrypted.pkg",
            &[0x5B, 0x08, 0x58, 0xAC, 0x61, 0xDD].repeat(10),
        );
        assert!(validate_archive(&path).is_err());
        let _ = std::fs::remove_file(&path);

        // Out-of-bounds heap entry (e.g. truncated download).
        let oob_toc = br#"<xar><toc><file id="1"><name>Payload</name><data><offset>0</offset><length>9999</length></data></file></toc></xar>"#;
        let oob_path = temp_xar("oob.pkg", &build_xar(oob_toc, b"short", 0));
        assert!(validate_archive(&oob_path).is_err());
        let _ = std::fs::remove_file(&oob_path);

        // Declared toc_uncompressed mismatch.
        let valid_toc = br#"<xar><toc><file id="1"><name>Distribution</name><data><offset>0</offset><length>4</length></data></file></toc></xar>"#;
        let bad_uncompressed =
            build_xar_with_header_size(HEADER_LEN as u16, valid_toc, Some(9999), b"1234", 1);
        let bad_len_path = temp_xar("bad-toc-len.pkg", &bad_uncompressed);
        assert!(validate_archive(&bad_len_path).is_err());
        let _ = std::fs::remove_file(&bad_len_path);

        // Empty TOC without any files.
        let empty_toc = br#"<xar><toc></toc></xar>"#;
        let empty_path = temp_xar("empty.pkg", &build_xar(empty_toc, b"", 0));
        assert!(validate_archive(&empty_path).is_err());
        let _ = std::fs::remove_file(&empty_path);
    }
}
