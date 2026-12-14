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
            other => return other,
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

    if let Some(err) = StoreError::from_plist_dict(&dict) {
        match err {
            StoreError::LicenseAlreadyExists => {
                tracing::info!("license already exists");
                return Ok(());
            }
            other => return Err(ClientError::Store(other)),
        }
    }

    if dict.get("jingleDocType").and_then(|v| v.as_string()) != Some("purchaseSuccess")
        && let Some(msg) = dict
            .get("customerMessage")
            .and_then(|v| v.as_string())
            .filter(|s| !s.is_empty())
    {
        return Err(ClientError::Store(StoreError::Unknown {
            code: String::new(),
            message: msg.to_string(),
        }));
    }

    Ok(())
}

fn buy_url(account: &Account) -> String {
    let host = match &account.pod {
        Some(pod) => format!("p{pod}-buy.itunes.apple.com"),
        None => "buy.itunes.apple.com".to_string(),
    };
    format!("https://{host}/WebObjects/MZFinance.woa/wa/buyProduct")
}

#[cfg(test)]
mod tests {
    use super::*;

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
