//! Apple Store ADI (`X-Apple-AMD` / `X-Apple-AMD-M`) device proof and
//! provisioning.
//!
//! Since 2026-11 Apple's native sign-in (`auth.itunes.apple.com/auth/v1/native`)
//! and commerce download endpoints require a Store-scoped (`dsid = -1`) ADI
//! one-time password alongside the SAP action signature. When a machine has not
//! yet provisioned Store ADI state (`adi.pb`), Apple replies with
//! `X-Apple-AMD-Action: SP` and a base64 `X-Apple-AMD-Data` challenge (`spim`).
//!
//! This module runs Apple's self-contained x86-64 Android `CoreADI` libraries
//! inside the existing Unicorn emulator to complete `otp/1.5/finish`
//! provisioning and emit `X-Apple-AMD` / `X-Apple-AMD-M` headers on every
//! supported host OS.

pub mod assets;
pub mod elf;
pub mod machine;
pub mod shims;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use url::Url;

use crate::client::AppleClient;
use crate::error::ClientError;

/// Store-scoped ADI domain (`-1` / `0xFFFF_FFFF_FFFF_FFFF`).
pub const STORE_DSID: i64 = -1;

pub const AMD_HEADER: &str = "X-Apple-AMD";
pub const AMD_M_HEADER: &str = "X-Apple-AMD-M";
pub const AMD_ACTION_HEADER: &str = "x-apple-amd-action";
pub const AMD_DATA_HEADER: &str = "x-apple-amd-data";

pub const DEFAULT_FINISH_PROVISIONING_URL: &str =
    "https://auth.itunes.apple.com/auth/v1/otp/1.5/finish";

const PROVISION_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CHALLENGE_LEN: usize = 64 << 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmdHeaders {
    pub amd: String,
    pub amd_m: String,
}

pub trait AmdProvider: Send + Sync {
    /// Returns `Ok(Some(headers))` when Store ADI is provisioned, or `Ok(None)`
    /// when the machine needs an `SP` provisioning handshake first.
    fn headers(&self) -> Result<Option<AmdHeaders>, ClientError>;

    /// Begins a Store provisioning session from Apple's `SP` challenge (`spim`),
    /// returning `(cpim, session_id)`.
    fn start_provisioning(&self, spim: &[u8]) -> Result<(Vec<u8>, u32), ClientError>;

    /// Completes `session` with Apple's `settingInfo` (`ptm`) and
    /// `transportKey` (`tk`) and persists `adi.pb`.
    fn end_provisioning(&self, session: u32, ptm: &[u8], tk: &[u8]) -> Result<(), ClientError>;

    /// Releases an uncompleted provisioning session.
    fn destroy_provisioning(&self, session: u32) -> Result<(), ClientError>;

    /// Synchronizes Store ADI state (`SR`), returning `(mid, srm)`.
    fn synchronize(&self, sim: &[u8]) -> Result<(Vec<u8>, Vec<u8>), ClientError>;

    /// Erases stored Store ADI provisioning (`RP`), returning the machine to
    /// the unprovisioned state.
    fn erase_provisioning(&self) -> Result<(), ClientError>;
}

/// Opens the default Unicorn-backed Android `CoreADI` provider.
pub async fn new_default_provider(
    client: &AppleClient,
    state_dir: &Path,
) -> Result<Arc<dyn AmdProvider>, ClientError> {
    let cache_dir = client.cache_dir().to_path_buf();
    let bundle = assets::load(client, &cache_dir.join("adi-assets")).await?;
    let machine = machine::Machine::open(client, &cache_dir, state_dir, &bundle).await?;
    Ok(Arc::new(machine))
}

