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
            Ok(PurchaseOutcome::Purchased) => return Ok(()),
            Ok(PurchaseOutcome::TermsRequired) => {
                return Err(ClientError::Store(StoreError::TermsAcceptanceRequired));
            }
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
) -> Result<PurchaseOutcome, ClientError> {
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
            return Ok(PurchaseOutcome::Purchased);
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

fn buy_url(account: &Account) -> String {
    let host = match &account.pod {
        Some(pod) => format!("p{pod}-buy.itunes.apple.com"),
        None => "buy.itunes.apple.com".to_string(),
    };
    format!("https://{host}/WebObjects/MZFinance.woa/wa/buyProduct")
}

/// What Apple's `buyProduct` response means for the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PurchaseOutcome {
    Purchased,
    /// Apple blocked the purchase until the account accepts updated terms.
    /// Acceptance is a legal agreement, so it is left to the caller to opt in.
    TermsRequired,
}

const TERMS_INFO_URL: &str = "https://amp-account.itunes.apple.com/account/terms/info";
const TERMS_CHECK_PATH: &str = "/WebObjects/MZFinance.woa/wa/termsCheckSrv";
const TERMS_TYPE: &str = "MZStore.NewTermsAndConditionsStatement";
const TERMS_CHECK_LOGIN_REQUIRED: &str = "MZFinance.TermsCheckLoginRequired";

fn purchase_outcome(dict: &HashMap<String, plist::Value>) -> Result<PurchaseOutcome, ClientError> {
    if is_terms_action(dict) {
        return Ok(PurchaseOutcome::TermsRequired);
    }

    if let Some(err) = StoreError::from_plist_dict(dict) {
        if let StoreError::LicenseAlreadyExists = err {
            tracing::info!("license already exists");
            return Ok(PurchaseOutcome::Purchased);
        }
        return Err(ClientError::Store(err));
    }

    match dict.get("jingleDocType").and_then(plist::Value::as_string) {
        Some("purchaseSuccess") => Ok(PurchaseOutcome::Purchased),
        Some(other) => {
            tracing::warn!(doc_type = other, "purchase did not succeed");
            Err(ClientError::Store(StoreError::PurchaseFailed))
        }
        None => {
            let message = dict
                .get("customerMessage")
                .and_then(plist::Value::as_string)
                .unwrap_or_default();
            if message.is_empty() {
                Err(ClientError::Store(StoreError::PurchaseFailed))
            } else {
                Err(ClientError::Store(StoreError::Unknown {
                    code: String::new(),
                    message: message.to_string(),
                }))
            }
        }
    }
}

fn failure_type(dict: &HashMap<String, plist::Value>) -> Option<String> {
    match dict.get("failureType")? {
        plist::Value::String(s) => Some(s.clone()),
        plist::Value::Integer(i) => i.as_signed().map(|v| v.to_string()),
        _ => None,
    }
}

/// Apple reports a pending terms agreement either through the `3038` failure
/// code or a `buyProductFailure` document that points at the terms page.
fn is_terms_action(dict: &HashMap<String, plist::Value>) -> bool {
    if failure_type(dict).as_deref() == Some("3038") {
        return true;
    }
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
    let (info_url, check_urls) = terms_endpoints(client, account).await;
    let version = fetch_terms_version(client, account, &info_url).await?;

    let mut saw_auth_error = false;
    let mut last_error = None;
    for url in check_urls {
        match post_terms_acceptance(client, account, &url, version).await {
            Ok(()) => {
                tracing::info!(version, "App Store terms accepted");
                return Ok(version);
            }
            // The bag's modern endpoint rejects app-token sessions; fall through
            // to the legacy action before reporting an expired session.
            Err(e) if e.is_token_expired() => saw_auth_error = true,
            Err(e) => {
                tracing::debug!(endpoint = %url, "terms acceptance failed: {e}");
                last_error = Some(e);
            }
        }
    }

    if let Some(e) = last_error {
        return Err(e);
    }
    if saw_auth_error {
        return Err(ClientError::Store(StoreError::PasswordTokenExpired));
    }
    Err(ClientError::UnexpectedResponse(
        "no App Store terms acceptance endpoint available".into(),
    ))
}

/// The bag can advertise the terms endpoints; when it does not, the endpoints
/// Apple's Store clients use today are a safe fallback.
async fn terms_endpoints(client: &AppleClient, account: &Account) -> (url::Url, Vec<url::Url>) {
    let bag = match crate::api::bag::fetch_bag(client).await {
        Ok(bag) => Some(bag),
        Err(e) => {
            tracing::debug!("bag fetch failed, using default terms endpoints: {e}");
            None
        }
    };

    let info_url = bag
        .as_ref()
        .and_then(|bag| bag.terms_info_url.clone())
        .unwrap_or_else(|| url::Url::parse(TERMS_INFO_URL).expect("valid terms info URL"));

    let mut check_urls = Vec::new();
    if let Some(bag_url) = bag.and_then(|bag| bag.terms_check_url) {
        check_urls.push(with_store_pod(bag_url, account.pod.as_deref()));
    }
    let fallback = url::Url::parse(&format!(
        "https://{}{TERMS_CHECK_PATH}",
        store_host(account)
    ))
    .expect("valid terms check URL");
    if !check_urls.contains(&fallback) {
        check_urls.push(fallback);
    }

    (info_url, check_urls)
}

