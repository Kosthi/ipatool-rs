use std::collections::HashMap;
use std::time::Duration;

use crate::client::AppleClient;
use crate::error::{ClientError, StoreError};
use crate::model::{Account, Platform};

const MAX_PURCHASE_ATTEMPTS: u32 = 3;
const COMMERCE_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub async fn purchase(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
) -> Result<(), ClientError> {
    purchase_with_platform(client, app_id, account, Platform::IPhone).await
}

pub async fn purchase_with_platform(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
    platform: Platform,
) -> Result<(), ClientError> {
    for attempt in 0..MAX_PURCHASE_ATTEMPTS {
        let result = match try_purchase(client, app_id, account, "STDQ").await {
            Err(ClientError::Store(StoreError::TemporarilyUnavailable))
                if allows_arcade_pricing_fallback(platform) =>
            {
                tracing::info!("STDQ unavailable, trying GAME pricing");
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                try_purchase(client, app_id, account, "GAME").await
            }
            other => other,
        };

        match result {
            Ok(()) => return Ok(()),
            Err(ClientError::Store(StoreError::TemporarilyUnavailable))
                if attempt + 1 < MAX_PURCHASE_ATTEMPTS =>
            {
                let delay = 5 * (attempt as u64 + 1);
                tracing::warn!(
                    attempt = attempt + 1,
                    delay,
                    "temporarily unavailable, retrying"
                );
                tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
            }
            Err(other) => return Err(other),
        }
    }
    Err(ClientError::Store(StoreError::TemporarilyUnavailable))
}

pub(crate) const fn allows_arcade_pricing_fallback(platform: Platform) -> bool {
    match platform {
        Platform::IPhone | Platform::IPad | Platform::AppleTV | Platform::VisionOS => true,
        Platform::MacOS => false,
    }
}

pub(crate) fn build_purchase_body(
    app_id: i64,
    guid: &str,
    pricing_parameters: &str,
) -> plist::Dictionary {
    let mut body = plist::Dictionary::new();
    body.insert("appExtVrsId".into(), plist::Value::String("0".into()));
    body.insert(
        "hasAskedToFulfillPreorder".into(),
        plist::Value::String("true".into()),
    );
    body.insert(
        "hasDoneAgeCheck".into(),
        plist::Value::String("true".into()),
    );
    body.insert(
        "buyWithoutAuthorization".into(),
        plist::Value::String("true".into()),
    );
    body.insert(
        "hasBeenAuthedForBuy".into(),
        plist::Value::String("true".into()),
    );
    body.insert("guid".into(), plist::Value::String(guid.to_string()));
    body.insert("needDiv".into(), plist::Value::String("0".into()));
    body.insert(
        "origPage".into(),
        plist::Value::String(format!("Software-{app_id}")),
    );
    body.insert(
        "origPageLocation".into(),
        plist::Value::String("Buy".into()),
    );
    body.insert("price".into(), plist::Value::String("0".into()));
    body.insert(
        "pricingParameters".into(),
        plist::Value::String(pricing_parameters.into()),
    );
    body.insert("productType".into(), plist::Value::String("C".into()));
    body.insert(
        "salableAdamId".into(),
        plist::Value::String(app_id.to_string()),
    );
    body
}

