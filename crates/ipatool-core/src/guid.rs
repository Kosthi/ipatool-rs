use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::IpaError;
use crate::fs_util::data_dir;

const PERSISTED_MAC_FILE: &str = "device_mac";

/// Placeholder MAC returned by iOS (`02:00:00:00:00:00`) since iOS 7 when apps
/// query network hardware addresses.
const IOS_PLACEHOLDER_MAC: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x00, 0x00];

/// The GUID sent to Apple and the hardware ID the SAP handshake binds its
/// session key to are two encodings of the same MAC address bytes. Deriving
/// them separately would let them drift apart, which Apple rejects, so they are
/// produced together and carried together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineIdentity {
    pub guid: String,
    pub hardware_id: Vec<u8>,
}

pub fn generate_machine_identity() -> Result<MachineIdentity, IpaError> {
    generate_machine_identity_in(&data_dir())
}

pub fn generate_machine_identity_in(state_dir: &Path) -> Result<MachineIdentity, IpaError> {
    let mac = resolve_mac_bytes(state_dir)?;
    identity_from_bytes(&mac)
}

pub fn generate_guid() -> Result<String, IpaError> {
    Ok(generate_machine_identity()?.guid)
}

fn identity_from_bytes(hardware_id: &[u8]) -> Result<MachineIdentity, IpaError> {
    // Apple's SAP setup call rejects anything outside this range.
    if hardware_id.is_empty() || hardware_id.len() > 20 {
        return Err(IpaError::Other(format!(
            "hardware address must be 1-20 bytes, got {}",
            hardware_id.len()
        )));
    }

    let guid = format_mac_hex(hardware_id);
    Ok(MachineIdentity {
        guid,
        hardware_id: hardware_id.to_vec(),
    })
}

fn format_mac_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// Returns whether a 6-byte hardware MAC address is genuine and unique enough
/// to identify this machine (rejecting all-zero, broadcast, and iOS's fixed
/// `02:00:00:00:00:00` placeholder).
pub(crate) fn is_usable_mac(bytes: &[u8; 6]) -> bool {
    *bytes != [0x00; 6] && *bytes != [0xFF; 6] && *bytes != IOS_PLACEHOLDER_MAC
}

fn resolve_mac_bytes(state_dir: &Path) -> Result<[u8; 6], IpaError> {
    #[cfg(not(target_os = "ios"))]
    {
        match mac_address::get_mac_address() {
            Ok(Some(mac)) if is_usable_mac(&mac.bytes()) => return Ok(mac.bytes()),
            Ok(Some(mac)) => {
                tracing::debug!(
                    mac = %format_mac_hex(&mac.bytes()),
                    "system returned placeholder MAC address; using persisted random MAC"
                );
            }
            Ok(None) => {
                tracing::debug!("no hardware MAC address found; using persisted random MAC");
            }
            Err(err) => {
                tracing::debug!(
                    "failed to query hardware MAC address ({err}); using persisted random MAC"
                );
            }
        }
    }

    load_or_create_persisted_mac(&state_dir.join(PERSISTED_MAC_FILE))
}

/// Loads a previously persisted 6-byte locally-administered unicast MAC from
/// `path`, or generates a cryptographically random one and persists it.
pub(crate) fn load_or_create_persisted_mac(path: &Path) -> Result<[u8; 6], IpaError> {
    if let Some(existing) = read_persisted_mac(path) {
        return Ok(existing);
    }

    let generated = generate_random_local_unicast_mac()?;
    if let Err(err) = write_persisted_mac(path, &generated) {
        // If a concurrent caller won the atomic write race, prefer its persisted identity.
        if let Some(existing) = read_persisted_mac(path) {
            return Ok(existing);
        }
        return Err(err);
    }

    // Re-read in case a concurrent caller replaced the file simultaneously, or
    // stick with our written bytes.
    Ok(read_persisted_mac(path).unwrap_or(generated))
}

/// Generates a cryptographically random 6-byte IEEE 802 locally-administered
/// unicast MAC (`bit 0 = 0` unicast, `bit 1 = 1` locally administered),
/// guaranteed never to collide with `02:00:00:00:00:00`.
fn generate_random_local_unicast_mac() -> Result<[u8; 6], IpaError> {
    loop {
        let mut bytes = [0u8; 6];
        getrandom::fill(&mut bytes)
            .map_err(|e| IpaError::Other(format!("failed to generate random device MAC: {e}")))?;
        bytes[0] = (bytes[0] & 0xFE) | 0x02;
        if is_usable_mac(&bytes) {
            return Ok(bytes);
        }
    }
}

fn read_persisted_mac(path: &Path) -> Option<[u8; 6]> {
    let raw = std::fs::read_to_string(path).ok()?;
    parse_mac_hex(&raw).filter(is_usable_mac)
}

fn parse_mac_hex(raw: &str) -> Option<[u8; 6]> {
    let hex_only: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':' && *c != '-')
        .collect();
    if hex_only.len() != 12 {
        return None;
    }
    let mut out = [0u8; 6];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex_only[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn write_persisted_mac(path: &Path, mac: &[u8; 6]) -> Result<(), IpaError> {
    static SEQ: AtomicU64 = AtomicU64::new(0);

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{seq}.tmp", std::process::id()));
    let tmp_path = std::path::PathBuf::from(tmp_os);

    let hex = format_mac_hex(mac);
    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(&tmp_path)?;
        f.write_all(hex.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(IpaError::Io(err));
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(IpaError::Io(err));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_zero_broadcast_and_ios_placeholder_macs() {
        assert!(!is_usable_mac(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00]));
        assert!(!is_usable_mac(&[0x02, 0x00, 0x00, 0x00, 0x00, 0x00]));
        assert!(!is_usable_mac(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]));
        assert!(is_usable_mac(&[0x02, 0x1A, 0x2B, 0x3C, 0x4D, 0x5E]));
    }

    #[test]
    fn generated_mac_is_locally_administered_unicast_and_persists_across_reloads() {
        let dir = std::env::temp_dir().join(format!(
            "ipatool-rs-guid-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mac_file = dir.join(PERSISTED_MAC_FILE);

        let first = load_or_create_persisted_mac(&mac_file).expect("generate persisted MAC");
        // Locally administered bit (0x02) must be set, multicast bit (0x01) must be clear.
        assert_eq!(first[0] & 0x03, 0x02);
        assert!(is_usable_mac(&first));

        let second = load_or_create_persisted_mac(&mac_file).expect("reload persisted MAC");
        assert_eq!(first, second);

        let id = identity_from_bytes(&first).unwrap();
        assert_eq!(id.guid.len(), 12);
        assert_eq!(id.hardware_id, first);

        // If a corrupted or placeholder `020000000000` value was written, it must regenerate.
        std::fs::write(&mac_file, "02:00:00:00:00:00\n").unwrap();
        let regenerated =
            load_or_create_persisted_mac(&mac_file).expect("regenerate over placeholder");
        assert!(is_usable_mac(&regenerated));
        assert_eq!(regenerated[0] & 0x03, 0x02);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
