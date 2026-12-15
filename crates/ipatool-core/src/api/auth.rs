use std::collections::HashMap;
use std::time::Duration;
use url::Url;

use crate::client::AppleClient;
use crate::error::{ClientError, StoreError};
use crate::model::Account;
use crate::sap::ActionSigner;

const MAX_ATTEMPTS: u32 = 4;
const MAX_REDIRECTS: u32 = 5;
const AUTH_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Header carrying the SAP signature over the request body.
pub(crate) const ACTION_SIGNATURE_HEADER: &str = "X-Apple-ActionSignature";

pub async fn login(
    client: &AppleClient,
    email: &str,
    password: &str,
    auth_code: Option<&str>,
    auth_url: &Url,
    signer: Option<&dyn ActionSigner>,
) -> Result<Account, ClientError> {
    super::bag::validate_auth_endpoint(auth_url)?;

    let password_with_code = match auth_code {
        Some(code) => format!("{password}{code}"),
        None => password.to_string(),
    };

    let mut attempt = 1u32;
    let mut redirects = 0u32;
    let mut provisioning_steps = 0u32;
    let mut omit_amd_once = false;
    let mut current_url = auth_url.clone();

    loop {
        let body = build_auth_plist(email, &password_with_code, client.guid(), attempt);
        let mut body_bytes = Vec::new();
        plist::to_writer_xml(&mut body_bytes, &body)
            .map_err(|e| ClientError::UnexpectedResponse(format!("plist serialize: {e}")))?;

        tracing::debug!(attempt, url = %current_url, signed = signer.is_some(), "sending auth request");

        let mut request = client
            .http()
            .post(current_url.as_str())
            .header("Content-Type", "application/x-apple-plist")
            .timeout(AUTH_REQUEST_TIMEOUT);

        request =
            crate::adi::maybe_attach_headers(client, &current_url, request, omit_amd_once).await?;
        omit_amd_once = false;

        // Apple signs the exact bytes it receives, so this has to happen after
        // the body is serialized and before it is sent.
        if let Some(signer) = signer {
            let signature = signer.sign(&body_bytes)?;
            request = request.header(ACTION_SIGNATURE_HEADER, encode_base64(&signature));
        }

        let resp = request.body(body_bytes).send().await?;

        let status = resp.status();
        tracing::debug!(%status, "auth response status");

        if status.is_redirection()
            && let Some(location) = resp.headers().get("location")
        {
            redirects += 1;
            if redirects > MAX_REDIRECTS {
                return Err(ClientError::UnexpectedResponse(
                    "too many auth redirects".into(),
                ));
            }

            let new_url = location
                .to_str()
                .map_err(|_| ClientError::MissingHeader("location (invalid)".into()))?;
            tracing::debug!(new_url, "following redirect");
            let new_url = current_url
                .join(new_url)
                .map_err(|e| ClientError::UnexpectedResponse(format!("redirect URL: {e}")))?;

            // The redirect target receives the credentials on the next pass, so
            // it gets the same scrutiny as the endpoint from the bag.
            super::bag::validate_auth_endpoint(&new_url)?;
            current_url = new_url;
            continue;
        }

        let challenge_header =
            header_str(resp.headers(), crate::adi::AMD_DATA_HEADER).map(String::from);

        // Apple answers a sign-in from an unprovisioned machine with this header
        // (`RP`, then `SP`) instead of a verdict on the credentials.
        if let Some(action) =
            header_str(resp.headers(), crate::adi::AMD_ACTION_HEADER).map(String::from)
        {
            tracing::debug!(
                action,
                data_len = challenge_header.as_ref().map_or(0, String::len),
                "device provisioning requested"
            );
            if let crate::adi::AmdActionOutcome::Retry {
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
        }

        let store_front = header_str(resp.headers(), "x-set-apple-store-front")
            .or_else(|| header_str(resp.headers(), "x-apple-request-store-front"))
            .map(String::from);

        let header_dsid = dsid_from_headers(resp.headers());

        let pod = resp
            .headers()
            .get("pod")
            .and_then(|v| v.to_str().ok())
            .map(String::from);

        let resp_body = resp.bytes().await?;

        if resp_body.is_empty() {
            // Apple's application tier drops unsigned sign-in requests with a
            // zero-length 403. Saying so beats reporting an empty response.
            if signer.is_none() && status == reqwest::StatusCode::FORBIDDEN {
                return Err(ClientError::SapSignatureRequired {
                    status: status.as_u16(),
                });
            }

            return Err(ClientError::UnexpectedResponse(format!(
                "empty response (HTTP {status})"
            )));
        }

        let dict: HashMap<String, plist::Value> =
            match crate::client::plist_xml::parse_plist_response(&resp_body) {
                Ok(dict) => dict,
                Err(_) if !status.is_success() => {
                    return Err(ClientError::UnexpectedResponse(format!(
                        "auth endpoint returned HTTP {status} with non-plist body"
                    )));
                }
                Err(e) => return Err(e),
            };

        tracing::debug!(
            len = resp_body.len(),
            failure_type = dict
                .get("failureType")
                .and_then(|v| v.as_string())
                .unwrap_or(""),
            customer_message = dict
                .get("customerMessage")
                .and_then(|v| v.as_string())
                .unwrap_or(""),
            has_password_token = dict.contains_key("passwordToken"),
            "parsed auth response"
        );

        // The same request is sometimes reported in the body rather than a header.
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

        if let Some(err) = StoreError::from_plist_dict(&dict) {
            if err.is_retryable() && attempt < MAX_ATTEMPTS {
                attempt += 1;
                tracing::warn!("retryable error, attempt {attempt}");
                continue;
            }
            return Err(ClientError::Store(err));
        }

        if let Some(dialog_msg) = dialog_error_message(&dict)
            && dict
                .get("passwordToken")
                .and_then(|v| v.as_string())
                .is_none()
        {
            return Err(ClientError::Store(StoreError::Unknown {
                code: "dialog".into(),
                message: dialog_msg,
            }));
        }

        let password_token = dict
            .get("passwordToken")
            .and_then(|v| v.as_string())
            .ok_or_else(|| ClientError::UnexpectedResponse("missing passwordToken".into()))?
            .to_string();

        let ds_person_id = dict
            .get("dsPersonId")
            .map(|v| match v {
                plist::Value::String(s) => s.clone(),
                plist::Value::Integer(i) => {
                    i.as_signed().map_or_else(String::new, |n| n.to_string())
                }
                _ => String::new(),
            })
            .filter(|s| !s.is_empty())
            // `auth/v1/native` leaves it out of the body.
            .or(header_dsid)
            .ok_or_else(|| ClientError::UnexpectedResponse("missing dsPersonId".into()))?;

        let account_info = dict.get("accountInfo").and_then(|v| v.as_dictionary());

        let name = account_info
            .and_then(|d| d.get("address"))
            .and_then(|v| v.as_dictionary())
            .and_then(|d| {
                let first = d.get("firstName")?.as_string()?;
                let last = d.get("lastName")?.as_string()?;
                Some(format!("{first} {last}"))
            })
            .unwrap_or_default();

        let resolved_email = account_info
            .and_then(|d| d.get("appleId"))
            .and_then(|v| v.as_string())
            .filter(|s| !s.is_empty())
            .unwrap_or(email);

        let sf = store_front.unwrap_or_default();

        return Ok(Account {
            email: resolved_email.to_string(),
            password_token,
            directory_services_id: ds_person_id,
            name,
            store_front: sf,
            pod,
            password: None,
        });
    }
}

fn header_str<'a>(headers: &'a reqwest::header::HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

/// The account's DSID as Apple exposes it outside the body: an `X-Dsid`
/// header, or the suffix of the `mz_at0-<dsid>` / `mz_at_ssl-<dsid>` cookies.
fn dsid_from_headers(headers: &reqwest::header::HeaderMap) -> Option<String> {
    if let Some(dsid) = header_str(headers, "x-dsid") {
        return Some(dsid.to_string());
    }

    headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|cookie| {
            let name = cookie.split_once('=')?.0.trim();
            let dsid = name
                .strip_prefix("mz_at0-")
                .or_else(|| name.strip_prefix("mz_at_ssl-"))?;
            (!dsid.is_empty() && dsid.bytes().all(|b| b.is_ascii_digit())).then(|| dsid.to_string())
        })
}

