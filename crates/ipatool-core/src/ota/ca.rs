use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, SanType,
};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};

use crate::error::IpaError;

const CA_CERT_FILENAME: &str = "root_ca.pem";
const CA_KEY_FILENAME: &str = "root_ca_key.pem";

#[derive(Clone)]
pub struct OtaCa {
    ca_pem: String,
    ca_key_pem: String,
    ca_der: Vec<u8>,
    fingerprint_sha256: String,
    cert_path: Option<PathBuf>,
}

impl OtaCa {
    /// Load an existing persistent Root CA from `dir`, or generate and save a new one.
    pub fn load_or_create(dir: &Path) -> Result<Self, IpaError> {
        std::fs::create_dir_all(dir)?;
        let cert_path = dir.join(CA_CERT_FILENAME);
        let key_path = dir.join(CA_KEY_FILENAME);

        if cert_path.is_file()
            && key_path.is_file()
            && let Ok(existing) = Self::load_from_files(&cert_path, &key_path)
        {
            return Ok(existing);
        }

        let mut created = Self::generate_ephemeral()?;
        std::fs::write(&cert_path, &created.ca_pem)?;
        write_private_key_file(&key_path, created.ca_key_pem.as_bytes())?;
        created.cert_path = Some(cert_path);
        Ok(created)
    }

    /// Generate an in-memory Root CA without touching disk.
    pub fn generate_ephemeral() -> Result<Self, IpaError> {
        let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|e| IpaError::Other(format!("failed to generate CA key: {e}")))?;

        let now = OffsetDateTime::now_utc();
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params.not_before = now - Duration::days(1);
        params.not_after = now + Duration::days(3650);

        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "ipatool Local OTA Root CA");
        dn.push(DnType::OrganizationName, "ipatool-rs");
        params.distinguished_name = dn;

        let cert = params
            .self_signed(&key_pair)
            .map_err(|e| IpaError::Other(format!("failed to self-sign CA cert: {e}")))?;

        let ca_der = cert.der().to_vec();
        let fingerprint_sha256 = sha256_colon_hex(&ca_der);

        Ok(Self {
            ca_pem: cert.pem(),
            ca_key_pem: key_pair.serialize_pem(),
            ca_der,
            fingerprint_sha256,
            cert_path: None,
        })
    }

    fn load_from_files(cert_path: &Path, key_path: &Path) -> Result<Self, IpaError> {
        let ca_pem = std::fs::read_to_string(cert_path)?;
        let ca_key_pem = std::fs::read_to_string(key_path)?;

        // Validate that both PEMs parse and can sign a certificate.
        let key_pair = KeyPair::from_pem(&ca_key_pem)
            .map_err(|e| IpaError::Other(format!("invalid CA key PEM: {e}")))?;
        let ca_params = CertificateParams::from_ca_cert_pem(&ca_pem)
            .map_err(|e| IpaError::Other(format!("invalid CA cert PEM: {e}")))?;

        let now = OffsetDateTime::now_utc();
        if ca_params.not_after <= now + Duration::days(7) {
            return Err(IpaError::Other("stored CA certificate is expired".into()));
        }
        let _ = ca_params
            .self_signed(&key_pair)
            .map_err(|e| IpaError::Other(format!("CA key/cert mismatch: {e}")))?;

        let ca_der = decode_pem_block(&ca_pem, "CERTIFICATE")?;
        let fingerprint_sha256 = sha256_colon_hex(&ca_der);

        Ok(Self {
            ca_pem,
            ca_key_pem,
            ca_der,
            fingerprint_sha256,
            cert_path: Some(cert_path.to_path_buf()),
        })
    }

    pub fn ca_der(&self) -> &[u8] {
        &self.ca_der
    }

    pub fn ca_pem(&self) -> &str {
        &self.ca_pem
    }

    pub fn fingerprint_sha256(&self) -> &str {
        &self.fingerprint_sha256
    }

    pub fn cert_path(&self) -> Option<&Path> {
        self.cert_path.as_deref()
    }

    /// Issue an Apple HT210176-compliant short-lived TLS server certificate for `hosts`
    /// and build a `rustls::ServerConfig`.
    pub fn build_tls_server_config(&self, host: &str) -> Result<Arc<ServerConfig>, IpaError> {
        self.build_tls_server_config_for_hosts(&[host.to_string()])
    }

    pub fn build_tls_server_config_for_hosts(
        &self,
        hosts: &[String],
    ) -> Result<Arc<ServerConfig>, IpaError> {
        let primary_host = hosts.first().map(String::as_str).unwrap_or("localhost");

        let ca_key = KeyPair::from_pem(&self.ca_key_pem)
            .map_err(|e| IpaError::Other(format!("failed to parse CA key: {e}")))?;
        let ca_params = CertificateParams::from_ca_cert_pem(&self.ca_pem)
            .map_err(|e| IpaError::Other(format!("failed to parse CA cert: {e}")))?;
        let ca_cert = ca_params
            .self_signed(&ca_key)
            .map_err(|e| IpaError::Other(format!("failed to reconstruct CA signer: {e}")))?;

        let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|e| IpaError::Other(format!("failed to generate TLS leaf key: {e}")))?;

        let now = OffsetDateTime::now_utc();
        let mut leaf_params = CertificateParams::default();
        leaf_params.is_ca = IsCa::NoCa;
        leaf_params.not_before = now - Duration::days(1);
        // Apple HT210176 requires TLS server certificates to have validity <= 398 days.
        leaf_params.not_after = now + Duration::days(30);
        leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];

        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, format!("ipatool OTA ({primary_host})"));
        dn.push(DnType::OrganizationName, "ipatool-rs");
        leaf_params.distinguished_name = dn;

        let mut sans = Vec::new();
        for host in hosts {
            let clean_host = host.trim().trim_start_matches('[').trim_end_matches(']');
            if clean_host.is_empty() {
                continue;
            }
            if let Ok(ip) = clean_host.parse::<IpAddr>() {
                let san = SanType::IpAddress(ip);
                if !sans.contains(&san) {
                    sans.push(san);
                }
            } else {
                let ia5 = clean_host.try_into().map_err(|e| {
                    IpaError::Other(format!("invalid DNS host '{clean_host}': {e}"))
                })?;
                let san = SanType::DnsName(ia5);
                if !sans.contains(&san) {
                    sans.push(san);
                }
            }
        }

        let localhost_ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        if !sans.contains(&SanType::IpAddress(localhost_ip)) {
            sans.push(SanType::IpAddress(localhost_ip));
        }
        if let Ok(localhost_dns) = "localhost".try_into()
            && !sans.contains(&SanType::DnsName(localhost_dns))
        {
            sans.push(SanType::DnsName("localhost".try_into().unwrap()));
        }
        leaf_params.subject_alt_names = sans;

        let leaf_cert = leaf_params
            .signed_by(&leaf_key, &ca_cert, &ca_key)
            .map_err(|e| IpaError::Other(format!("failed to sign TLS server cert: {e}")))?;

        let cert_chain = vec![
            CertificateDer::from(leaf_cert.der().to_vec()),
            CertificateDer::from(self.ca_der.clone()),
        ];
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut tls_config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| IpaError::Other(format!("TLS protocol config error: {e}")))?
            .with_no_client_auth()
            .with_single_cert(cert_chain, key_der)
            .map_err(|e| IpaError::Other(format!("TLS cert config error: {e}")))?;

        tls_config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(tls_config))
    }
}

