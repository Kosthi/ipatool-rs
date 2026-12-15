use std::collections::HashMap;
use std::time::Duration;

use url::Url;

use crate::client::AppleClient;
use crate::error::ClientError;
use crate::sap::SapConfig;

const BAG_URL: &str = "https://init.itunes.apple.com/bag.xml?ix=5";
const BAG_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The sign-in action the bag advertises to older Configurator User-Agents.
pub const AUTH_PATH: &str = "/WebObjects/MZFinance.woa/wa/authenticate";

const AUTH_HOST: &str = "buy.itunes.apple.com";
/// Account-specific pods, e.g. `p14-buy.itunes.apple.com`.
const AUTH_POD_SUFFIX: &str = "-buy.itunes.apple.com";

/// The sign-in endpoint the bag advertises to current User-Agents. It takes the
/// same SAP-signed body as `MZFinance`, and is backed by `MZAuth`.
const NATIVE_AUTH_HOST: &str = "auth.itunes.apple.com";
pub const NATIVE_AUTH_PATH: &str = "/auth/v1/native";
/// The bag hands this variant out when no User-Agent is sent.
const NATIVE_FAST_AUTH_PATH: &str = "/auth/v1/native/fast";

const DOWNLOAD_DISPATCH_HOST: &str = "downloaddispatch.itunes.apple.com";
const REDOWNLOAD_PATH: &str = "/r/redownload";
const UPDATE_PRODUCT_PATH: &str = "/up/updateProduct";

#[derive(Debug, Clone)]
pub struct BagConfig {
    pub auth_endpoint: Url,
    pub amd_finish_url: Url,
    pub redownload_url: Option<Url>,
    pub update_url: Option<Url>,
    /// Apple's terms endpoints; absent from most bags, in which case the caller
    /// falls back to the endpoints Store clients use today.
    pub terms_info_url: Option<Url>,
    pub terms_check_url: Option<Url>,
    pub sap: SapConfig,
}

pub async fn fetch_bag(client: &AppleClient) -> Result<BagConfig, ClientError> {
    let resp = client
        .http()
        .get(BAG_URL)
        .timeout(BAG_REQUEST_TIMEOUT)
        .send()
        .await?;
    let body = resp.bytes().await?;

    let outer: HashMap<String, plist::Value> =
        crate::client::plist_xml::parse_plist_response(&body)?;

    let bag_data = outer
        .get("bag")
        .and_then(plist::Value::as_data)
        .ok_or_else(|| ClientError::UnexpectedResponse("bag: missing 'bag' data".into()))?;

    let inner: HashMap<String, plist::Value> =
        plist::from_bytes(bag_data).map_err(ClientError::PlistDe)?;

    let config = parse_bag(&inner)?;
    client
        .set_amd_finish_url(config.amd_finish_url.clone())
        .await;
    Ok(config)
}

fn parse_bag(inner: &HashMap<String, plist::Value>) -> Result<BagConfig, ClientError> {
    let auth_endpoint = bag_url(inner, "authenticateAccount")?;
    validate_auth_endpoint(&auth_endpoint)?;

    let amd_finish_url = match inner
        .get("amd-finish-provisioning")
        .and_then(plist::Value::as_string)
    {
        Some(raw) => Url::parse(raw).map_err(|e| {
            ClientError::UnexpectedResponse(format!(
                "bag: invalid amd-finish-provisioning URL: {e}"
            ))
        })?,
        None => Url::parse(crate::adi::DEFAULT_FINISH_PROVISIONING_URL)
            .expect("valid default AMD finish URL"),
    };
    crate::adi::validate_finish_url(&amd_finish_url)?;

    let redownload_url = optional_dispatch_url(inner, "redownloadProduct", REDOWNLOAD_PATH)?;
    let update_url = optional_dispatch_url(inner, "updateProduct", UPDATE_PRODUCT_PATH)?;
    let terms_info_url = optional_terms_url(inner, "getTermsByCountryAndTypeSrv", true)?;
    let terms_check_url = optional_terms_url(inner, "terms-check", false)?;

    // Apple publishes the version as a string.
    let version_str = inner
        .get("sign-sap-version")
        .and_then(plist::Value::as_string)
        .ok_or_else(|| ClientError::UnexpectedResponse("bag: missing sign-sap-version".into()))?;

    let version = version_str.parse::<u32>().map_err(|e| {
        ClientError::UnexpectedResponse(format!(
            "bag: invalid sign-sap-version {version_str:?}: {e}"
        ))
    })?;

    let sap = SapConfig {
        setup_url: bag_url(inner, "sign-sap-setup")?,
        cert_url: bag_url(inner, "sign-sap-setup-cert")?,
        version,
    };
    sap.validate()?;

    Ok(BagConfig {
        auth_endpoint,
        amd_finish_url,
        redownload_url,
        update_url,
        terms_info_url,
        terms_check_url,
        sap,
    })
}

