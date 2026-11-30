use std::collections::HashMap;
use std::path::Path;

use futures_util::StreamExt;
use indicatif::{ProgressBar, ProgressStyle};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

use crate::client::AppleClient;
use crate::error::{ClientError, StoreError};
use crate::model::Account;

#[derive(Debug, Deserialize)]
pub struct DownloadItem {
    #[serde(rename = "URL")]
    pub url: String,
    pub sinfs: Vec<Sinf>,
    #[serde(default)]
    pub metadata: HashMap<String, plist::Value>,
}

impl DownloadItem {
    pub fn latest_external_version_id(&self) -> Option<String> {
        metadata_string(
            &self.metadata,
            &[
                "softwareVersionExternalIdentifier",
                "externalVersionIdentifier",
            ],
        )
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Sinf {
    pub id: i64,
    #[serde(with = "serde_bytes")]
    pub sinf: Vec<u8>,
}

mod serde_bytes {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let val = plist::Value::deserialize(deserializer)?;
        match val {
            plist::Value::Data(d) => Ok(d),
            _ => Err(serde::de::Error::custom("expected data")),
        }
    }
}

const MAX_DOWNLOAD_ATTEMPTS: u32 = 3;

pub async fn get_download_info(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
    external_version_id: Option<&str>,
) -> Result<DownloadItem, ClientError> {
    for attempt in 0..MAX_DOWNLOAD_ATTEMPTS {
        match try_get_download_info(client, app_id, account, external_version_id).await {
            Err(ClientError::Store(StoreError::TemporarilyUnavailable))
                if attempt + 1 < MAX_DOWNLOAD_ATTEMPTS =>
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

async fn try_get_download_info(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
    external_version_id: Option<&str>,
) -> Result<DownloadItem, ClientError> {
    let dict = fetch_download_product_dict(client, app_id, account, external_version_id).await?;
    download_item_from_response_dict(&dict)
}

#[derive(Debug)]
enum CommerceOutcome {
    Dict(HashMap<String, plist::Value>),
    EmptyHttp403,
    EmptyHttp500,
}

/// Queries `volumeStoreDownloadProduct`, falling back to the bag's
/// `redownloadProduct` and `updateProduct` endpoints when it returns an empty
/// `songList` or `"No Longer Available"`.
pub(crate) async fn fetch_download_product_dict(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
    external_version_id: Option<&str>,
) -> Result<HashMap<String, plist::Value>, ClientError> {
    let volume_url = download_url(account, client.guid());
    let mut dict = match send_commerce_download_request(
        client,
        &volume_url,
        "externalVersionId",
        app_id,
        account,
        external_version_id,
    )
    .await?
    {
        CommerceOutcome::Dict(d) => d,
        CommerceOutcome::EmptyHttp403 => {
            return Err(ClientError::UnexpectedResponse(
                "empty response (HTTP 403 Forbidden)".into(),
            ));
        }
        CommerceOutcome::EmptyHttp500 => {
            return Err(ClientError::UnexpectedResponse(
                "empty response (HTTP 500 Internal Server Error)".into(),
            ));
        }
    };

    if !is_empty_download_response(&dict) && !is_unavailable_download_response(&dict) {
        return Ok(dict);
    }

    tracing::debug!(
        app_id,
        "volumeStoreDownloadProduct returned no items; falling back to redownloadProduct"
    );

    let bag = crate::api::bag::fetch_bag(client).await?;
    let Some(redownload_base) = bag.redownload_url else {
        return Ok(dict);
    };

    let resolved_version = match external_version_id {
        Some(vid) => Some(vid.to_string()),
        None => lookup_latest_ios_external_version_id(client, app_id, account).await?,
    };

    let redownload_url = format!("{}?guid={}", redownload_base, client.guid());
    let outcome = send_commerce_download_request(
        client,
        &redownload_url,
        "appExtVrsId",
        app_id,
        account,
        resolved_version.as_deref(),
    )
    .await?;

    let needs_update_fallback = match &outcome {
        CommerceOutcome::EmptyHttp403 | CommerceOutcome::EmptyHttp500 => true,
        CommerceOutcome::Dict(d) => is_unavailable_download_response(d),
    };

    if needs_update_fallback
        && let (Some(update_base), Some(ver)) = (&bag.update_url, resolved_version.as_deref())
    {
        tracing::debug!(app_id, ver, "falling back to updateProduct");
        let update_url = format!("{}?guid={}", update_base, client.guid());
        if let CommerceOutcome::Dict(mut update_dict) = send_commerce_download_request(
            client,
            &update_url,
            "appExtVrsId",
            app_id,
            account,
            Some(ver),
        )
        .await?
        {
            normalize_download_failure(&mut update_dict);
            return Ok(update_dict);
        }
    }

    match outcome {
        CommerceOutcome::Dict(mut redownload_dict) => {
            normalize_download_failure(&mut redownload_dict);
            Ok(redownload_dict)
        }
        CommerceOutcome::EmptyHttp403 => {
            normalize_download_failure(&mut dict);
            Err(ClientError::UnexpectedResponse(
                "redownload endpoint returned empty HTTP 403".into(),
            ))
        }
        CommerceOutcome::EmptyHttp500 => {
            normalize_download_failure(&mut dict);
            Err(ClientError::UnexpectedResponse(
                "redownload endpoint returned empty HTTP 500".into(),
            ))
        }
    }
}

async fn send_commerce_download_request(
    client: &AppleClient,
    url: &str,
    version_key: &str,
    app_id: i64,
    account: &Account,
    external_version_id: Option<&str>,
) -> Result<CommerceOutcome, ClientError> {
    let mut body = plist::Dictionary::new();
    body.insert("salableAdamId".into(), plist::Value::Integer(app_id.into()));
    body.insert(
        "guid".into(),
        plist::Value::String(client.guid().to_string()),
    );
    body.insert("creditDisplay".into(), plist::Value::String(String::new()));
    body.insert("serialNumber".into(), plist::Value::String("0".into()));

    if let Some(vid) = external_version_id {
        body.insert(version_key.into(), plist::Value::String(vid.to_string()));
    }

    let mut body_bytes = Vec::new();
    plist::to_writer_xml(&mut body_bytes, &body)
        .map_err(|e| ClientError::UnexpectedResponse(format!("plist serialize: {e}")))?;

    tracing::debug!(
        %url,
        dsid = %account.directory_services_id,
        store_front = %account.store_front,
        token_len = account.password_token.len(),
        version_key,
        has_version = external_version_id.is_some(),
        "sending commerce download request"
    );

    let parsed_url = url::Url::parse(url)
        .map_err(|e| ClientError::UnexpectedResponse(format!("download URL: {e}")))?;

    send_commerce_request(
        client,
        &parsed_url,
        &body_bytes,
        "application/x-apple-plist",
        None,
        account,
    )
    .await
}

/// Sends a Store commerce `body` to `url` with the account's token and Store
/// AMD proof, servicing any AMD provisioning action Apple requests.
/// `user_agent` overrides the client's Configurator User-Agent.
async fn send_commerce_request(
    client: &AppleClient,
    url: &url::Url,
    body_bytes: &[u8],
    content_type: &str,
    user_agent: Option<&str>,
    account: &Account,
) -> Result<CommerceOutcome, ClientError> {
    let mut provisioning_steps = 0u32;
    let mut omit_amd_once = false;

    loop {
        let mut request = client
            .http()
            .post(url.as_str())
            .header("Content-Type", content_type)
            .header("iCloud-DSID", &account.directory_services_id)
            .header("X-Dsid", &account.directory_services_id);
        if let Some(user_agent) = user_agent {
            request = request.header("User-Agent", user_agent);
        }
        if !account.password_token.is_empty() {
            request = request.header("X-Token", &account.password_token);
        }
        if !account.store_front.is_empty() {
            request = request.header("X-Apple-Store-Front", &account.store_front);
        }

        request = crate::adi::maybe_attach_headers(
            client,
            url,
            request,
            std::mem::take(&mut omit_amd_once),
        )
        .await?;

        let resp = request.body(body_bytes.to_vec()).send().await?;

        let status = resp.status();
        tracing::debug!(%status, "download response status");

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

        let has_www_authenticate = resp
            .headers()
            .contains_key(reqwest::header::WWW_AUTHENTICATE);
        let resp_body = resp.bytes().await?;
        tracing::debug!(len = resp_body.len(), "download response body");
        if status == reqwest::StatusCode::FORBIDDEN && resp_body.is_empty() && !has_www_authenticate
        {
            return Ok(CommerceOutcome::EmptyHttp403);
        }
        if status == reqwest::StatusCode::INTERNAL_SERVER_ERROR && resp_body.is_empty() {
            return Ok(CommerceOutcome::EmptyHttp500);
        }
        if resp_body.is_empty() {
            return Err(ClientError::UnexpectedResponse(format!(
                "download endpoint returned empty response (HTTP {status})"
            )));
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

        return Ok(CommerceOutcome::Dict(dict));
    }
}

fn has_non_empty_song_list(dict: &HashMap<String, plist::Value>) -> bool {
    match dict.get("songList") {
        Some(plist::Value::Array(items)) => !items.is_empty(),
        Some(plist::Value::Dictionary(map)) => !map.is_empty(),
        _ => false,
    }
}

fn is_empty_download_response(dict: &HashMap<String, plist::Value>) -> bool {
    let failure_empty = dict
        .get("failureType")
        .and_then(plist::Value::as_string)
        .is_none_or(str::is_empty)
        && !matches!(dict.get("failureType"), Some(plist::Value::Integer(_)));
    let msg_empty = dict
        .get("customerMessage")
        .and_then(plist::Value::as_string)
        .is_none_or(str::is_empty);

    failure_empty && msg_empty && !has_non_empty_song_list(dict)
}

fn is_unavailable_download_response(dict: &HashMap<String, plist::Value>) -> bool {
    if has_non_empty_song_list(dict) {
        return false;
    }
    let failure_empty = dict
        .get("failureType")
        .and_then(plist::Value::as_string)
        .is_none_or(str::is_empty)
        && !matches!(dict.get("failureType"), Some(plist::Value::Integer(_)));
    if !failure_empty {
        return false;
    }
    let msg = dict
        .get("customerMessage")
        .and_then(plist::Value::as_string)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    msg == "no longer available" || msg.ends_with(" no longer available")
}

fn normalize_download_failure(dict: &mut HashMap<String, plist::Value>) {
    if !has_non_empty_song_list(dict)
        && dict
            .get("failureType")
            .and_then(plist::Value::as_string)
            .is_none_or(str::is_empty)
        && !matches!(dict.get("failureType"), Some(plist::Value::Integer(_)))
        && let Some(code) = dict
            .get("metrics")
            .and_then(plist::Value::as_dictionary)
            .and_then(|m| m.get("messageCode"))
            .and_then(metadata_value_to_string)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    {
        dict.insert("failureType".into(), plist::Value::String(code));
    }

    if has_non_empty_song_list(dict) {
        return;
    }

    let collapse = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");

    let message = dict
        .get("customerMessage")
        .and_then(plist::Value::as_string)
        .map(collapse)
        .unwrap_or_default();

    if message.eq_ignore_ascii_case("sign in to the itunes store")
        || message.eq_ignore_ascii_case("sign-in required")
    {
        dict.insert("failureType".into(), plist::Value::String("2034".into()));
        return;
    }

    if dict.contains_key("failureType")
        && dict
            .get("failureType")
            .and_then(plist::Value::as_string)
            .is_none_or(|s| !s.is_empty())
    {
        return;
    }

    const UNAVAILABLE: &str = "Redownload Unavailable with This Apple Account";
    let dialog = dict.get("dialog").and_then(plist::Value::as_dictionary);
    let dialog_msg = dialog
        .and_then(|d| d.get("message"))
        .and_then(plist::Value::as_string)
        .map(collapse)
        .unwrap_or_default();

    if message == UNAVAILABLE || dialog_msg == UNAVAILABLE {
        dict.insert("failureType".into(), plist::Value::String("9610".into()));
    }
}

/// Resolves the current external version identifier for `app_id` in the
/// account's storefront before querying `redownloadProduct` (which can omit
/// items or serve a tvOS slice when called unpinned). Returns `Ok(None)` when
/// the app is delisted (`404` on the App Store catalog) so delisted owned apps
/// can still be redownloaded unpinned.
async fn lookup_latest_ios_external_version_id(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
) -> Result<Option<String>, ClientError> {
    let cc = crate::model::storefront::country_code_from_store_front(&account.store_front)
        .unwrap_or("US")
        .to_ascii_lowercase();
    let app_id_str = app_id.to_string();

    for catalog in ["enterprisestore", "iphone", "ipad"] {
        let mut lookup_url = url::Url::parse(
            "https://uclient-api.itunes.apple.com/WebObjects/MZStorePlatform.woa/wa/lookup",
        )
        .expect("valid uclient lookup URL");
        lookup_url
            .query_pairs_mut()
            .append_pair("version", "2")
            .append_pair("id", &app_id_str)
            .append_pair("p", "mdm-lockup")
            .append_pair("caller", "MDM")
            .append_pair("platform", catalog)
            .append_pair("cc", &cc)
            .append_pair("l", "en");

        let resp = client.http().get(lookup_url).send().await?;
        if !resp.status().is_success() {
            continue;
        }
        let raw = resp.bytes().await?;
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&raw) else {
            continue;
        };
        let Some(offers) = json
            .get("results")
            .and_then(|r| r.get(&app_id_str))
            .and_then(|item| item.get("offers"))
            .and_then(serde_json::Value::as_array)
        else {
            continue;
        };
        let Some(first_offer) = offers.first() else {
            continue;
        };

        if let Some(ext_id) = first_offer
            .get("version")
            .and_then(|v| v.get("externalId"))
            .and_then(json_scalar_to_string)
            .filter(|s| !s.is_empty())
        {
            return Ok(Some(ext_id));
        }

        if let Some(buy_params) = first_offer
            .get("buyParams")
            .and_then(serde_json::Value::as_str)
            && let Some((_, ext_id)) =
                url::form_urlencoded::parse(buy_params.as_bytes()).find(|(k, _)| k == "appExtVrsId")
            && !ext_id.is_empty()
        {
            return Ok(Some(ext_id.into_owned()));
        }
    }

    // Fallback to the public App Store catalog API (covers Apple Arcade & detects 404 delisted apps).
    let catalog_url =
        format!("https://apps.apple.com/api/apps/v1/catalog/{cc}/apps/{app_id}?platform=iphone");
    let resp = client.http().get(&catalog_url).send().await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(ClientError::UnexpectedResponse(format!(
            "catalog version lookup returned HTTP {}",
            resp.status()
        )));
    }
    let raw = resp.bytes().await?;
    let json: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|e| ClientError::UnexpectedResponse(format!("catalog JSON: {e}")))?;
    if let Some(ext_id) = json
        .get("data")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("attributes"))
        .and_then(|attr| attr.get("platformAttributes"))
        .and_then(|pa| pa.get("ios"))
        .and_then(|ios| ios.get("externalVersionId"))
        .and_then(json_scalar_to_string)
        .filter(|s| !s.is_empty())
    {
        return Ok(Some(ext_id));
    }

    Err(ClientError::UnexpectedResponse(format!(
        "could not resolve latest externalVersionId for app {app_id} in storefront {cc}"
    )))
}

fn json_scalar_to_string(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn download_item_from_response_dict(
    dict: &HashMap<String, plist::Value>,
) -> Result<DownloadItem, ClientError> {
    match StoreError::from_plist_dict(dict) {
        Some(StoreError::LicenseAlreadyExists) => {
            if let Some(item) = download_item_from_dict(dict)? {
                Ok(item)
            } else {
                Err(ClientError::Store(StoreError::PasswordTokenExpired))
            }
        }
        Some(err) => Err(ClientError::Store(err)),
        None => {
            if let Some(item) = download_item_from_dict(dict)? {
                Ok(item)
            } else {
                Err(ClientError::UnexpectedResponse("missing songList".into()))
            }
        }
    }
}

fn download_item_from_dict(
    dict: &HashMap<String, plist::Value>,
) -> Result<Option<DownloadItem>, ClientError> {
    let Some(song_list) = dict.get("songList") else {
        return Ok(None);
    };

    let song_list = song_list
        .as_array()
        .ok_or_else(|| ClientError::UnexpectedResponse("invalid songList".into()))?;

    let first = song_list
        .first()
        .ok_or_else(|| ClientError::UnexpectedResponse("empty songList".into()))?;

    plist::from_value(first)
        .map(Some)
        .map_err(ClientError::PlistDe)
}

fn metadata_string(metadata: &HashMap<String, plist::Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| metadata.get(*key).and_then(metadata_value_to_string))
}

fn metadata_value_to_string(value: &plist::Value) -> Option<String> {
    match value {
        plist::Value::String(s) => Some(s.clone()),
        plist::Value::Integer(i) => i.as_signed().map(|n| n.to_string()),
        _ => None,
    }
}

pub async fn download_file(
    client: &AppleClient,
    url: &str,
    dest: &Path,
    show_progress: bool,
) -> Result<(), ClientError> {
    let existing_size = if dest.exists() {
        tokio::fs::metadata(dest)
            .await
            .map(|m| m.len())
            .unwrap_or(0)
    } else {
        0
    };

    let mut req = client.http().get(url);
    if existing_size > 0 {
        req = req.header("Range", format!("bytes={existing_size}-"));
        tracing::info!(existing_size, "resuming download");
    }

    let resp = req.send().await?;

    if resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        tracing::info!("file already fully downloaded");
        return Ok(());
    }