fn write_private_key_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(contents)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, contents)
    }
}

fn decode_pem_block(pem_text: &str, label: &str) -> Result<Vec<u8>, IpaError> {
    let begin_tag = format!("-----BEGIN {label}-----");
    let end_tag = format!("-----END {label}-----");
    let start = pem_text
        .find(&begin_tag)
        .ok_or_else(|| IpaError::Other(format!("missing {begin_tag}")))?
        + begin_tag.len();
    let rest = &pem_text[start..];
    let end = rest
        .find(&end_tag)
        .ok_or_else(|| IpaError::Other(format!("missing {end_tag}")))?;
    let b64: String = rest[..end].chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| IpaError::Other(format!("invalid PEM base64: {e}")))
}

fn sha256_colon_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    // Short 8-byte prefix fingerprint for readable UI verification
    digest[..8]
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

#[cfg(test)]
mod tests {
    use rustls::ClientConfig;
    use rustls::RootCertStore;
    use rustls::pki_types::ServerName;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    use super::*;

    #[tokio::test]
    async fn reloaded_ca_preserves_der_and_verifies_tls_handshake() {
        let dir = std::env::temp_dir().join(format!("ipatool_ota_ca_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let initial_ca = OtaCa::load_or_create(&dir).unwrap();
        let original_der = initial_ca.ca_der().to_vec();
        let original_fp = initial_ca.fingerprint_sha256().to_string();

        // Reload from disk in a fresh instance
        let reloaded_ca = OtaCa::load_or_create(&dir).unwrap();
        assert_eq!(reloaded_ca.ca_der(), original_der.as_slice());
        assert_eq!(reloaded_ca.fingerprint_sha256(), original_fp);

        // Issue a TLS server config for IP 127.0.0.1 from the reloaded CA
        let server_cfg = reloaded_ca.build_tls_server_config("127.0.0.1").unwrap();
        let acceptor = TlsAcceptor::from(server_cfg);

        // Client trusts ONLY the original Root CA DER saved on first run
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(original_der)).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let client_cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(client_cfg));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(stream).await.unwrap();
            tls.write_all(b"ota-ok").await.unwrap();
            tls.shutdown().await.unwrap();
        });

        let tcp = TcpStream::connect(addr).await.unwrap();
        let server_name = ServerName::IpAddress(addr.ip().into());
        let mut client_tls = connector.connect(server_name, tcp).await.unwrap();
        let mut buf = Vec::new();
        client_tls.read_to_end(&mut buf).await.unwrap();
        assert_eq!(buf, b"ota-ok");

        server_task.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