async fn try_purchase(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
    pricing_parameters: &str,
) -> Result<(), ClientError> {
    let url = buy_url(account);
    let body = build_purchase_body(app_id, client.guid(), pricing_parameters);

    let mut body_bytes = Vec::new();
    plist::to_writer_xml(&mut body_bytes, &body)
        .map_err(|e| ClientError::UnexpectedResponse(format!("plist serialize: {e}")))?;

    let parsed_url = url::Url::parse(&url)
        .map_err(|e| ClientError::UnexpectedResponse(format!("purchase URL: {e}")))?;
    let mut provisioning_steps = 0u32;
    let mut omit_amd_once = false;

    let dict: HashMap<String, plist::Value> = loop {
        let mut request = client
            .http()
            .post(&url)
            .header("Content-Type", "application/x-apple-plist")
            .header("iCloud-DSID", &account.directory_services_id)
            .header("X-Dsid", &account.directory_services_id);
        if !account.store_front.is_empty() {
            request = request.header("X-Apple-Store-Front", &account.store_front);
        }
        if !account.password_token.is_empty() {
            request = request.header("X-Token", &account.password_token);
        }

        request = crate::adi::maybe_attach_headers(
            client,
            &parsed_url,
            request,
            std::mem::take(&mut omit_amd_once),
        )
        .await?;

        let resp = request
            .timeout(COMMERCE_REQUEST_TIMEOUT)
            .body(body_bytes.clone())
            .send()
            .await?;

        let challenge_header = resp
            .headers()
            .get(crate::adi::AMD_DATA_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(String::from);

        if let Some(action) = resp
            .headers()
            .get(crate::adi::AMD_ACTION_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(String::from)
            && let crate::adi::AmdActionOutcome::Retry {
                omit_amd_once: next_omit,
            } = crate::adi::handle_amd_action(
                client,
                &action,
                challenge_header.as_deref(),
                &mut provisioning_steps,
            )
            .await?
        {
            omit_amd_once = next_omit;
            continue;
        }

        let status = resp.status();
        let resp_body = resp.bytes().await?;
        tracing::debug!(
            %status,
            len = resp_body.len(),
            pricing = pricing_parameters,
            "purchase response"
        );
        if status == reqwest::StatusCode::INTERNAL_SERVER_ERROR && resp_body.is_empty() {
            tracing::info!("license already exists (HTTP 500)");
            return Ok(());
        }

        let dict: HashMap<String, plist::Value> =
            crate::client::plist_xml::parse_plist_response(&resp_body)?;

        if let Some(action) = dict
            .get("customerMessage")
            .and_then(plist::Value::as_string)
            .and_then(crate::adi::amd_action_from_customer_message)
            && let crate::adi::AmdActionOutcome::Retry {
                omit_amd_once: next_omit,
            } = crate::adi::handle_amd_action(
                client,
                action,
                challenge_header.as_deref(),
                &mut provisioning_steps,
            )
            .await?
        {
            omit_amd_once = next_omit;
            continue;
        }

        break dict;
    };

    purchase_outcome(&dict)
}

fn store_host(account: &Account) -> String {
    match account.pod.as_deref().filter(|pod| !pod.is_empty()) {
        Some(pod) => format!("p{pod}-buy.itunes.apple.com"),
        None => "buy.itunes.apple.com".to_string(),
    }
}

fn buy_url(account: &Account) -> String {
    format!("https://{}{BUY_PATH}", store_host(account))
}

const BUY_PATH: &str = "/WebObjects/MZFinance.woa/wa/buyProduct";
const TERMS_INFO_URL: &str = "https://amp-account.itunes.apple.com/account/terms/info";
const TERMS_CHECK_PATH: &str = "/WebObjects/MZFinance.woa/wa/termsCheckSrv";
const TERMS_TYPE: &str = "MZStore.NewTermsAndConditionsStatement";
const TERMS_CHECK_LOGIN_REQUIRED: &str = "MZFinance.TermsCheckLoginRequired";

fn purchase_outcome(dict: &HashMap<String, plist::Value>) -> Result<(), ClientError> {
    if is_terms_page_action(dict) {
        return Err(StoreError::TermsAcceptanceRequired.into());
    }

    if let Some(err) = StoreError::from_plist_dict(dict) {
        if let StoreError::LicenseAlreadyExists = err {
            tracing::info!("license already exists");
            return Ok(());
        }
        return Err(err.into());
    }

    let doc_type = dict.get("jingleDocType").and_then(plist::Value::as_string);
    if doc_type == Some("purchaseSuccess") {
        return Ok(());
    }

    // Apple's dialog / customerMessage is the only detail available for failures that
    // carry neither a known `failureType` nor a recognised document type.
    if let Some(message) = crate::error::dialog_error_message(dict).or_else(|| {
        dict.get("customerMessage")
            .and_then(plist::Value::as_string)
            .map(str::trim)
            .filter(|message| !message.is_empty())
            .map(str::to_string)
    }) {
        return Err(StoreError::Unknown {
            code: String::new(),
            message,
        }
        .into());
    }

    if let Some(doc_type) = doc_type {
        tracing::warn!(doc_type, "purchase did not succeed");
    }
    Err(StoreError::PurchaseFailed.into())
}

/// Apple points at the terms page with a `buyProductFailure` document that has
/// no failure code; the `3038` code is mapped in `StoreError::from_failure`.
fn is_terms_page_action(dict: &HashMap<String, plist::Value>) -> bool {
    if dict.get("jingleDocType").and_then(plist::Value::as_string) != Some("buyProductFailure") {
        return false;
    }
    dict.get("action")
        .and_then(plist::Value::as_dictionary)
        .is_some_and(|action| {
            action.get("kind").and_then(plist::Value::as_string) == Some("Goto")
                && action
                    .get("url")
                    .and_then(plist::Value::as_string)
                    .is_some_and(|url| url.contains("termsPage"))
        })
}

/// Accepts the account's pending App Store terms and returns the version that
/// was accepted.
///
/// This is a legal agreement with Apple, so callers must only invoke it after
/// the account holder opts in.
pub async fn accept_terms(client: &AppleClient, account: &Account) -> Result<u64, ClientError> {
    let country = crate::model::storefront::country_code_from_store_front(&account.store_front)
        .ok_or_else(|| {
            ClientError::UnexpectedResponse(
                "account storefront has no country code for terms acceptance".into(),
            )
        })?;

    let version = fetch_terms_version(client, account, country).await?;
    post_terms_acceptance(client, account, version).await?;
    tracing::info!(version, "App Store terms accepted");
    Ok(version)
}

async fn fetch_terms_version(
    client: &AppleClient,
    account: &Account,
    country: &str,
) -> Result<u64, ClientError> {
    let mut url = url::Url::parse(TERMS_INFO_URL).expect("valid terms info URL");
    url.query_pairs_mut()
        .append_pair("cc", &country.to_ascii_lowercase())
        .append_pair("termsType", TERMS_TYPE);

    let (status, body) =
        send_terms_request(client, account, reqwest::Method::GET, &url, None).await?;
    let info = classify_terms_response(status, &body)?;
    terms_version(&info).ok_or_else(|| {
        ClientError::UnexpectedResponse(format!(
            "terms info returned no version: {}",
            String::from_utf8_lossy(&body)
        ))
    })
}

fn terms_version(info: &serde_json::Value) -> Option<u64> {
    fn positive(value: &serde_json::Value) -> Option<u64> {
        match value {
            serde_json::Value::Number(n) => n.as_u64().filter(|v| *v != 0),
            serde_json::Value::String(s) => s.parse::<u64>().ok().filter(|v| *v != 0),
            _ => None,
        }
    }

    info.get("latestTermsVersionId")
        .and_then(positive)
        .or_else(|| info.get("termsVersionId").and_then(positive))
}

async fn post_terms_acceptance(
    client: &AppleClient,
    account: &Account,
    version: u64,
) -> Result<(), ClientError> {
    let url = url::Url::parse(&format!(
        "https://{}{TERMS_CHECK_PATH}",
        store_host(account)
    ))
    .map_err(|e| ClientError::UnexpectedResponse(format!("terms check URL: {e}")))?;
    let payload = serde_json::json!({
        "id": account.directory_services_id,
        "accepted": version,
    })
    .to_string();

    let (status, body) =
        send_terms_request(client, account, reqwest::Method::POST, &url, Some(payload)).await?;
    let accepted = classify_terms_response(status, &body)?;
    require_current_terms(&accepted)
}

fn require_current_terms(value: &serde_json::Value) -> Result<(), ClientError> {
    if value.get("isCurrent").and_then(|v| v.as_bool()) == Some(true) {
        Ok(())
    } else {
        Err(ClientError::UnexpectedResponse(format!(
            "Apple did not confirm terms acceptance: {value}"
        )))
    }
}

async fn send_terms_request(
    client: &AppleClient,
    account: &Account,
    method: reqwest::Method,
    url: &url::Url,
    body: Option<String>,
) -> Result<(reqwest::StatusCode, bytes::Bytes), ClientError> {
    let mut request = client
        .http()
        .request(method, url.as_str())
        .timeout(COMMERCE_REQUEST_TIMEOUT)
        .header("Accept", "application/json")
        .header("iCloud-DSID", &account.directory_services_id)
        .header("X-Dsid", &account.directory_services_id)
        .header("X-Apple-Store-Front", &account.store_front);
    if let Some(body) = body {
        request = request
            .header("Content-Type", "application/json")
            .body(body);
    }
    if !account.password_token.is_empty() {
        request = request.header("X-Token", &account.password_token);
    }

    let response = request.send().await?;
    let status = response.status();
    let body = response.bytes().await?;
    Ok((status, body))
}

/// Shared HTTP/JSON validation for the terms endpoints. Only `401` means the
/// session needs renewing; a `403` is a real refusal and is reported as such.
fn classify_terms_response(
    status: reqwest::StatusCode,
    body: &[u8],
) -> Result<serde_json::Value, ClientError> {
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(StoreError::PasswordTokenExpired.into());
    }
    if !status.is_success() {
        return Err(ClientError::UnexpectedResponse(format!(
            "terms request returned HTTP {status}: {}",
            String::from_utf8_lossy(body)
        )));
    }

    let value: serde_json::Value = serde_json::from_slice(body)
        .map_err(|e| ClientError::UnexpectedResponse(format!("terms response JSON: {e}")))?;
    if value.get("errorMessageKey").and_then(|v| v.as_str()) == Some(TERMS_CHECK_LOGIN_REQUIRED) {
        return Err(StoreError::PasswordTokenExpired.into());
    }
    if let Some(status) = value.get("status").and_then(|v| v.as_i64())
        && status != 0
    {
        return Err(ClientError::UnexpectedResponse(format!(
            "terms request failed with status {status}: {}",
            String::from_utf8_lossy(body)
        )));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The response Apple returns for an account that has not accepted the
    /// current App Store terms.
    fn terms_required() -> HashMap<String, plist::Value> {
        crate::client::plist_xml::parse_plist_response(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="no"?>
<plist version="1.0">
<dict>
<key>pings</key>
<array></array>
<key>jingleDocType</key><string>buyProductFailure</string>
<key>jingleAction</key><string>buyProduct</string>
<key>action</key>
<dict>
<key>kind</key><string>Goto</string>
<key>url</key><string>https://p35-buy.itunes.apple.com/WebObjects/MZFinance.woa/wa/com.apple.jingle.app.finance.DirectAction/termsPage</string>
<key>target</key><string>main</string>
</dict>
</dict>
</plist>"#,
        )
        .unwrap()
    }

    #[test]
    fn terms_page_is_reported_as_opt_in_requirement() {
        assert!(matches!(
            purchase_outcome(&terms_required()),
            Err(ClientError::Store(StoreError::TermsAcceptanceRequired))
        ));
    }

    #[test]
    fn terms_failure_code_is_also_a_terms_requirement() {
        let mut dict = HashMap::new();
        dict.insert("failureType".into(), plist::Value::String("3038".into()));
        assert!(matches!(
            purchase_outcome(&dict),
            Err(ClientError::Store(StoreError::TermsAcceptanceRequired))
        ));
    }

    #[test]
    fn successful_purchase_document_is_not_a_terms_response() {
        let mut dict = HashMap::new();
        dict.insert(
            "jingleDocType".into(),
            plist::Value::String("purchaseSuccess".into()),
        );
        assert!(purchase_outcome(&dict).is_ok());
    }

    /// A `buyProductFailure` without a mapped failure code used to fall through
    /// to success, which made `--purchase` silently do nothing.
    #[test]
    fn unclassified_purchase_failure_is_an_error() {
        let mut dict = HashMap::new();
        dict.insert(
            "jingleDocType".into(),
            plist::Value::String("buyProductFailure".into()),
        );
        assert!(
            purchase_outcome(&dict).is_err(),
            "a failed purchase must never report success"
        );
    }

    #[test]
    fn failure_keeps_apple_customer_message() {
        let mut dict = HashMap::new();
        dict.insert(
            "jingleDocType".into(),
            plist::Value::String("buyProductFailure".into()),
        );
        dict.insert(
            "customerMessage".into(),
            plist::Value::String("Subscription Required".into()),
        );

        match purchase_outcome(&dict) {
            Err(ClientError::Store(StoreError::Unknown { message, .. })) => {
                assert_eq!(message, "Subscription Required");
            }
            other => panic!("expected an unknown store error, got {other:?}"),
        }
    }

    #[test]
    fn license_not_found_is_preserved() {
        let mut dict = HashMap::new();
        dict.insert("failureType".into(), plist::Value::String("9610".into()));
        dict.insert(
            "customerMessage".into(),
            plist::Value::String("License not found".into()),
        );
        assert!(matches!(
            purchase_outcome(&dict),
            Err(ClientError::Store(StoreError::LicenseNotFound))
        ));
    }

    #[test]
    fn only_401_means_the_session_expired() {
        let expired =
            classify_terms_response(reqwest::StatusCode::UNAUTHORIZED, b"{}").unwrap_err();
        assert!(expired.is_token_expired());

        let forbidden = classify_terms_response(reqwest::StatusCode::FORBIDDEN, b"{}").unwrap_err();
        assert!(!forbidden.is_token_expired());
        assert!(forbidden.to_string().contains("403"));
    }

    #[test]
    fn login_required_response_triggers_reauth() {
        let body = br#"{"errorMessageKey":"MZFinance.TermsCheckLoginRequired"}"#;
        let err = classify_terms_response(reqwest::StatusCode::OK, body).unwrap_err();
        assert!(err.is_token_expired());
    }

    #[test]
    fn non_zero_terms_status_is_an_error() {
        let err = classify_terms_response(reqwest::StatusCode::OK, br#"{"status":1}"#).unwrap_err();
        assert!(err.to_string().contains("status 1"));
    }

    #[test]
    fn unaccepted_terms_response_is_an_error() {
        let value = serde_json::json!({ "status": 0, "isCurrent": false });
        assert!(require_current_terms(&value).is_err());
        let value = serde_json::json!({ "status": 0, "isCurrent": true });
        assert!(require_current_terms(&value).is_ok());
    }

    #[test]
    fn terms_version_prefers_the_latest_id_and_accepts_strings() {
        let info = serde_json::json!({
            "termsVersionId": 290570,
            "latestTermsVersionId": 290571
        });
        assert_eq!(terms_version(&info), Some(290571));

        let info = serde_json::json!({
            "termsVersionId": "290570",
            "latestTermsVersionId": null
        });
        assert_eq!(terms_version(&info), Some(290570));

        let info = serde_json::json!({ "latestTermsVersionId": 0 });
        assert_eq!(terms_version(&info), None);
    }

    #[test]
    fn builds_valid_purchase_body_and_platform_pricing_rules() {
        let body = build_purchase_body(544007664, "AABBCCDDEEFF", "STDQ");
        assert_eq!(
            body.get("salableAdamId").and_then(plist::Value::as_string),
            Some("544007664")
        );
        assert_eq!(
            body.get("pricingParameters")
                .and_then(plist::Value::as_string),
            Some("STDQ")
        );
        assert_eq!(
            body.get("productType").and_then(plist::Value::as_string),
            Some("C")
        );

        assert!(allows_arcade_pricing_fallback(Platform::IPhone));
        assert!(allows_arcade_pricing_fallback(Platform::IPad));
        assert!(allows_arcade_pricing_fallback(Platform::AppleTV));
        assert!(allows_arcade_pricing_fallback(Platform::VisionOS));
        assert!(!allows_arcade_pricing_fallback(Platform::MacOS));
    }
}