    let total_size = resp.content_length().map(|cl| cl + existing_size);

    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dest)
        .await
        .map_err(|e| ClientError::UnexpectedResponse(format!("open file: {e}")))?;

    let pb = if show_progress {
        let pb = match total_size {
            Some(total) => {
                let pb = ProgressBar::new(total);
                pb.set_style(
                    ProgressStyle::default_bar()
                        .template("{msg} [{bar:40}] {bytes}/{total_bytes} ({eta})")
                        .unwrap()
                        .progress_chars("=> "),
                );
                pb.set_position(existing_size);
                pb
            }
            None => {
                let pb = ProgressBar::new_spinner();
                pb.set_style(
                    ProgressStyle::default_spinner()
                        .template("{msg} {bytes} {elapsed}")
                        .unwrap(),
                );
                pb
            }
        };
        pb.set_message("Downloading");
        Some(pb)
    } else {
        None
    };

    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        file.write_all(&chunk)
            .await
            .map_err(|e| ClientError::UnexpectedResponse(format!("write: {e}")))?;
        if let Some(ref pb) = pb {
            pb.inc(chunk.len() as u64);
        }
    }

    file.flush()
        .await
        .map_err(|e| ClientError::UnexpectedResponse(format!("flush: {e}")))?;

    if let Some(pb) = pb {
        pb.finish_with_message("Download complete");
    }

    Ok(())
}