/// Completes a Store `SP` provisioning challenge against `finish_url` and
/// returns a fresh pair of `X-Apple-AMD` / `X-Apple-AMD-M` headers.
pub async fn provision_store(
    client: &AppleClient,
    provider: &dyn AmdProvider,
    finish_url: &Url,
    challenge_b64: &str,
) -> Result<AmdHeaders, ClientError> {
    validate_finish_url(finish_url)?;

    let trimmed = challenge_b64.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_CHALLENGE_LEN {
        return Err(ClientError::Adi(
            "invalid Store provisioning challenge length".into(),
        ));
    }

    let b64 = base64::engine::general_purpose::STANDARD;
    let spim = b64
        .decode(trimmed)
        .map_err(|e| ClientError::Adi(format!("decode X-Apple-AMD-Data: {e}")))?;

    let (cpim, session) = provider.start_provisioning(&spim)?;

    let finish_result = async {
        let mut body = plist::Dictionary::new();
        body.insert("clientData".into(), plist::Value::String(b64.encode(&cpim)));
        body.insert(
            "guid".into(),
            plist::Value::String(client.guid().to_string()),
        );

        let mut body_bytes = Vec::new();
        plist::to_writer_xml(&mut body_bytes, &body)
            .map_err(|e| ClientError::Adi(format!("serialize otp/1.5/finish plist: {e}")))?;

        tracing::debug!(url = %finish_url, "sending Store ADI finish provisioning request");

        let resp = client
            .http()
            .post(finish_url.as_str())
            .header("Accept", "*/*")
            .header("Content-Type", "application/x-apple-plist")
            .timeout(PROVISION_TIMEOUT)
            .body(body_bytes)
            .send()
            .await?;

        let status = resp.status();
        let resp_bytes = resp.bytes().await?;
        if !status.is_success() {
            return Err(ClientError::Adi(format!(
                "Store ADI provisioning endpoint returned HTTP {status}"
            )));
        }

        let dict: HashMap<String, plist::Value> =
            crate::client::plist_xml::parse_plist_response(&resp_bytes)?;

        let ptm = decode_plist_field(&dict, "settingInfo")?;
        let tk = decode_plist_field(&dict, "transportKey")?;

        provider.end_provisioning(session, &ptm, &tk)
    }
    .await;

    if let Err(err) = finish_result {
        let _ = provider.destroy_provisioning(session);
        return Err(err);
    }

    tracing::info!("completed Store ADI device provisioning");

    provider.headers()?.ok_or_else(|| {
        ClientError::Adi("Store ADI remained unprovisioned after finish handshake".into())
    })
}

pub fn validate_finish_url(url: &Url) -> Result<(), ClientError> {
    if url.scheme() != "https" {
        return Err(ClientError::Adi(format!(
            "unsupported ADI provisioning endpoint {url}: not HTTPS"
        )));
    }
    let host = url.host_str().unwrap_or_default();
    if !host.eq_ignore_ascii_case("auth.itunes.apple.com") {
        return Err(ClientError::Adi(format!(
            "unsupported ADI provisioning host {host}"
        )));
    }
    Ok(())
}