fn optional_dispatch_url(
    inner: &HashMap<String, plist::Value>,
    key: &str,
    expected_path: &str,
) -> Result<Option<Url>, ClientError> {
    let Some(raw) = inner
        .get(key)
        .and_then(plist::Value::as_string)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };

    let url = Url::parse(raw)
        .map_err(|e| ClientError::UnexpectedResponse(format!("bag: invalid {key} URL: {e}")))?;
    if url.scheme() != "https"
        || !url
            .host_str()
            .unwrap_or_default()
            .eq_ignore_ascii_case(DOWNLOAD_DISPATCH_HOST)
        || url.path() != expected_path
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port().is_some_and(|p| p != 443)
    {
        return Err(ClientError::UnexpectedResponse(format!(
            "bag: invalid {key} endpoint {url}"
        )));
    }
    Ok(Some(url))
}

/// Reads a terms endpoint from the bag. Values outside the hosts and paths
/// Apple uses are ignored rather than trusted, so a malformed bag degrades to
/// the built-in endpoints instead of directing credentials somewhere else.
fn optional_terms_url(
    inner: &HashMap<String, plist::Value>,
    key: &str,
    info: bool,
) -> Result<Option<Url>, ClientError> {
    let Some(raw) = inner
        .get(key)
        .and_then(plist::Value::as_string)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };

    let Ok(url) = Url::parse(raw) else {
        tracing::warn!(key, "bag: invalid terms URL, ignoring");
        return Ok(None);
    };

    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let pod_host = host
        .strip_suffix(AUTH_POD_SUFFIX)
        .is_some_and(|pod| pod.starts_with('p') && pod[1..].bytes().all(|b| b.is_ascii_digit()));
    let host_ok = if info {
        host == "amp-account.itunes.apple.com"
    } else {
        host == AUTH_HOST || pod_host
    };
    let path_ok = if info {
        url.path() == "/account/terms/info"
    } else {
        url.path() == "/account/terms" || url.path() == "/WebObjects/MZFinance.woa/wa/termsCheckSrv"
    };
    if url.scheme() != "https"
        || !host_ok
        || !path_ok
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port().is_some_and(|p| p != 443)
    {
        tracing::warn!(key, %url, "bag: unsupported terms endpoint, ignoring");
        return Ok(None);
    }

    Ok(Some(url))
}

fn bag_url(inner: &HashMap<String, plist::Value>, key: &str) -> Result<Url, ClientError> {
    let raw = inner
        .get(key)
        .and_then(plist::Value::as_string)
        .ok_or_else(|| ClientError::UnexpectedResponse(format!("bag: missing {key}")))?;

    Url::parse(raw)
        .map_err(|e| ClientError::UnexpectedResponse(format!("bag: invalid {key} URL: {e}")))
}