fn dialog_error_message(dict: &HashMap<String, plist::Value>) -> Option<String> {
    let dialog = dict.get("dialog")?.as_dictionary()?;
    let message = dialog
        .get("message")
        .and_then(|v| v.as_string())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            dict.get("customerMessage")
                .and_then(|v| v.as_string())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let explanation = dialog
        .get("explanation")
        .and_then(|v| v.as_string())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match (message, explanation) {
        (Some(m), Some(e)) if m != e => Some(format!("{m}: {e}")),
        (Some(m), _) => Some(m.to_string()),
        (None, Some(e)) => Some(e.to_string()),
        (None, None) => None,
    }
}

fn encode_base64(data: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn build_auth_plist(email: &str, password: &str, guid: &str, attempt: u32) -> plist::Dictionary {
    let mut dict = plist::Dictionary::new();
    dict.insert("appleId".into(), plist::Value::String(email.into()));
    dict.insert("attempt".into(), plist::Value::String(attempt.to_string()));
    dict.insert("guid".into(), plist::Value::String(guid.into()));
    dict.insert("password".into(), plist::Value::String(password.into()));
    dict.insert("rmp".into(), plist::Value::String("0".into()));
    dict.insert("why".into(), plist::Value::String("signIn".into()));
    dict
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{dialog_error_message, dsid_from_headers};
    use crate::error::StoreError;
    use reqwest::header::{HeaderMap, HeaderValue};

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.append(*k, HeaderValue::from_static(v));
        }
        map
    }

    #[test]
    fn dsid_prefers_the_header() {
        let h = headers(&[("x-dsid", "111"), ("set-cookie", "mz_at0-222=x; path=/")]);
        assert_eq!(dsid_from_headers(&h).as_deref(), Some("111"));
    }

    #[test]
    fn dsid_falls_back_to_cookie_names() {
        let h = headers(&[
            ("set-cookie", "mz_at0_fr-333=x; path=/"),
            ("set-cookie", "mz_at_ssl-16530326235=y; path=/; secure"),
        ]);
        assert_eq!(dsid_from_headers(&h).as_deref(), Some("16530326235"));
    }

    #[test]
    fn dsid_ignores_unrelated_cookies() {
        let h = headers(&[("set-cookie", "mz_at0-abc=x"), ("set-cookie", "itspod=36")]);
        assert_eq!(dsid_from_headers(&h), None);
    }

    #[test]
    fn bad_login_without_failure_type_maps_to_auth_code_required() {
        let mut dict = HashMap::new();
        dict.insert(
            "customerMessage".into(),
            plist::Value::String("MZFinance.BadLogin.Configurator_message".into()),
        );
        assert!(matches!(
            StoreError::from_plist_dict(&dict),
            Some(StoreError::AuthCodeRequired)
        ));
    }

    #[test]
    fn extracts_dialog_message_and_explanation() {
        let mut dialog = plist::Dictionary::new();
        dialog.insert(
            "message".into(),
            plist::Value::String("Verification Required".into()),
        );
        dialog.insert(
            "explanation".into(),
            plist::Value::String("Sign in on a trusted device.".into()),
        );
        let mut dict = HashMap::new();
        dict.insert("dialog".into(), plist::Value::Dictionary(dialog));
        assert_eq!(
            dialog_error_message(&dict).as_deref(),
            Some("Verification Required: Sign in on a trusted device.")
        );
    }
}