fn store_host(account: &Account) -> String {
    match account.pod.as_deref() {
        Some(pod) => format!("p{pod}-buy.itunes.apple.com"),
        None => "buy.itunes.apple.com".to_string(),
    }
}

/// Store actions answer on the account's pod, but the bag advertises the bare
/// host, so the pod has to be substituted before the request is sent.
fn with_store_pod(mut url: url::Url, pod: Option<&str>) -> url::Url {
    if url.host_str() == Some("buy.itunes.apple.com")
        && let Some(pod) = pod.filter(|p| !p.is_empty())
    {
        url.set_host(Some(&format!("p{pod}-buy.itunes.apple.com")))
            .ok();
    }
    url
}

async fn fetch_terms_version(
    client: &AppleClient,
    account: &Account,
    url: &url::Url,
) -> Result<u64, ClientError> {
    let cc = crate::model::storefront::country_code_from_store_front(&account.store_front)
        .unwrap_or("US")
        .to_ascii_lowercase();

    let mut url = url.clone();
    {
        let mut query = url.query_pairs_mut();
        query.clear();
        query
            .append_pair("cc", &cc)
            .append_pair("termsType", TERMS_TYPE);
    }

    let mut request = client
        .http()
        .get(url.as_str())
        .header("Accept", "application/json")
        .header("iCloud-DSID", &account.directory_services_id)
        .header("X-Dsid", &account.directory_services_id)
        .header("X-Apple-Store-Front", &account.store_front);
    if !account.password_token.is_empty() {
        request = request.header("X-Token", &account.password_token);
    }

    let response = request.send().await?;
    let status = response.status();
    let body = response.bytes().await?;
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(ClientError::Store(StoreError::PasswordTokenExpired));
    }
    if !status.is_success() {
        return Err(ClientError::UnexpectedResponse(format!(
            "terms info request returned HTTP {status}: {}",
            String::from_utf8_lossy(&body)
        )));
    }

    let info: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| ClientError::UnexpectedResponse(format!("terms info JSON: {e}")))?;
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
    url: &url::Url,
    version: u64,
) -> Result<(), ClientError> {
    let payload = serde_json::json!({
        "id": account.directory_services_id,
        "accepted": version,
    })
    .to_string();

    let mut request = client
        .http()
        .post(url.as_str())
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .header("iCloud-DSID", &account.directory_services_id)
        .header("X-Dsid", &account.directory_services_id)
        .header("X-Apple-Store-Front", &account.store_front)
        .body(payload);
    if !account.password_token.is_empty() {
        request = request.header("X-Token", &account.password_token);
    }

    let response = request.send().await?;
    let status = response.status();
    let body = response.bytes().await?;
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(ClientError::Store(StoreError::PasswordTokenExpired));
    }
    if !status.is_success() {
        return Err(ClientError::UnexpectedResponse(format!(
            "terms acceptance returned HTTP {status}: {}",
            String::from_utf8_lossy(&body)
        )));
    }

    let accepted: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| ClientError::UnexpectedResponse(format!("terms acceptance JSON: {e}")))?;
    if accepted.get("errorMessageKey").and_then(|v| v.as_str()) == Some(TERMS_CHECK_LOGIN_REQUIRED)
    {
        return Err(ClientError::Store(StoreError::PasswordTokenExpired));
    }
    if let Some(status) = accepted.get("status").and_then(|v| v.as_i64())
        && status != 0
    {
        return Err(ClientError::UnexpectedResponse(format!(
            "terms acceptance failed with status {status}: {}",
            String::from_utf8_lossy(&body)
        )));
    }
    if accepted.get("isCurrent").and_then(|v| v.as_bool()) != Some(true) {
        return Err(ClientError::UnexpectedResponse(format!(
            "Apple did not confirm terms acceptance: {}",
            String::from_utf8_lossy(&body)
        )));
    }
    Ok(())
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
        let outcome = purchase_outcome(&terms_required()).unwrap();
        assert_eq!(outcome, PurchaseOutcome::TermsRequired);
    }

    #[test]
    fn terms_failure_code_is_also_a_terms_requirement() {
        let mut dict = HashMap::new();
        dict.insert("failureType".into(), plist::Value::String("3038".into()));
        assert_eq!(
            purchase_outcome(&dict).unwrap(),
            PurchaseOutcome::TermsRequired
        );
    }

    #[test]
    fn successful_purchase_document_is_not_a_terms_response() {
        let mut dict = HashMap::new();
        dict.insert(
            "jingleDocType".into(),
            plist::Value::String("purchaseSuccess".into()),
        );
        assert_eq!(purchase_outcome(&dict).unwrap(), PurchaseOutcome::Purchased);
    }

    /// A `buyProductFailure` without a customer message used to fall through to
    /// success, which made `--purchase` silently do nothing.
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
    fn bag_terms_endpoint_is_rewritten_to_the_account_pod() {
        let url = url::Url::parse("https://buy.itunes.apple.com/account/terms").unwrap();
        assert_eq!(
            with_store_pod(url, Some("35")).host_str(),
            Some("p35-buy.itunes.apple.com")
        );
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