/// Credentials are POSTed to this URL, and Apple redirects sign-in to
/// account-specific pods, so every candidate — from the bag and from a redirect
/// alike — is checked against the shape Apple actually uses.
pub fn validate_auth_endpoint(url: &Url) -> Result<(), ClientError> {
    if url.scheme() != "https" {
        return Err(ClientError::UnexpectedResponse(format!(
            "unsupported authentication endpoint {url}: not HTTPS"
        )));
    }

    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let path = url.path().trim_end_matches('/');
    let path_ok = if host == NATIVE_AUTH_HOST {
        path == NATIVE_AUTH_PATH || path == NATIVE_FAST_AUTH_PATH
    } else if host == AUTH_HOST || host.ends_with(AUTH_POD_SUFFIX) {
        path == AUTH_PATH
    } else {
        return Err(ClientError::UnexpectedResponse(format!(
            "unsupported authentication endpoint {url}: unexpected host"
        )));
    };

    if !path_ok {
        return Err(ClientError::UnexpectedResponse(format!(
            "unsupported authentication endpoint {url}: unexpected path"
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    /// Mirrors what init.itunes.apple.com returns today for our User-Agent.
    fn current_bag() -> HashMap<String, plist::Value> {
        HashMap::from([
            (
                "authenticateAccount".to_string(),
                plist::Value::String("https://auth.itunes.apple.com/auth/v1/native".into()),
            ),
            (
                "sign-sap-setup".to_string(),
                plist::Value::String(
                    "https://fpinit.itunes.apple.com/v1/signSapSetup/legacy".into(),
                ),
            ),
            (
                "sign-sap-setup-cert".to_string(),
                plist::Value::String("https://s.mzstatic.com/sap/setupCert.plist".into()),
            ),
            (
                "sign-sap-version".to_string(),
                plist::Value::String("200".into()),
            ),
        ])
    }

    #[test]
    fn parses_apples_current_bag() {
        let config = parse_bag(&current_bag()).unwrap();

        assert_eq!(
            config.auth_endpoint.as_str(),
            "https://auth.itunes.apple.com/auth/v1/native"
        );
        assert_eq!(
            config.sap.setup_url.as_str(),
            "https://fpinit.itunes.apple.com/v1/signSapSetup/legacy"
        );
        assert_eq!(config.sap.version, 200);
    }

    #[test]
    fn parses_terms_endpoints_when_the_bag_advertises_them() {
        let mut bag = current_bag();
        bag.insert(
            "getTermsByCountryAndTypeSrv".into(),
            plist::Value::String("https://amp-account.itunes.apple.com/account/terms/info".into()),
        );
        bag.insert(
            "terms-check".into(),
            plist::Value::String("https://buy.itunes.apple.com/account/terms".into()),
        );

        let config = parse_bag(&bag).unwrap();
        assert_eq!(
            config.terms_info_url.as_ref().map(Url::as_str),
            Some("https://amp-account.itunes.apple.com/account/terms/info")
        );
        assert_eq!(
            config.terms_check_url.as_ref().map(Url::as_str),
            Some("https://buy.itunes.apple.com/account/terms")
        );
    }

    #[test]
    fn terms_endpoints_outside_apples_hosts_are_ignored() {
        let mut bag = current_bag();
        bag.insert(
            "getTermsByCountryAndTypeSrv".into(),
            plist::Value::String("https://evil.test/account/terms/info".into()),
        );
        bag.insert(
            "terms-check".into(),
            plist::Value::String("https://evil.test/account/terms".into()),
        );

        let config = parse_bag(&bag).unwrap();
        assert!(config.terms_info_url.is_none());
        assert!(config.terms_check_url.is_none());
    }

    #[test]
    fn fails_when_sap_keys_are_absent() {
        let mut bag = current_bag();
        bag.remove("sign-sap-setup");

        assert!(parse_bag(&bag).is_err());
    }

    #[test]
    fn accepts_pod_hosts() {
        assert!(
            validate_auth_endpoint(&url(
                "https://p14-buy.itunes.apple.com/WebObjects/MZFinance.woa/wa/authenticate"
            ))
            .is_ok()
        );
    }

    #[test]
    fn accepts_trailing_slash() {
        assert!(
            validate_auth_endpoint(&url(
                "https://buy.itunes.apple.com/WebObjects/MZFinance.woa/wa/authenticate/"
            ))
            .is_ok()
        );
    }

    #[test]
    fn accepts_native_endpoints() {
        for u in [
            "https://auth.itunes.apple.com/auth/v1/native",
            "https://auth.itunes.apple.com/auth/v1/native/",
            "https://auth.itunes.apple.com/auth/v1/native/fast/",
        ] {
            assert!(validate_auth_endpoint(&url(u)).is_ok(), "{u}");
        }
    }

    /// Each host only serves its own action: the paths are not interchangeable.
    #[test]
    fn rejects_mismatched_host_and_path() {
        assert!(
            validate_auth_endpoint(&url(
                "https://auth.itunes.apple.com/WebObjects/MZFinance.woa/wa/authenticate"
            ))
            .is_err()
        );
        assert!(
            validate_auth_endpoint(&url("https://buy.itunes.apple.com/auth/v1/native")).is_err()
        );
        assert!(
            validate_auth_endpoint(&url("https://auth.itunes.apple.com/auth/v1/otp/1.5/finish"))
                .is_err()
        );
    }

    #[test]
    fn rejects_lookalike_host() {
        assert!(
            validate_auth_endpoint(&url(
                "https://buy.itunes.apple.com.evil.test/WebObjects/MZFinance.woa/wa/authenticate"
            ))
            .is_err()
        );
    }

    #[test]
    fn rejects_other_action_on_valid_host() {
        assert!(
            validate_auth_endpoint(&url(
                "https://buy.itunes.apple.com/WebObjects/MZFinance.woa/wa/buyProduct"
            ))
            .is_err()
        );
    }

    #[test]
    fn rejects_plaintext() {
        assert!(
            validate_auth_endpoint(&url(
                "http://buy.itunes.apple.com/WebObjects/MZFinance.woa/wa/authenticate"
            ))
            .is_err()
        );
    }
}