fn download_url(account: &Account, guid: &str) -> String {
    let host = match &account.pod {
        Some(pod) => format!("p{pod}-buy.itunes.apple.com"),
        None => "buy.itunes.apple.com".to_string(),
    };
    format!("https://{host}/WebObjects/MZFinance.woa/wa/volumeStoreDownloadProduct?guid={guid}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_download_item() -> plist::Value {
        let mut sinf = plist::Dictionary::new();
        sinf.insert("id".into(), plist::Value::Integer(1.into()));
        sinf.insert("sinf".into(), plist::Value::Data(vec![1, 2, 3]));

        let mut item = plist::Dictionary::new();
        item.insert(
            "URL".into(),
            plist::Value::String("https://example.invalid/app.ipa".into()),
        );
        item.insert(
            "sinfs".into(),
            plist::Value::Array(vec![plist::Value::Dictionary(sinf)]),
        );

        plist::Value::Dictionary(item)
    }

    #[test]
    fn download_item_wins_over_license_already_exists_marker() {
        let mut dict = HashMap::new();
        dict.insert("failureType".into(), plist::Value::String("5002".into()));
        dict.insert(
            "customerMessage".into(),
            plist::Value::String("license already exists".into()),
        );
        dict.insert(
            "songList".into(),
            plist::Value::Array(vec![sample_download_item()]),
        );

        let item = download_item_from_response_dict(&dict).unwrap();

        assert_eq!(item.url, "https://example.invalid/app.ipa");
        assert_eq!(item.sinfs[0].id, 1);
        assert_eq!(item.sinfs[0].sinf, vec![1, 2, 3]);
    }

    #[test]
    fn bare_license_already_exists_requires_reauth_for_download() {
        let mut dict = HashMap::new();
        dict.insert("failureType".into(), plist::Value::String("5002".into()));
        dict.insert(
            "customerMessage".into(),
            plist::Value::String("license already exists".into()),
        );

        let err = download_item_from_response_dict(&dict).unwrap_err();

        assert!(err.is_token_expired());
    }

    #[test]
    fn download_item_reads_current_latest_version_id() {
        let mut item = plist::Dictionary::new();
        item.insert(
            "URL".into(),
            plist::Value::String("https://example.invalid/app.ipa".into()),
        );
        item.insert("sinfs".into(), plist::Value::Array(Vec::new()));
        let mut metadata = plist::Dictionary::new();
        metadata.insert(
            "softwareVersionExternalIdentifier".into(),
            plist::Value::Integer(887118713.into()),
        );
        item.insert("metadata".into(), plist::Value::Dictionary(metadata));

        let item: DownloadItem = plist::from_value(&plist::Value::Dictionary(item)).unwrap();

        assert_eq!(
            item.latest_external_version_id().as_deref(),
            Some("887118713")
        );
    }

    #[test]
    fn download_item_reads_legacy_latest_version_id() {
        let mut item = plist::Dictionary::new();
        item.insert(
            "URL".into(),
            plist::Value::String("https://example.invalid/app.ipa".into()),
        );
        item.insert("sinfs".into(), plist::Value::Array(Vec::new()));
        let mut metadata = plist::Dictionary::new();
        metadata.insert(
            "externalVersionIdentifier".into(),
            plist::Value::String("12345678".into()),
        );
        item.insert("metadata".into(), plist::Value::Dictionary(metadata));

        let item: DownloadItem = plist::from_value(&plist::Value::Dictionary(item)).unwrap();

        assert_eq!(
            item.latest_external_version_id().as_deref(),
            Some("12345678")
        );
    }

    #[test]
    fn download_item_does_not_guess_latest_version_id_from_array() {
        let mut item = plist::Dictionary::new();
        item.insert(
            "URL".into(),
            plist::Value::String("https://example.invalid/app.ipa".into()),
        );
        item.insert("sinfs".into(), plist::Value::Array(Vec::new()));
        let mut metadata = plist::Dictionary::new();
        metadata.insert(
            "softwareVersionExternalIdentifiers".into(),
            plist::Value::Array(vec![plist::Value::Integer(887118713.into())]),
        );
        item.insert("metadata".into(), plist::Value::Dictionary(metadata));

        let item: DownloadItem = plist::from_value(&plist::Value::Dictionary(item)).unwrap();

        assert_eq!(item.latest_external_version_id(), None);
    }

    #[test]
    fn detects_empty_and_unavailable_volume_store_responses() {
        let mut empty = HashMap::new();
        empty.insert("songList".into(), plist::Value::Array(Vec::new()));
        assert!(is_empty_download_response(&empty));
        assert!(!is_unavailable_download_response(&empty));

        let mut unavail = HashMap::new();
        unavail.insert(
            "customerMessage".into(),
            plist::Value::String("Item is No Longer Available".into()),
        );
        assert!(is_unavailable_download_response(&unavail));
        assert!(!is_empty_download_response(&unavail));
    }

    #[test]
    fn normalizes_redownload_unavailable_dialog_to_license_not_found() {
        let mut dialog = plist::Dictionary::new();
        dialog.insert(
            "message".into(),
            plist::Value::String("Redownload Unavailable with This Apple Account".into()),
        );
        let mut dict = HashMap::new();
        dict.insert("dialog".into(), plist::Value::Dictionary(dialog));

        normalize_download_failure(&mut dict);

        let err = download_item_from_response_dict(&dict).unwrap_err();
        assert!(err.is_license_not_found());
    }
}