/// Whether `url` belongs to an Apple Store authentication or commerce origin
/// that expects `X-Apple-AMD` / `X-Apple-AMD-M` headers.
pub fn is_store_amd_url(url: &Url, client: &AppleClient) -> bool {
    if client.has_custom_amd() {
        return true;
    }
    if url.scheme() != "https" {
        return false;
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if host == "auth.itunes.apple.com"
        || host == "buy.itunes.apple.com"
        || host == "downloaddispatch.itunes.apple.com"
    {
        return true;
    }
    if let Some(pod) = host.strip_suffix("-buy.itunes.apple.com") {
        return pod.len() >= 2
            && pod.starts_with('p')
            && pod[1..].bytes().all(|b| b.is_ascii_digit());
    }
    false
}

/// Attaches `X-Apple-AMD` and `X-Apple-AMD-M` when the machine is already
/// provisioned for Store ADI.
pub async fn maybe_attach_headers(
    client: &AppleClient,
    url: &Url,
    mut request: reqwest::RequestBuilder,
    omit_once: bool,
) -> Result<reqwest::RequestBuilder, ClientError> {
    if omit_once || !is_store_amd_url(url, client) {
        return Ok(request);
    }

    let provider = client.amd_provider().await?;
    if let Some(headers) = provider.headers()? {
        request = request
            .header(AMD_HEADER, headers.amd)
            .header(AMD_M_HEADER, headers.amd_m);
    }
    Ok(request)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmdActionOutcome {
    NotRequested,
    Retry { omit_amd_once: bool },
}

/// Extracts the trailing action token (`SP`, `RP`, …) from a Store
/// `customerMessage` of the form `"AMD-Action:SP"` or
/// `"AMD-Action:volumeStoreDownloadProduct:SP"`.
pub fn amd_action_from_customer_message(message: &str) -> Option<&str> {
    let rest = message.trim().strip_prefix("AMD-Action:")?;
    let action = rest.rsplit(':').next()?.trim();
    (!action.is_empty()).then_some(action)
}

/// Services an `X-Apple-AMD-Action` (`RP` / `SP`) challenge returned by Apple,
/// bounded by `steps` so a rejected proof cannot loop indefinitely.
pub async fn handle_amd_action(
    client: &AppleClient,
    action: &str,
    challenge: Option<&str>,
    steps: &mut u32,
) -> Result<AmdActionOutcome, ClientError> {
    const MAX_PROVISIONING_STEPS: u32 = 2;

    let normalized = action
        .trim()
        .trim_start_matches(':')
        .rsplit(':')
        .next()
        .unwrap_or("")
        .trim();
    if normalized.is_empty() {
        return Ok(AmdActionOutcome::NotRequested);
    }

    *steps += 1;
    if *steps > MAX_PROVISIONING_STEPS {
        return Err(ClientError::DeviceProvisioningRequired {
            action: normalized.to_string(),
        });
    }

    tracing::info!(
        action = normalized,
        step = *steps,
        "handling Store AMD action"
    );

    if normalized.eq_ignore_ascii_case("RP") {
        let provider = client.amd_provider().await?;
        provider.erase_provisioning()?;
        if let Some(spim_b64) = challenge.filter(|s| !s.trim().is_empty()) {
            let finish_url = client.amd_finish_url().await;
            provision_store(client, provider.as_ref(), &finish_url, spim_b64).await?;
            return Ok(AmdActionOutcome::Retry {
                omit_amd_once: false,
            });
        }
        return Ok(AmdActionOutcome::Retry {
            omit_amd_once: true,
        });
    }

    if normalized.eq_ignore_ascii_case("SP") {
        let Some(spim_b64) = challenge.filter(|s| !s.trim().is_empty()) else {
            return Err(ClientError::DeviceProvisioningRequired {
                action: normalized.to_string(),
            });
        };
        let provider = client.amd_provider().await?;
        let finish_url = client.amd_finish_url().await;
        provision_store(client, provider.as_ref(), &finish_url, spim_b64).await?;
        return Ok(AmdActionOutcome::Retry {
            omit_amd_once: false,
        });
    }

    Err(ClientError::DeviceProvisioningRequired {
        action: normalized.to_string(),
    })
}

fn decode_plist_field(
    dict: &HashMap<String, plist::Value>,
    key: &str,
) -> Result<Vec<u8>, ClientError> {
    let b64 = base64::engine::general_purpose::STANDARD;
    match dict.get(key) {
        Some(plist::Value::String(s)) => {
            let bytes = b64
                .decode(s.trim())
                .map_err(|e| ClientError::Adi(format!("decode {key}: {e}")))?;
            if bytes.is_empty() {
                return Err(ClientError::Adi(format!("{key} decoded to empty bytes")));
            }
            Ok(bytes)
        }
        Some(plist::Value::Data(d)) if !d.is_empty() => Ok(d.clone()),
        _ => Err(ClientError::Adi(format!(
            "Store provisioning response missing {key}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_finish_provisioning_urls() {
        assert!(validate_finish_url(&Url::parse(DEFAULT_FINISH_PROVISIONING_URL).unwrap()).is_ok());
        assert!(
            validate_finish_url(
                &Url::parse("http://auth.itunes.apple.com/auth/v1/otp/1.5/finish").unwrap()
            )
            .is_err()
        );
        assert!(
            validate_finish_url(
                &Url::parse("https://evil.example.com/auth/v1/otp/1.5/finish").unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn parses_customer_message_amd_actions() {
        assert_eq!(
            amd_action_from_customer_message("AMD-Action:SP"),
            Some("SP")
        );
        assert_eq!(
            amd_action_from_customer_message("AMD-Action:RP"),
            Some("RP")
        );
        assert_eq!(
            amd_action_from_customer_message("AMD-Action:volumeStoreDownloadProduct:SP"),
            Some("SP")
        );
        assert_eq!(
            amd_action_from_customer_message("MZFinance.BadLogin.Configurator_message"),
            None
        );
    }

    #[test]
    fn matches_only_store_amd_origins() {
        let client = AppleClient::for_tests();

        for valid in [
            "https://auth.itunes.apple.com/auth/v1/native",
            "https://buy.itunes.apple.com/WebObjects/MZFinance.woa/wa/buyProduct",
            "https://p36-buy.itunes.apple.com/WebObjects/MZFinance.woa/wa/volumeStoreDownloadProduct",
            "https://downloaddispatch.itunes.apple.com/WebObjects/DownloadDispatch.woa/wa/ent/download",
        ] {
            assert!(
                is_store_amd_url(&Url::parse(valid).unwrap(), &client),
                "{valid}"
            );
        }

        for invalid in [
            "http://auth.itunes.apple.com/auth/v1/native",
            "https://init.itunes.apple.com/bag.xml?ix=5",
            "https://itunes.apple.com/search?term=test",
            "https://pxx-buy.itunes.apple.com/WebObjects/MZFinance.woa/wa/buyProduct",
            "https://127.0.0.1:8080/auth/v1/native",
        ] {
            assert!(
                !is_store_amd_url(&Url::parse(invalid).unwrap(), &client),
                "{invalid}"
            );
        }
    }

    /// Exercises the full Store ADI lifecycle against live Apple servers:
    /// downloads and verifies the Android `CoreADI` x86-64 binaries, boots them
    /// in Unicorn, elicits a real `X-Apple-AMD-Action: SP` challenge from
    /// `auth.itunes.apple.com/auth/v1/native`, completes `otp/1.5/finish`
    /// provisioning, verifies Apple accepts the resulting `X-Apple-AMD` proof,
    /// and confirms persisted `adi.pb` reloads cleanly in a fresh client.
    ///
    /// `cargo test -p ipatool-core -- --ignored live_store_adi`
    #[tokio::test]
    #[ignore = "performs a real Store ADI provisioning and SAP handshake with Apple"]
    async fn live_store_adi_provisions_and_produces_accepted_headers() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let state_dir = std::env::temp_dir().join(format!("ipatool-rs-adi-live-{unique}"));

        let client = AppleClient::for_tests().with_adi_state_dir(&state_dir);

        let bag = crate::api::bag::fetch_bag(&client)
            .await
            .expect("fetch bag");
        let signer = crate::sap::new_default_signer(&client, &bag.sap, client.hardware_id())
            .await
            .expect("establish SAP session");

        let provider = client.amd_provider().await.expect("open ADI provider");
        assert!(
            provider.headers().expect("initial headers check").is_none(),
            "fresh state_dir must start unprovisioned"
        );

        let result = crate::api::auth::login(
            &client,
            "ipatool-probe-nonexistent@example.invalid",
            "not-a-real-password",
            None,
            &bag.auth_endpoint,
            Some(&signer),
        )
        .await;

        match &result {
            Err(ClientError::Store(_)) => {}
            other => panic!(
                "expected Apple to accept SAP + Store AMD proof and reject dummy credentials with StoreError, got: {other:?}"
            ),
        }

        let original = provider
            .headers()
            .expect("headers after provisioning")
            .expect("provider must be provisioned after SP flow");

        // Reload in a brand-new client to verify disk persistence of `device_id` + `adi.pb`.
        let reloaded_client = AppleClient::for_tests().with_adi_state_dir(&state_dir);
        let reloaded_provider = reloaded_client
            .amd_provider()
            .await
            .expect("reopen ADI provider from persisted state");
        let reloaded = reloaded_provider
            .headers()
            .expect("headers after reload")
            .expect("must be provisioned after reload");

        let b64 = base64::engine::general_purpose::STANDARD;
        assert!(
            !b64.decode(&reloaded.amd)
                .expect("valid base64 OTP")
                .is_empty(),
            "OTP must decode to non-empty bytes"
        );
        assert!(
            !b64.decode(&reloaded.amd_m)
                .expect("valid base64 MID")
                .is_empty(),
            "MID must decode to non-empty bytes"
        );
        assert_eq!(
            original.amd_m, reloaded.amd_m,
            "MID must persist identically across process reload"
        );

        reloaded_provider
            .erase_provisioning()
            .expect("erase provisioning");
        assert!(
            reloaded_provider
                .headers()
                .expect("headers after erase")
                .is_none(),
            "erase_provisioning must return provider to unprovisioned state"
        );

        let _ = std::fs::remove_dir_all(&state_dir);
    }
}
