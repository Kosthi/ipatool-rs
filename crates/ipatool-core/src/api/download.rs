use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use indicatif::{ProgressBar, ProgressStyle};
use serde::Deserialize;
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio_util::sync::CancellationToken;

use crate::client::AppleClient;
use crate::error::{ClientError, StoreError};
use crate::model::{Account, PackageFormat, Platform};

const SAFARI_STOREFRONT_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15";
const COMMERCE_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Coalesces small HTTP/2 TLS frames before dispatching blocking `tokio::fs::File` writes.
const STREAM_WRITE_BUFFER_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Deserialize)]
pub struct DownloadItem {
    #[serde(rename = "URL")]
    pub url: String,
    #[serde(default)]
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

    /// Determines the actual deliverable archive format (`ipa` vs `pkg`) for this download item.
    ///
    /// Native macOS App Store packages arrive as `.pkg` (XAR) installers (often carrying `dpInfo`
    /// instead of mobile `sinf` blobs). iPhone/iPad apps offered on Apple silicon Macs arrive as
    /// mobile `.ipa` archives instead; those are rejected for macOS before any byte is downloaded,
    /// since they are fetched through the iPhone/iPad platforms.
    pub fn resolved_package_format(
        &self,
        requested_platform: Platform,
    ) -> Result<PackageFormat, ClientError> {
        let software_platform = self
            .metadata
            .get("software-platform")
            .and_then(plist::Value::as_string)
            .map(str::trim)
            .unwrap_or("");
        let product_type = self
            .metadata
            .get("product-type")
            .and_then(plist::Value::as_string)
            .map(str::trim)
            .unwrap_or("");
        let has_mobile_sinfs = self
            .sinfs
            .iter()
            .any(|s| !s.sinf.is_empty() && s.dp_info.is_empty());
        let has_mac_dp_info = self.sinfs.iter().any(|s| !s.dp_info.is_empty());
        let url_looks_pkg = self
            .url
            .split('?')
            .next()
            .unwrap_or(&self.url)
            .to_ascii_lowercase()
            .ends_with(".pkg");
        let mac_meta = software_platform.eq_ignore_ascii_case("macos")
            || (software_platform.is_empty() && product_type.eq_ignore_ascii_case("mac-os-app"));

        match requested_platform {
            Platform::IPhone | Platform::IPad | Platform::AppleTV | Platform::VisionOS => {
                // Universal Purchase apps (macOS + iOS/tvOS/visionOS sharing one Adam ID) can
                // carry `mac-os-app` / `macos` metadata even when Apple delivers a mobile `.ipa`
                // with mobile `sinf` blobs. Only reject an actual `.pkg` / `dpInfo` package, or
                // macOS metadata that has no mobile `sinf` blobs.
                if url_looks_pkg || has_mac_dp_info || (mac_meta && !has_mobile_sinfs) {
                    return Err(ClientError::UnexpectedResponse(format!(
                        "App Store returned a macOS package for requested {} platform",
                        requested_platform.display_name()
                    )));
                }
                Ok(PackageFormat::Ipa)
            }
            Platform::MacOS => {
                let mobile_meta = if !software_platform.is_empty() {
                    software_platform.eq_ignore_ascii_case("ios")
                } else {
                    product_type.eq_ignore_ascii_case("ios-app")
                };

                if mobile_meta || (!url_looks_pkg && has_mobile_sinfs) {
                    return Err(ClientError::UnexpectedResponse(
                        "App Store returned an iPhone/iPad package for the requested macOS platform; \
                         iOS apps offered on Apple silicon Macs must be downloaded with \
                         --platform iphone or --platform ipad, or if this is a delisted universal app, \
                         pass its macOS version id explicitly with --version-id"
                            .into(),
                    ));
                }
                Ok(PackageFormat::Pkg)
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Sinf {
    #[serde(default)]
    pub id: i64,
    #[serde(default, with = "serde_opt_bytes")]
    pub sinf: Vec<u8>,
    #[serde(default, rename = "dpInfo", with = "serde_opt_bytes")]
    pub dp_info: Vec<u8>,
}

mod serde_opt_bytes {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let val = Option::<plist::Value>::deserialize(deserializer)?;
        match val {
            Some(plist::Value::Data(d)) => Ok(d),
            None => Ok(Vec::new()),
            Some(_) => Err(serde::de::Error::custom("expected plist data")),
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
    get_download_info_for_platform(
        client,
        app_id,
        account,
        external_version_id,
        Platform::IPhone,
    )
    .await
}

pub async fn get_download_info_for_platform(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
    external_version_id: Option<&str>,
    platform: Platform,
) -> Result<DownloadItem, ClientError> {
    for attempt in 0..MAX_DOWNLOAD_ATTEMPTS {
        match try_get_download_info(client, app_id, account, external_version_id, platform).await {
            Err(ClientError::Store(StoreError::TemporarilyUnavailable))
                if attempt + 1 < MAX_DOWNLOAD_ATTEMPTS =>
            {
                let delay = 5 * (attempt as u64 + 1);
                tracing::warn!(
                    attempt = attempt + 1,
                    delay,
                    "temporarily unavailable, retrying"
                );
                tokio::time::sleep(Duration::from_secs(delay)).await;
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
    platform: Platform,
) -> Result<DownloadItem, ClientError> {
    let (dict, pinned_version) = fetch_download_product_dict_for_platform(
        client,
        app_id,
        account,
        external_version_id,
        platform,
    )
    .await?;
    let item = download_item_from_response_dict(&dict)?;
    let _ = item.resolved_package_format(platform)?;
    if platform == Platform::AppleTV && pinned_version.is_none() {
        preflight_tvos_slice(client.http(), &item.url).await?;
    }
    Ok(item)
}

/// An unpinned tvOS request (a delisted app with no catalog version to pin) can be served the
/// iOS slice of a universal app. Reads the remote `Info.plist` over HTTP `Range` so a wrong
/// slice is rejected before the whole package is downloaded. If the preflight itself fails,
/// the slice is still verified after the download.
async fn preflight_tvos_slice(http: &reqwest::Client, url: &str) -> Result<(), ClientError> {
    match crate::ipa::partial_zip::read_remote_info_plist(http, url).await {
        Ok(info) if !Platform::AppleTV.matches_info_plist_slice(&info.plist) => {
            let detected = Platform::detect_from_info_plist(&info.plist)
                .map_or("unknown", Platform::display_name);
            Err(ClientError::UnexpectedResponse(format!(
                "App Store offered the {detected} slice of this app instead of tvOS"
            )))
        }
        Ok(_) => Ok(()),
        Err(err) => {
            tracing::debug!("tvOS slice preflight failed ({err}); verifying after download");
            Ok(())
        }
    }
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
#[allow(dead_code)]
pub(crate) async fn fetch_download_product_dict(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
    external_version_id: Option<&str>,
) -> Result<HashMap<String, plist::Value>, ClientError> {
    fetch_download_product_dict_for_platform(
        client,
        app_id,
        account,
        external_version_id,
        Platform::IPhone,
    )
    .await
    .map(|(dict, _)| dict)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VersionLookupIntent {
    Download,
    ListVersions,
}

/// Returns the commerce response along with the `externalVersionId` the request was pinned to
/// (`None` when no platform-specific version could be resolved).
pub(crate) async fn fetch_download_product_dict_for_platform(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
    external_version_id: Option<&str>,
    platform: Platform,
) -> Result<(HashMap<String, plist::Value>, Option<String>), ClientError> {
    fetch_download_product_dict_with_intent(
        client,
        app_id,
        account,
        external_version_id,
        platform,
        VersionLookupIntent::Download,
    )
    .await
}

pub(crate) async fn fetch_download_product_dict_for_version_list(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
    platform: Platform,
) -> Result<(HashMap<String, plist::Value>, Option<String>), ClientError> {
    fetch_download_product_dict_with_intent(
        client,
        app_id,
        account,
        None,
        platform,
        VersionLookupIntent::ListVersions,
    )
    .await
}

async fn fetch_download_product_dict_with_intent(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
    external_version_id: Option<&str>,
    platform: Platform,
    intent: VersionLookupIntent,
) -> Result<(HashMap<String, plist::Value>, Option<String>), ClientError> {
    // Universal App Store listings share a single `app_id` across iOS, tvOS, macOS, and visionOS;
    // unpinned `volumeStoreDownloadProduct` calls default to the iOS slice. Pre-resolve the
    // platform-specific `externalVersionId` for non-iOS platforms when unpinned.
    let pre_pinned_version: Option<String> = match external_version_id {
        Some(vid) => Some(vid.to_string()),
        None if platform.requires_pinned_version_lookup() => {
            lookup_latest_platform_external_version_id(client, app_id, account, platform, intent)
                .await?
        }
        None => None,
    };

    let volume_url = download_url(account, client.guid());
    let mut dict = match send_commerce_download_request(
        client,
        &volume_url,
        "externalVersionId",
        app_id,
        account,
        pre_pinned_version.as_deref(),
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
        return Ok((dict, pre_pinned_version));
    }

    tracing::debug!(
        app_id,
        %platform,
        "volumeStoreDownloadProduct returned no items; falling back to redownloadProduct"
    );

    let bag = crate::api::bag::fetch_bag(client).await?;
    let Some(redownload_base) = bag.redownload_url else {
        return Ok((dict, pre_pinned_version));
    };

    let resolved_version = match pre_pinned_version {
        Some(vid) => Some(vid),
        None if !platform.requires_pinned_version_lookup() => {
            lookup_latest_platform_external_version_id(client, app_id, account, platform, intent)
                .await?
        }
        None => None,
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
        tracing::debug!(app_id, ver, %platform, "falling back to updateProduct");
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
            return Ok((update_dict, resolved_version));
        }
    }

    match outcome {
        CommerceOutcome::Dict(mut redownload_dict) => {
            normalize_download_failure(&mut redownload_dict);
            Ok((redownload_dict, resolved_version))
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

pub(crate) fn build_commerce_download_body(
    version_key: &str,
    app_id: i64,
    guid: &str,
    external_version_id: Option<&str>,
) -> plist::Dictionary {
    let mut body = plist::Dictionary::new();
    body.insert("salableAdamId".into(), plist::Value::Integer(app_id.into()));
    body.insert("guid".into(), plist::Value::String(guid.to_string()));
    body.insert("creditDisplay".into(), plist::Value::String(String::new()));
    body.insert("serialNumber".into(), plist::Value::String("0".into()));

    if let Some(vid) = external_version_id.filter(|s| !s.is_empty()) {
        body.insert(version_key.into(), plist::Value::String(vid.to_string()));
    }
    body
}

async fn send_commerce_download_request(
    client: &AppleClient,
    url: &str,
    version_key: &str,
    app_id: i64,
    account: &Account,
    external_version_id: Option<&str>,
) -> Result<CommerceOutcome, ClientError> {
    let body =
        build_commerce_download_body(version_key, app_id, client.guid(), external_version_id);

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

        let resp = request
            .timeout(COMMERCE_REQUEST_TIMEOUT)
            .body(body_bytes.to_vec())
            .send()
            .await?;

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

/// Resolves the current platform-specific `externalVersionId` for `app_id` in the account's
/// storefront so universal App Store apps select the right OS slice (`ios`, `appletvos`, `osx`,
/// or `vision`) rather than defaulting to iOS.
async fn lookup_latest_platform_external_version_id(
    client: &AppleClient,
    app_id: i64,
    account: &Account,
    platform: Platform,
    intent: VersionLookupIntent,
) -> Result<Option<String>, ClientError> {
    let cc = crate::model::storefront::country_code_from_store_front(&account.store_front)
        .unwrap_or("US")
        .to_ascii_lowercase();

    match platform {
        Platform::IPhone | Platform::IPad => {
            if let Some(ext_id) = query_uclient_mdm_version(
                client,
                app_id,
                &cc,
                &["enterprisestore", "iphone", "ipad"],
                None,
            )
            .await?
            {
                return Ok(Some(ext_id));
            }
            let catalog_plat = if platform == Platform::IPad {
                "ipad"
            } else {
                "iphone"
            };
            query_catalog_api_version(client, app_id, &cc, catalog_plat, "ios", true).await
        }
        Platform::AppleTV => {
            // `platform=atv9` on uclient-api and `platform=appletv` (`platformAttributes.appletvos`)
            // on the catalog API both return the tvOS slice (never the iOS slice).
            if let Some(ext_id) =
                query_uclient_mdm_version(client, app_id, &cc, &["atv9"], None).await?
            {
                return Ok(Some(ext_id));
            }
            // If delisted (404 / no tvOS offer in public catalog), return Ok(None) so owned
            // delisted tvOS apps can attempt unpinned redownload with post-download Info.plist
            // `AppleTVOS` slice verification.
            query_catalog_api_version(client, app_id, &cc, "appletv", "appletvos", false).await
        }
        Platform::MacOS => {
            // Do NOT accept `iosSoftware` from `uclient-api` for macOS; query the native `mac`
            // catalog (`platformAttributes.osx`) and Mac storefront `purchaseConfiguration` first.
            if let Some(ext_id) =
                query_catalog_api_version(client, app_id, &cc, "mac", "osx", false).await?
            {
                return Ok(Some(ext_id));
            }
            if let Some(ext_id) = query_storefront_page_version(client, app_id, &cc, "mac").await? {
                return Ok(Some(ext_id));
            }
            if let Some(ext_id) = query_uclient_mdm_version(
                client,
                app_id,
                &cc,
                &["enterprisestore"],
                Some("desktopApp"),
            )
            .await?
            {
                return Ok(Some(ext_id));
            }
            // If delisted (404 / no macOS offer in public catalog), return Ok(None) so owned
            // delisted standalone Mac `.pkg` apps can proceed unpinned while
            // `DownloadItem::resolved_package_format(Platform::MacOS)` rejects any iOS slice.
            Ok(None)
        }
        Platform::VisionOS => {
            // Prefer the native `platform=vision` storefront `purchaseConfiguration` so universal
            // iOS + visionOS apps (e.g. TestFlight) select the `visionOS` build rather than iOS.
            if let Some(ext_id) =
                query_storefront_page_version(client, app_id, &cc, "vision").await?
            {
                return Ok(Some(ext_id));
            }
            if let Some(ext_id) =
                query_uclient_mdm_version(client, app_id, &cc, &["realityDevice"], None).await?
            {
                return Ok(Some(ext_id));
            }
            Err(unresolved_platform_version_error(
                app_id, &cc, platform, intent,
            ))
        }
    }
}

/// A delisted visionOS app has no public catalog entry to pin its slice from. Downloading it
/// unpinned would silently fetch the iOS slice of a universal app (which `VisionOS` slice checks
/// accept as compatible), so require `--version-id` for downloads and report an accurate catalog
/// message for `version list`.
fn unresolved_platform_version_error(
    app_id: i64,
    cc: &str,
    platform: Platform,
    intent: VersionLookupIntent,
) -> ClientError {
    match intent {
        VersionLookupIntent::Download => ClientError::UnexpectedResponse(format!(
            "could not resolve the latest {} version of app {app_id} in storefront {cc}; \
             if the app is no longer listed publicly, pass its version id explicitly with --version-id",
            platform.display_name()
        )),
        VersionLookupIntent::ListVersions => ClientError::UnexpectedResponse(format!(
            "could not resolve the {} version catalog of app {app_id} in storefront {cc}; \
             the app has no public {} storefront listing to select its platform slice",
            platform.display_name(),
            platform.display_name()
        )),
    }
}

async fn query_uclient_mdm_version(
    client: &AppleClient,
    app_id: i64,
    cc: &str,
    catalogs: &[&str],
    required_kind: Option<&str>,
) -> Result<Option<String>, ClientError> {
    let app_id_str = app_id.to_string();

    for catalog in catalogs {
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
            .append_pair("cc", cc)
            .append_pair("l", "en");

        let resp = client
            .http()
            .get(lookup_url)
            .timeout(COMMERCE_REQUEST_TIMEOUT)
            .send()
            .await?;
        if !resp.status().is_success() {
            continue;
        }
        let raw = resp.bytes().await?;
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&raw) else {
            continue;
        };
        let Some(item) = json.get("results").and_then(|r| r.get(&app_id_str)) else {
            continue;
        };
        if let Some(expected_kind) = required_kind
            && item.get("kind").and_then(serde_json::Value::as_str) != Some(expected_kind)
        {
            continue;
        }
        let Some(first_offer) = item
            .get("offers")
            .and_then(serde_json::Value::as_array)
            .and_then(|offers| offers.first())
        else {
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

    Ok(None)
}

async fn query_catalog_api_version(
    client: &AppleClient,
    app_id: i64,
    cc: &str,
    query_platform: &str,
    attr_key: &str,
    require_when_200: bool,
) -> Result<Option<String>, ClientError> {
    let catalog_url = format!(
        "https://apps.apple.com/api/apps/v1/catalog/{cc}/apps/{app_id}?platform={query_platform}"
    );
    let resp = client
        .http()
        .get(&catalog_url)
        .timeout(COMMERCE_REQUEST_TIMEOUT)
        .send()
        .await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        if !require_when_200 {
            return Ok(None);
        }
        return Err(ClientError::UnexpectedResponse(format!(
            "catalog version lookup returned HTTP {}",
            resp.status()
        )));
    }
    let raw = resp.bytes().await?;
    let json: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|e| ClientError::UnexpectedResponse(format!("catalog JSON: {e}")))?;

    if let Some(ext_id) = extract_catalog_platform_external_version_id(&json, attr_key) {
        return Ok(Some(ext_id));
    }

    if require_when_200 {
        Err(ClientError::UnexpectedResponse(format!(
            "could not resolve latest externalVersionId ({attr_key}) for app {app_id} in storefront {cc}"
        )))
    } else {
        Ok(None)
    }
}

pub(crate) fn extract_catalog_platform_external_version_id(
    json: &serde_json::Value,
    attr_key: &str,
) -> Option<String> {
    json.get("data")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("attributes"))
        .and_then(|attr| attr.get("platformAttributes"))
        .and_then(|pa| pa.get(attr_key))
        .and_then(|entry| entry.get("externalVersionId"))
        .and_then(json_scalar_to_string)
        .filter(|s| !s.is_empty())
}

async fn query_storefront_page_version(
    client: &AppleClient,
    app_id: i64,
    cc: &str,
    storefront_platform: &str,
) -> Result<Option<String>, ClientError> {
    let url = format!("https://apps.apple.com/{cc}/app/id{app_id}?platform={storefront_platform}");
    let Ok(resp) = client
        .http()
        .get(&url)
        .header("User-Agent", SAFARI_STOREFRONT_UA)
        .timeout(COMMERCE_REQUEST_TIMEOUT)
        .send()
        .await
    else {
        return Ok(None);
    };
    if !resp.status().is_success() {
        return Ok(None);
    }
    let Ok(raw) = resp.bytes().await else {
        return Ok(None);
    };
    let Some(json_slice) = crate::api::search::extract_serialized_server_data(&raw) else {
        return Ok(None);
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(json_slice) else {
        return Ok(None);
    };
    Ok(crate::api::search::find_storefront_external_version_id(
        &json,
        app_id,
        storefront_platform,
        None,
    ))
}

fn json_scalar_to_string(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub(crate) fn download_item_from_response_dict(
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

// ============================================================================
// Resumable Streaming Download & Automatic Exponential-Backoff Retry Engine
// ============================================================================

/// Configuration for automatic HTTP `Range` resumption on transient network drops,
/// Wi-Fi ↔ Cellular/proxy handoffs, premature EOFs, or expired signed CDN URLs.
#[derive(Debug, Clone)]
pub struct DownloadRetryPolicy {
    /// Maximum automatic retry attempts after the initial connection (default: `4`).
    pub max_retries: u32,
    /// Base delay for exponential backoff (`1s, 2s, 4s, 8s` when `base_backoff = 1s`).
    pub base_backoff: Duration,
    /// Maximum idle time awaiting the next response header or body chunk before treating
    /// the socket as stalled (handles blackholed NAT connections after Wi-Fi/Cellular switch).
    pub chunk_timeout: Duration,
    /// Minimum interval between emitted byte-level progress events.
    pub progress_interval: Duration,
}

impl Default for DownloadRetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 4,
            base_backoff: Duration::from_secs(1),
            chunk_timeout: Duration::from_secs(30),
            progress_interval: Duration::from_millis(80),
        }
    }
}

impl DownloadRetryPolicy {
    pub fn backoff_for_attempt(&self, attempt: u32) -> Duration {
        let shift = attempt.saturating_sub(1).min(6);
        self.base_backoff.saturating_mul(1u32 << shift)
    }
}

/// Telemetry & lifecycle notifications emitted by [`download_file_resumable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadStreamEvent {
    Progress {
        received_bytes: u64,
        total_bytes: Option<u64>,
        bytes_per_sec: u64,
        resumed_from_bytes: u64,
    },
    Retrying {
        attempt: u32,
        max_retries: u32,
        received_bytes: u64,
        total_bytes: Option<u64>,
        reason: String,
    },
}

/// Structured outcome of a failed or aborted resumable download.
///
/// Crucially, [`DownloadTransferError::Exhausted`] and [`DownloadTransferError::Fatal`]
/// **never delete** the partially downloaded `.partial` file on disk so subsequent
/// `Resume` attempts continue seamlessly from `persisted_bytes`.
#[derive(Debug, thiserror::Error)]
pub enum DownloadTransferError {
    #[error("download cancelled")]
    Cancelled,
    #[error(
        "download interrupted after {attempts} attempts ({persisted_bytes} bytes saved locally for resume): {last_error}"
    )]
    Exhausted {
        attempts: u32,
        persisted_bytes: u64,
        last_error: String,
    },
    #[error(transparent)]
    Fatal(#[from] ClientError),
}

impl From<DownloadTransferError> for ClientError {
    fn from(err: DownloadTransferError) -> Self {
        match err {
            DownloadTransferError::Fatal(e) => e,
            other => ClientError::UnexpectedResponse(other.to_string()),
        }
    }
}

/// Streams `initial_url` into `partial_path` in O(1) memory with automatic HTTP `Range`
/// resumption, exponential backoff retries, and signed CDN URL refresh on `401`/`403`/`410`.
///
/// Never deletes `partial_path` on network interruption, retry exhaustion, or cancellation.
pub async fn download_file_resumable<R, RFut, P>(
    http: &reqwest::Client,
    initial_url: &str,
    partial_path: &Path,
    policy: &DownloadRetryPolicy,
    cancel: &CancellationToken,
    mut refresh_url: R,
    mut on_event: P,
) -> Result<u64, DownloadTransferError>
where
    R: FnMut() -> RFut,
    RFut: Future<Output = Result<Option<String>, ClientError>>,
    P: FnMut(DownloadStreamEvent),
{
    if let Some(parent) = partial_path.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent).await.map_err(|e| {
            DownloadTransferError::Fatal(ClientError::UnexpectedResponse(format!(
                "create download directory: {e}"
            )))
        })?;
    }

    let mut current_url = initial_url.to_string();
    let mut known_total: Option<u64> = None;
    let mut attempt = 0u32;
    let mut range_416_reset_done = false;
    // Largest `.partial` size reached so far. An interruption that grew the file past it earns
    // a fresh retry budget, so steady progress over a flaky network is never cut short, while a
    // server that keeps rewriting the same bytes still runs out of retries.
    let mut high_water_mark = file_len_or_zero(partial_path).await;
    // Offset of the last signed-URL refresh: the first refresh at an offset is free.
    let mut url_refreshed_at: Option<u64> = None;
    let mut last_refresh_err: Option<String> = None;

    loop {
        if cancel.is_cancelled() {
            return Err(DownloadTransferError::Cancelled);
        }

        let mut existing_size = file_len_or_zero(partial_path).await;
        if let Some(total) = known_total
            && total > 0
        {
            if existing_size == total {
                on_event(DownloadStreamEvent::Progress {
                    received_bytes: existing_size,
                    total_bytes: Some(total),
                    bytes_per_sec: 0,
                    resumed_from_bytes: existing_size,
                });
                return Ok(existing_size);
            }
            if existing_size > total {
                existing_size = 0;
            }
        }

        let mut req = http.get(&current_url);
        if existing_size > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={existing_size}-"));
            tracing::info!(existing_size, attempt, "resuming download via HTTP Range");
        }

        let send_outcome = tokio::select! {
            _ = cancel.cancelled() => return Err(DownloadTransferError::Cancelled),
            res = tokio::time::timeout(policy.chunk_timeout, req.send()) => res,
        };

        let resp = match send_outcome {
            Ok(Ok(resp)) => resp,
            Ok(Err(err)) => {
                wait_or_fail_retry(
                    &mut attempt,
                    policy,
                    partial_path,
                    known_total,
                    format!("connection error: {err}"),
                    cancel,
                    &mut on_event,
                )
                .await?;
                continue;
            }
            Err(_) => {
                wait_or_fail_retry(
                    &mut attempt,
                    policy,
                    partial_path,
                    known_total,
                    "connection timed out waiting for CDN response headers".to_string(),
                    cancel,
                    &mut on_event,
                )
                .await?;
                continue;
            }
        };

        let status = resp.status();

        // 1. Handle HTTP 416 Range Not Satisfiable. Only a `Content-Range: bytes */<total>` equal
        //    to the local size proves the `.partial` is complete; anything else must not be
        //    finalized as a (possibly truncated) package.
        if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && existing_size > 0 {
            match parse_content_range_unsatisfied_total(resp.headers()) {
                Some(remote_total) if remote_total > 0 && existing_size == remote_total => {
                    on_event(DownloadStreamEvent::Progress {
                        received_bytes: existing_size,
                        total_bytes: Some(remote_total),
                        bytes_per_sec: 0,
                        resumed_from_bytes: existing_size,
                    });
                    return Ok(existing_size);
                }
                Some(remote_total) if remote_total > 0 && existing_size < remote_total => {
                    // Broken server rejected a valid range; retry.
                    wait_or_fail_retry(
                        &mut attempt,
                        policy,
                        partial_path,
                        Some(remote_total),
                        format!("CDN rejected Range at {existing_size}/{remote_total} (HTTP 416)"),
                        cancel,
                        &mut on_event,
                    )
                    .await?;
                    continue;
                }
                // Oversized `.partial`, or no usable total: restart from byte 0 once.
                remote_total if !range_416_reset_done => {
                    range_416_reset_done = true;
                    tracing::warn!(
                        existing_size,
                        ?remote_total,
                        "CDN rejected Range without confirming completion; resetting from byte 0"
                    );
                    truncate_file_to_zero(partial_path).await?;
                    known_total = remote_total.filter(|&total| total > 0);
                    continue;
                }
                _ => {
                    wait_or_fail_retry(
                        &mut attempt,
                        policy,
                        partial_path,
                        known_total,
                        format!("CDN rejected Range at {existing_size} (HTTP 416)"),
                        cancel,
                        &mut on_event,
                    )
                    .await?;
                    continue;
                }
            }
        }

        // 2. Handle expired or IP-bound signed CDN URLs (`401`, `403`, `410`) by refreshing the
        //    URL. The first refresh at an offset is free, so a single network handoff does not
        //    burn a retry; a refreshed URL rejected again at the same offset spends the budget.
        if matches!(
            status,
            reqwest::StatusCode::UNAUTHORIZED
                | reqwest::StatusCode::FORBIDDEN
                | reqwest::StatusCode::GONE
        ) {
            if url_refreshed_at == Some(existing_size) {
                let reason = match last_refresh_err.as_deref() {
                    Some(err) => {
                        format!("signed CDN URL expired or rejected (HTTP {status}; {err})")
                    }
                    None => format!("signed CDN URL expired or rejected (HTTP {status})"),
                };
                wait_or_fail_retry(
                    &mut attempt,
                    policy,
                    partial_path,
                    known_total,
                    reason,
                    cancel,
                    &mut on_event,
                )
                .await?;
            }
            url_refreshed_at = Some(existing_size);

            let refreshed = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(DownloadTransferError::Cancelled),
                res = refresh_url() => res,
            };
            match refreshed {
                Ok(Some(fresh_url)) if !fresh_url.is_empty() => {
                    tracing::info!("refreshed expired CDN download URL");
                    current_url = fresh_url;
                    last_refresh_err = None;
                }
                Ok(_) => {
                    last_refresh_err = None;
                }
                // The session, credentials, or license cannot recover automatically: stop retrying.
                Err(err)
                    if err.is_token_expired()
                        || err.is_license_not_found()
                        || err.is_unrecoverable_auth() =>
                {
                    return Err(DownloadTransferError::Fatal(err));
                }
                Err(refresh_err) => {
                    tracing::warn!("failed to refresh CDN URL during retry: {refresh_err}");
                    last_refresh_err = Some(refresh_err.to_string());
                }
            }
            continue;
        }

        // 3. Handle transient gateway / rate-limit errors (`408`, `429`, `5xx`).
        if status == reqwest::StatusCode::REQUEST_TIMEOUT
            || status == reqwest::StatusCode::TOO_MANY_REQUESTS
            || status.is_server_error()
        {
            wait_or_fail_retry(
                &mut attempt,
                policy,
                partial_path,
                known_total,
                format!("CDN returned transient HTTP {status}"),
                cancel,
                &mut on_event,
            )
            .await?;
            continue;
        }

        // 4. Other non-2xx responses (e.g. 404 Not Found) are non-recoverable.
        if !status.is_success() {
            return Err(DownloadTransferError::Fatal(
                ClientError::UnexpectedResponse(format!("CDN returned HTTP {status}")),
            ));
        }
        last_refresh_err = None;

        // 5. Determine write mode: append on `206 Partial Content` (with matching start offset),
        //    or safely truncate & rewrite from byte 0 if server ignored `Range` and returned `200 OK`.
        let content_range = parse_content_range_satisfied(resp.headers());
        let resumed_offset = if existing_size > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT
        {
            match content_range {
                Some((start, _end, _tot)) if start != existing_size => {
                    tracing::warn!(
                        expected_start = existing_size,
                        actual_start = start,
                        "CDN 206 Content-Range start mismatch; resetting from byte 0"
                    );
                    if start == 0 {
                        0
                    } else {
                        wait_or_fail_retry(
                            &mut attempt,
                            policy,
                            partial_path,
                            known_total,
                            format!(
                                "unexpected Content-Range start {start} (expected {existing_size})"
                            ),
                            cancel,
                            &mut on_event,
                        )
                        .await?;
                        continue;
                    }
                }
                _ => existing_size,
            }
        } else {
            if existing_size > 0 {
                tracing::info!(
                    existing_size,
                    %status,
                    "CDN ignored Range and returned full payload; rewriting from byte 0"
                );
            }
            0
        };

        let expected_body_len = resp.content_length();
        let total_bytes = content_range
            .and_then(|(_, _, tot)| tot)
            .or_else(|| expected_body_len.map(|cl| cl + resumed_offset))
            .or(known_total);
        if total_bytes.is_some() {
            known_total = total_bytes;
        }

        let mut open_opts = tokio::fs::OpenOptions::new();
        open_opts.create(true).write(true);
        if resumed_offset > 0 {
            open_opts.append(true);
        } else {
            open_opts.truncate(true);
        }
        let raw_file = open_opts.open(partial_path).await.map_err(|e| {
            DownloadTransferError::Fatal(ClientError::UnexpectedResponse(format!(
                "open partial file {}: {e}",
                partial_path.display()
            )))
        })?;
        let mut file = BufWriter::with_capacity(STREAM_WRITE_BUFFER_BYTES, raw_file);

        let mut received_bytes = resumed_offset;
        let mut body_received = 0u64;
        let started_at = Instant::now();
        let mut last_emit: Option<Instant> = None;

        on_event(DownloadStreamEvent::Progress {
            received_bytes,
            total_bytes,
            bytes_per_sec: 0,
            resumed_from_bytes: resumed_offset,
        });

        let mut stream = resp.bytes_stream();
        let mut stream_interruption: Option<String> = None;

        loop {
            let next_item = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = file.flush().await;
                    return Err(DownloadTransferError::Cancelled);
                }
                timed = tokio::time::timeout(policy.chunk_timeout, stream.next()) => timed,
            };

            match next_item {
                Ok(Some(Ok(chunk))) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    file.write_all(&chunk).await.map_err(|e| {
                        DownloadTransferError::Fatal(ClientError::UnexpectedResponse(format!(
                            "write partial file: {e}"
                        )))
                    })?;

                    let n = chunk.len() as u64;
                    body_received = body_received.saturating_add(n);
                    received_bytes = received_bytes.saturating_add(n);

                    let now = Instant::now();
                    let should_emit = last_emit
                        .is_none_or(|prev| now.duration_since(prev) >= policy.progress_interval)
                        || total_bytes.is_some_and(|tot| received_bytes >= tot);
                    if should_emit {
                        last_emit = Some(now);
                        let elapsed = now.duration_since(started_at).as_secs_f64();
                        let bytes_per_sec = if elapsed >= 0.05 {
                            (body_received as f64 / elapsed) as u64
                        } else {
                            0
                        };
                        on_event(DownloadStreamEvent::Progress {
                            received_bytes,
                            total_bytes,
                            bytes_per_sec,
                            resumed_from_bytes: resumed_offset,
                        });
                    }
                }
                Ok(Some(Err(err))) => {
                    stream_interruption = Some(format!("stream read error: {err}"));
                    break;
                }
                Err(_) => {
                    stream_interruption =
                        Some("stream stalled (chunk read timeout during network switch)".into());
                    break;
                }
                Ok(None) => {
                    if let Some(expected) = expected_body_len
                        && body_received < expected
                    {
                        stream_interruption = Some(format!(
                            "unexpected EOF after {body_received}/{expected} bytes"
                        ));
                    } else if let Some(tot) = total_bytes
                        && received_bytes < tot
                    {
                        stream_interruption = Some(format!(
                            "unexpected EOF at {received_bytes}/{tot} total bytes"
                        ));
                    }
                    break;
                }
            }
        }

        file.flush().await.map_err(|e| {
            DownloadTransferError::Fatal(ClientError::UnexpectedResponse(format!(
                "flush partial file: {e}"
            )))
        })?;
        drop(file);

        if let Some(reason) = stream_interruption {
            if received_bytes > high_water_mark {
                high_water_mark = received_bytes;
                attempt = 0;
            }
            wait_or_fail_retry(
                &mut attempt,
                policy,
                partial_path,
                known_total,
                reason,
                cancel,
                &mut on_event,
            )
            .await?;
            continue;
        }

        on_event(DownloadStreamEvent::Progress {
            received_bytes,
            total_bytes: total_bytes.or(Some(received_bytes)),
            bytes_per_sec: 0,
            resumed_from_bytes: resumed_offset,
        });

        return Ok(received_bytes);
    }
}

async fn wait_or_fail_retry<P>(
    attempt: &mut u32,
    policy: &DownloadRetryPolicy,
    partial_path: &Path,
    known_total: Option<u64>,
    reason: String,
    cancel: &CancellationToken,
    on_event: &mut P,
) -> Result<(), DownloadTransferError>
where
    P: FnMut(DownloadStreamEvent),
{
    let persisted_bytes = file_len_or_zero(partial_path).await;
    if *attempt >= policy.max_retries {
        return Err(DownloadTransferError::Exhausted {
            attempts: *attempt + 1,
            persisted_bytes,
            last_error: reason,
        });
    }

    *attempt += 1;
    let delay = policy.backoff_for_attempt(*attempt);
    tracing::warn!(
        attempt = *attempt,
        max_retries = policy.max_retries,
        persisted_bytes,
        delay_ms = delay.as_millis() as u64,
        %reason,
        "transient download failure; scheduling automatic Range resume"
    );

    on_event(DownloadStreamEvent::Retrying {
        attempt: *attempt,
        max_retries: policy.max_retries,
        received_bytes: persisted_bytes,
        total_bytes: known_total,
        reason,
    });

    tokio::select! {
        _ = cancel.cancelled() => Err(DownloadTransferError::Cancelled),
        _ = tokio::time::sleep(delay) => Ok(()),
    }
}

async fn file_len_or_zero(path: &Path) -> u64 {
    tokio::fs::metadata(path)
        .await
        .map(|m| m.len())
        .unwrap_or(0)
}

async fn truncate_file_to_zero(path: &Path) -> Result<(), DownloadTransferError> {
    tokio::fs::File::create(path).await.map_err(|e| {
        DownloadTransferError::Fatal(ClientError::UnexpectedResponse(format!(
            "truncate partial file: {e}"
        )))
    })?;
    Ok(())
}

/// Parses `Content-Range: bytes <start>-<end>/<total|*>`.
fn parse_content_range_satisfied(
    headers: &reqwest::header::HeaderMap,
) -> Option<(u64, u64, Option<u64>)> {
    let raw = headers
        .get(reqwest::header::CONTENT_RANGE)?
        .to_str()
        .ok()?
        .trim();
    let rest = raw
        .strip_prefix("bytes ")
        .or_else(|| raw.strip_prefix("bytes="))?;
    let (span, total_part) = rest.split_once('/')?;
    let (start_s, end_s) = span.trim().split_once('-')?;
    let start = start_s.trim().parse::<u64>().ok()?;
    let end = end_s.trim().parse::<u64>().ok()?;
    let total = if total_part.trim() == "*" {
        None
    } else {
        Some(total_part.trim().parse::<u64>().ok()?)
    };
    Some((start, end, total))
}

/// Parses `Content-Range: bytes */<total>` on HTTP 416 responses.
fn parse_content_range_unsatisfied_total(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let raw = headers
        .get(reqwest::header::CONTENT_RANGE)?
        .to_str()
        .ok()?
        .trim();
    let rest = raw
        .strip_prefix("bytes ")
        .or_else(|| raw.strip_prefix("bytes="))?;
    let (span, total_part) = rest.split_once('/')?;
    if span.trim() != "*" {
        return None;
    }
    total_part.trim().parse::<u64>().ok()
}

pub async fn download_file(
    client: &AppleClient,
    url: &str,
    dest: &Path,
    show_progress: bool,
) -> Result<(), ClientError> {
    download_file_with_refresh(client, url, dest, show_progress, || async { Ok(None) }).await
}

pub async fn download_file_with_refresh<R, RFut>(
    client: &AppleClient,
    url: &str,
    dest: &Path,
    show_progress: bool,
    refresh_url: R,
) -> Result<(), ClientError>
where
    R: FnMut() -> RFut,
    RFut: Future<Output = Result<Option<String>, ClientError>>,
{
    let pb: Option<ProgressBar> = if show_progress {
        let pb = ProgressBar::new_spinner();
        pb.set_style(
            ProgressStyle::default_spinner()
                .template("{msg} {bytes} {elapsed}")
                .unwrap(),
        );
        pb.set_message("Downloading");
        Some(pb)
    } else {
        None
    };

    let mut bar_configured_total: Option<u64> = None;
    let cancel = CancellationToken::new();
    let policy = DownloadRetryPolicy::default();

    let result = download_file_resumable(
        client.http(),
        url,
        dest,
        &policy,
        &cancel,
        refresh_url,
        |event| {
            let Some(ref pb) = pb else {
                return;
            };
            match event {
                DownloadStreamEvent::Progress {
                    received_bytes,
                    total_bytes,
                    resumed_from_bytes,
                    ..
                } => {
                    if let Some(total) = total_bytes
                        && total > 0
                        && bar_configured_total != Some(total)
                    {
                        bar_configured_total = Some(total);
                        pb.set_length(total);
                        pb.set_style(
                            ProgressStyle::default_bar()
                                .template("{msg} [{bar:40}] {bytes}/{total_bytes} ({eta})")
                                .unwrap()
                                .progress_chars("=> "),
                        );
                    }
                    pb.set_message(if resumed_from_bytes > 0 {
                        "Resuming"
                    } else {
                        "Downloading"
                    });
                    pb.set_position(received_bytes);
                }
                DownloadStreamEvent::Retrying {
                    attempt,
                    max_retries,
                    received_bytes,
                    ..
                } => {
                    pb.set_position(received_bytes);
                    pb.set_message(format!("Retrying ({attempt}/{max_retries})"));
                }
            }
        },
    )
    .await;

    match result {
        Ok(_) => {
            if let Some(pb) = pb {
                pb.finish_with_message("Download complete");
            }
            Ok(())
        }
        Err(err) => {
            if let Some(pb) = pb {
                pb.abandon_with_message("Download interrupted (partial file saved for resume)");
            }
            Err(err.into())
        }
    }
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
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn temp_download_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "ipatool-dl-test-{tag}-{}-{nanos}.ipa.partial",
            std::process::id()
        ))
    }

    fn fast_test_policy(max_retries: u32) -> DownloadRetryPolicy {
        DownloadRetryPolicy {
            max_retries,
            base_backoff: Duration::from_millis(5),
            chunk_timeout: Duration::from_secs(3),
            progress_interval: Duration::from_millis(1),
        }
    }

    fn parse_request_head(raw: &str) -> (String, Option<u64>) {
        let mut lines = raw.lines();
        let first = lines.next().unwrap_or("");
        let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
        let mut range_start = None;
        for line in lines {
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("range")
                && let Some(rest) = v.trim().strip_prefix("bytes=")
                && let Some((start_s, _)) = rest.split_once('-')
            {
                range_start = start_s.parse::<u64>().ok();
            }
        }
        (path, range_start)
    }

    async fn read_http_head(stream: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::with_capacity(1024);
        let mut byte = [0u8; 1];
        while buf.len() < 16 * 1024 {
            let n = stream.read(&mut byte).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.push(byte[0]);
            if buf.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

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
    fn macos_pkg_download_item_deserializes_dpinfo_without_mobile_sinf() {
        let mut sinf_entry = plist::Dictionary::new();
        sinf_entry.insert("id".into(), plist::Value::Integer(0.into()));
        sinf_entry.insert(
            "dpInfo".into(),
            plist::Value::Data(vec![0xDE, 0xAD, 0xBE, 0xEF]),
        );

        let mut metadata = plist::Dictionary::new();
        metadata.insert(
            "software-platform".into(),
            plist::Value::String("macos".into()),
        );

        let mut item = plist::Dictionary::new();
        item.insert(
            "URL".into(),
            plist::Value::String("https://osxapps.itunes.apple.com/apple-assets/Xcode.pkg".into()),
        );
        item.insert(
            "sinfs".into(),
            plist::Value::Array(vec![plist::Value::Dictionary(sinf_entry)]),
        );
        item.insert("metadata".into(), plist::Value::Dictionary(metadata));

        let parsed: DownloadItem = plist::from_value(&plist::Value::Dictionary(item)).unwrap();
        assert_eq!(
            parsed.resolved_package_format(Platform::MacOS).unwrap(),
            PackageFormat::Pkg
        );
        assert!(parsed.resolved_package_format(Platform::IPhone).is_err());
    }

    #[test]
    fn macos_rejects_ios_on_mac_package_before_download() {
        let mut metadata = plist::Dictionary::new();
        metadata.insert(
            "software-platform".into(),
            plist::Value::String("ios".into()),
        );
        let mut item = sample_download_item();
        if let plist::Value::Dictionary(dict) = &mut item {
            dict.insert("metadata".into(), plist::Value::Dictionary(metadata));
        }
        let with_meta: DownloadItem = plist::from_value(&item).unwrap();
        let err = with_meta
            .resolved_package_format(Platform::MacOS)
            .unwrap_err();
        assert!(err.to_string().contains("--platform iphone"), "{err}");
        assert!(err.to_string().contains("--version-id"), "{err}");

        // Mobile `sinf` blobs on a non-`.pkg` URL give it away even without metadata.
        let bare: DownloadItem = plist::from_value(&sample_download_item()).unwrap();
        assert!(bare.resolved_package_format(Platform::MacOS).is_err());
        assert_eq!(
            bare.resolved_package_format(Platform::IPad).unwrap(),
            PackageFormat::Ipa
        );
    }

    #[test]
    fn universal_app_mobile_ipa_with_macos_listing_metadata_is_accepted_on_tvos() {
        // Real-world case (e.g., Universal Purchase Mac+iOS+tvOS apps): Apple stamps
        // `software-platform: macos` / `product-type: mac-os-app` in commerce metadata while
        // serving an `.ipa` URL with mobile `sinf` blobs for the tvOS externalVersionId.
        let mut metadata = plist::Dictionary::new();
        metadata.insert(
            "software-platform".into(),
            plist::Value::String("macos".into()),
        );
        metadata.insert(
            "product-type".into(),
            plist::Value::String("mac-os-app".into()),
        );
        let mut item = sample_download_item();
        if let plist::Value::Dictionary(dict) = &mut item {
            dict.insert("metadata".into(), plist::Value::Dictionary(metadata));
        }
        let parsed: DownloadItem = plist::from_value(&item).unwrap();

        assert_eq!(
            parsed.resolved_package_format(Platform::AppleTV).unwrap(),
            PackageFormat::Ipa
        );
        assert_eq!(
            parsed.resolved_package_format(Platform::IPhone).unwrap(),
            PackageFormat::Ipa
        );
        assert!(parsed.resolved_package_format(Platform::MacOS).is_err());

        // An actual `.pkg` URL or `dpInfo` entry must still be rejected for tvOS.
        let mut pkg_item = sample_download_item();
        if let plist::Value::Dictionary(dict) = &mut pkg_item {
            dict.insert(
                "URL".into(),
                plist::Value::String("https://osxapps.itunes.apple.com/App.pkg?sig=1".into()),
            );
        }
        let pkg_parsed: DownloadItem = plist::from_value(&pkg_item).unwrap();
        assert!(
            pkg_parsed
                .resolved_package_format(Platform::AppleTV)
                .is_err()
        );
    }

    #[test]
    fn extracts_catalog_external_version_ids_for_ios_tvos_and_macos() {
        let tv_json = serde_json::json!({
            "data": [{
                "attributes": {
                    "platformAttributes": {
                        "appletvos": { "externalVersionId": 882130306 }
                    }
                }
            }]
        });
        assert_eq!(
            extract_catalog_platform_external_version_id(&tv_json, "appletvos").as_deref(),
            Some("882130306")
        );

        let mac_json = serde_json::json!({
            "data": [{
                "attributes": {
                    "platformAttributes": {
                        "osx": { "externalVersionId": "893468794" }
                    }
                }
            }]
        });
        assert_eq!(
            extract_catalog_platform_external_version_id(&mac_json, "osx").as_deref(),
            Some("893468794")
        );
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

    #[tokio::test]
    async fn mid_stream_disconnect_automatically_resumes_via_http_range() {
        let payload: Arc<Vec<u8>> = Arc::new((0..65_536u32).map(|i| (i % 251) as u8).collect());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));

        let srv_payload = Arc::clone(&payload);
        let srv_hits = Arc::clone(&hits);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let head = read_http_head(&mut sock).await;
                let (_, range_start) = parse_request_head(&head);
                let call = srv_hits.fetch_add(1, Ordering::SeqCst);

                if call == 0 {
                    // First attempt: advertise full Content-Length, drop socket mid-stream at 20 KB!
                    assert_eq!(range_start, None);
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        srv_payload.len()
                    );
                    sock.write_all(hdr.as_bytes()).await.unwrap();
                    sock.write_all(&srv_payload[..20_000]).await.unwrap();
                    let _ = sock.shutdown().await;
                } else {
                    // Second attempt: verify `Range: bytes=20000-` and serve remaining bytes with 206.
                    let start = range_start.expect("expected Range header on auto-resume") as usize;
                    assert_eq!(start, 20_000);
                    let slice = &srv_payload[start..];
                    let hdr = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                        slice.len(),
                        start,
                        srv_payload.len() - 1,
                        srv_payload.len()
                    );
                    sock.write_all(hdr.as_bytes()).await.unwrap();
                    sock.write_all(slice).await.unwrap();
                    let _ = sock.shutdown().await;
                    break;
                }
            }
        });

        let part_path = temp_download_path("auto-range");
        let http = reqwest::Client::new();
        let cancel = CancellationToken::new();
        let mut retry_events = Vec::new();

        let written = download_file_resumable(
            &http,
            &format!("http://{addr}/app.ipa"),
            &part_path,
            &fast_test_policy(4),
            &cancel,
            || async { Ok(None) },
            |ev| {
                if let DownloadStreamEvent::Retrying {
                    attempt,
                    received_bytes,
                    ..
                } = ev
                {
                    retry_events.push((attempt, received_bytes));
                }
            },
        )
        .await
        .expect("auto-resume download should succeed");

        server.await.unwrap();
        assert_eq!(written, payload.len() as u64);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(retry_events, vec![(1, 20_000)]);
        assert_eq!(tokio::fs::read(&part_path).await.unwrap(), *payload);
        let _ = tokio::fs::remove_file(&part_path).await;
    }

    #[tokio::test]
    async fn exhausted_retries_preserve_partial_file_and_manual_second_call_resumes_to_completion()
    {
        let payload: Arc<Vec<u8>> =
            Arc::new((0..32_768u32).map(|i| ((i * 7) % 253) as u8).collect());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let phase = Arc::new(AtomicUsize::new(0));

        let srv_payload = Arc::clone(&payload);
        let srv_phase = Arc::clone(&phase);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let head = read_http_head(&mut sock).await;
                let (_, range_start) = parse_request_head(&head);
                let current_phase = srv_phase.load(Ordering::SeqCst);

                if current_phase == 0 {
                    // Phase 0: write 12 KB on initial request, then fail all retries with 503.
                    if range_start.is_none() {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            srv_payload.len()
                        );
                        sock.write_all(hdr.as_bytes()).await.unwrap();
                        sock.write_all(&srv_payload[..12_288]).await.unwrap();
                    } else {
                        assert_eq!(range_start, Some(12_288));
                        sock.write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await
                        .unwrap();
                    }
                    let _ = sock.shutdown().await;
                } else {
                    // Phase 1 (user tapped Resume): must send `Range: bytes=12288-`!
                    let start = range_start.expect("manual resume must send Range") as usize;
                    assert_eq!(start, 12_288);
                    let slice = &srv_payload[start..];
                    let hdr = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                        slice.len(),
                        start,
                        srv_payload.len() - 1,
                        srv_payload.len()
                    );
                    sock.write_all(hdr.as_bytes()).await.unwrap();
                    sock.write_all(slice).await.unwrap();
                    let _ = sock.shutdown().await;
                    break;
                }
            }
        });

        let part_path = temp_download_path("manual-resume");
        let http = reqwest::Client::new();
        let cancel = CancellationToken::new();

        // Call 1: exhausts max_retries=2 while preserving all 12,288 bytes on disk!
        let err = download_file_resumable(
            &http,
            &format!("http://{addr}/app.ipa"),
            &part_path,
            &fast_test_policy(2),
            &cancel,
            || async { Ok(None) },
            |_| {},
        )
        .await
        .expect_err("phase 0 should exhaust retries");

        match err {
            DownloadTransferError::Exhausted {
                attempts,
                persisted_bytes,
                ..
            } => {
                assert_eq!(attempts, 3);
                assert_eq!(persisted_bytes, 12_288);
            }
            other => panic!("expected Exhausted error, got {other:?}"),
        }
        assert_eq!(
            tokio::fs::metadata(&part_path).await.unwrap().len(),
            12_288,
            ".partial file must be preserved on disk after retry exhaustion"
        );

        // Call 2 (manual Resume after network recovery): seamlessly resumes from byte 12,288!
        phase.store(1, Ordering::SeqCst);
        let mut saw_resumed_offset = None;
        let final_len = download_file_resumable(
            &http,
            &format!("http://{addr}/app.ipa"),
            &part_path,
            &fast_test_policy(2),
            &cancel,
            || async { Ok(None) },
            |ev| {
                if let DownloadStreamEvent::Progress {
                    resumed_from_bytes, ..
                } = ev
                    && saw_resumed_offset.is_none()
                {
                    saw_resumed_offset = Some(resumed_from_bytes);
                }
            },
        )
        .await
        .expect("manual resume should complete");

        server.await.unwrap();
        assert_eq!(saw_resumed_offset, Some(12_288));
        assert_eq!(final_len, payload.len() as u64);
        assert_eq!(tokio::fs::read(&part_path).await.unwrap(), *payload);
        let _ = tokio::fs::remove_file(&part_path).await;
    }

    #[tokio::test]
    async fn cdn_returning_200_instead_of_206_safely_rewrites_from_zero_without_corruption() {
        let payload: Arc<Vec<u8>> =
            Arc::new((0..16_384u32).map(|i| ((i * 13) % 251) as u8).collect());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv_payload = Arc::clone(&payload);
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let head = read_http_head(&mut sock).await;
            let (_, range_start) = parse_request_head(&head);
            assert_eq!(range_start, Some(5_000));

            // Ignore `Range` and respond `200 OK` with full payload from byte 0.
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                srv_payload.len()
            );
            sock.write_all(hdr.as_bytes()).await.unwrap();
            sock.write_all(&srv_payload).await.unwrap();
            let _ = sock.shutdown().await;
        });

        let part_path = temp_download_path("fallback-200");
        // Seed 5,000 stale/partial bytes on disk beforehand.
        tokio::fs::write(&part_path, vec![0xFFu8; 5_000])
            .await
            .unwrap();

        let http = reqwest::Client::new();
        let cancel = CancellationToken::new();
        let written = download_file_resumable(
            &http,
            &format!("http://{addr}/app.ipa"),
            &part_path,
            &fast_test_policy(2),
            &cancel,
            || async { Ok(None) },
            |_| {},
        )
        .await
        .expect("200 fallback should succeed");

        server.await.unwrap();
        assert_eq!(written, payload.len() as u64);
        assert_eq!(tokio::fs::read(&part_path).await.unwrap(), *payload);
        let _ = tokio::fs::remove_file(&part_path).await;
    }

    #[tokio::test]
    async fn expired_signed_cdn_url_403_refreshes_url_and_resumes_from_offset() {
        let payload: Arc<Vec<u8>> =
            Arc::new((0..24_576u32).map(|i| ((i * 3) % 249) as u8).collect());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv_payload = Arc::clone(&payload);
        let server = tokio::spawn(async move {
            // Request 1 (`/v1.ipa`): drops after 8,192 bytes.
            {
                let (mut sock, _) = listener.accept().await.unwrap();
                let head = read_http_head(&mut sock).await;
                let (path, range) = parse_request_head(&head);
                assert_eq!(path, "/v1.ipa");
                assert_eq!(range, None);
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    srv_payload.len()
                );
                sock.write_all(hdr.as_bytes()).await.unwrap();
                sock.write_all(&srv_payload[..8_192]).await.unwrap();
                let _ = sock.shutdown().await;
            }
            // Request 2 (`/v1.ipa` with Range): returns 403 Forbidden (signed URL expired).
            {
                let (mut sock, _) = listener.accept().await.unwrap();
                let head = read_http_head(&mut sock).await;
                let (path, range) = parse_request_head(&head);
                assert_eq!(path, "/v1.ipa");
                assert_eq!(range, Some(8_192));
                sock.write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
                let _ = sock.shutdown().await;
            }
            // Request 3 (`/v2-fresh.ipa` with Range: bytes=8192-): completes!
            {
                let (mut sock, _) = listener.accept().await.unwrap();
                let head = read_http_head(&mut sock).await;
                let (path, range) = parse_request_head(&head);
                assert_eq!(path, "/v2-fresh.ipa");
                assert_eq!(range, Some(8_192));
                let slice = &srv_payload[8_192..];
                let hdr = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes 8192-{}/{}\r\nConnection: close\r\n\r\n",
                    slice.len(),
                    srv_payload.len() - 1,
                    srv_payload.len()
                );
                sock.write_all(hdr.as_bytes()).await.unwrap();
                sock.write_all(slice).await.unwrap();
                let _ = sock.shutdown().await;
            }
        });

        let part_path = temp_download_path("refresh-403");
        let http = reqwest::Client::new();
        let cancel = CancellationToken::new();
        let refreshed_url = format!("http://{addr}/v2-fresh.ipa");

        let written = download_file_resumable(
            &http,
            &format!("http://{addr}/v1.ipa"),
            &part_path,
            &fast_test_policy(4),
            &cancel,
            || {
                let fresh = refreshed_url.clone();
                async move { Ok(Some(fresh)) }
            },
            |_| {},
        )
        .await
        .expect("403 URL refresh + Range resume should succeed");

        server.await.unwrap();
        assert_eq!(written, payload.len() as u64);
        assert_eq!(tokio::fs::read(&part_path).await.unwrap(), *payload);
        let _ = tokio::fs::remove_file(&part_path).await;
    }

    /// Answers each connection with `respond(call_index, path, range_start)`, the raw bytes
    /// written before the socket is closed. Returns the address and a request counter.
    async fn spawn_scripted_server<F>(respond: F) -> (std::net::SocketAddr, Arc<AtomicUsize>)
    where
        F: Fn(usize, &str, Option<u64>) -> Vec<u8> + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let srv_hits = Arc::clone(&hits);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let head = read_http_head(&mut sock).await;
                let (path, range_start) = parse_request_head(&head);
                let call = srv_hits.fetch_add(1, Ordering::SeqCst);
                let _ = sock.write_all(&respond(call, &path, range_start)).await;
                let _ = sock.shutdown().await;
            }
        });
        (addr, hits)
    }

    /// `200 OK` advertising the whole payload, cut off after `body_end` bytes.
    fn full_response(payload: &[u8], body_end: usize) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        )
        .into_bytes();
        out.extend_from_slice(&payload[..body_end]);
        out
    }

    /// `206 Partial Content` advertising `start..`, cut off after `body_end` bytes.
    fn partial_response(payload: &[u8], start: usize, body_end: usize) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{}\r\nConnection: close\r\n\r\n",
            payload.len() - start,
            payload.len() - 1,
            payload.len()
        )
        .into_bytes();
        out.extend_from_slice(&payload[start..body_end]);
        out
    }

    fn status_response(status_line: &str, extra_headers: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status_line}\r\n{extra_headers}Content-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .into_bytes()
    }

    #[tokio::test]
    async fn steady_progress_across_many_drops_resets_the_retry_budget() {
        let payload: Arc<Vec<u8>> = Arc::new((0..32_768u32).map(|i| (i % 241) as u8).collect());
        let srv_payload = Arc::clone(&payload);
        // Every response delivers only 4 KiB of the requested range before dropping.
        let (addr, hits) = spawn_scripted_server(move |_, _, range_start| {
            let start = range_start.unwrap_or(0) as usize;
            let end = (start + 4_096).min(srv_payload.len());
            partial_response(&srv_payload, start, end)
        })
        .await;

        let part_path = temp_download_path("steady-progress");
        let written = download_file_resumable(
            &reqwest::Client::new(),
            &format!("http://{addr}/app.ipa"),
            &part_path,
            &fast_test_policy(1),
            &CancellationToken::new(),
            || async { Ok(None) },
            |_| {},
        )
        .await
        .expect("7 drops with a budget of 1 retry still complete while bytes keep arriving");

        assert_eq!(written, payload.len() as u64);
        assert_eq!(hits.load(Ordering::SeqCst), 8);
        assert_eq!(tokio::fs::read(&part_path).await.unwrap(), *payload);
        let _ = tokio::fs::remove_file(&part_path).await;
    }

    #[tokio::test]
    async fn server_ignoring_range_and_dropping_at_the_same_offset_exhausts_retries() {
        let payload: Arc<Vec<u8>> = Arc::new((0..32_768u32).map(|i| (i % 239) as u8).collect());
        let srv_payload = Arc::clone(&payload);
        // Ignores `Range`: restarts at byte 0 with `200 OK` and drops after 10,000 bytes.
        let (addr, hits) =
            spawn_scripted_server(move |_, _, _| full_response(&srv_payload, 10_000)).await;

        let part_path = temp_download_path("ignore-range-loop");
        let err = download_file_resumable(
            &reqwest::Client::new(),
            &format!("http://{addr}/app.ipa"),
            &part_path,
            &fast_test_policy(2),
            &CancellationToken::new(),
            || async { Ok(None) },
            |_| {},
        )
        .await
        .expect_err("rewriting the same 10,000 bytes is no progress");

        match err {
            DownloadTransferError::Exhausted {
                attempts,
                persisted_bytes,
                ..
            } => {
                assert_eq!(attempts, 3);
                assert_eq!(persisted_bytes, 10_000);
            }
            other => panic!("expected Exhausted, got {other:?}"),
        }
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        let _ = tokio::fs::remove_file(&part_path).await;
    }

    #[tokio::test]
    async fn range_416_completes_only_when_content_range_confirms_the_local_size() {
        let payload: Arc<Vec<u8>> = Arc::new((0..16_384u32).map(|i| (i % 233) as u8).collect());

        // 1. `416` without `Content-Range` must not finalize the 5,000 stale bytes: restart.
        let srv_payload = Arc::clone(&payload);
        let (addr, hits) = spawn_scripted_server(move |_, _, range_start| match range_start {
            Some(_) => status_response("416 Range Not Satisfiable", ""),
            None => full_response(&srv_payload, srv_payload.len()),
        })
        .await;
        let part_path = temp_download_path("416-no-content-range");
        tokio::fs::write(&part_path, vec![0xEE; 5_000])
            .await
            .unwrap();

        let written = download_file_resumable(
            &reqwest::Client::new(),
            &format!("http://{addr}/app.ipa"),
            &part_path,
            &fast_test_policy(2),
            &CancellationToken::new(),
            || async { Ok(None) },
            |_| {},
        )
        .await
        .expect("restart from byte 0 should succeed");
        assert_eq!(written, payload.len() as u64);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(tokio::fs::read(&part_path).await.unwrap(), *payload);

        // 2. `Content-Range: bytes */<local size>` proves the `.partial` is already complete.
        let total = payload.len();
        let (addr, hits) = spawn_scripted_server(move |_, _, _| {
            status_response(
                "416 Range Not Satisfiable",
                &format!("Content-Range: bytes */{total}\r\n"),
            )
        })
        .await;
        let written = download_file_resumable(
            &reqwest::Client::new(),
            &format!("http://{addr}/app.ipa"),
            &part_path,
            &fast_test_policy(2),
            &CancellationToken::new(),
            || async { Ok(None) },
            |_| {},
        )
        .await
        .expect("a confirmed complete partial finishes without a body");
        assert_eq!(written, total as u64);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let _ = tokio::fs::remove_file(&part_path).await;
    }

    #[tokio::test]
    async fn first_url_refresh_at_an_offset_is_free_and_repeated_rejections_stay_bounded() {
        let payload: Arc<Vec<u8>> = Arc::new((0..8_192u32).map(|i| (i % 229) as u8).collect());

        // 1. No retry budget at all: one expired URL still recovers through the free refresh.
        let srv_payload = Arc::clone(&payload);
        let (addr, hits) = spawn_scripted_server(move |_, path, _| {
            if path == "/fresh.ipa" {
                full_response(&srv_payload, srv_payload.len())
            } else {
                status_response("403 Forbidden", "")
            }
        })
        .await;
        let part_path = temp_download_path("free-refresh");
        let fresh_url = format!("http://{addr}/fresh.ipa");
        let written = download_file_resumable(
            &reqwest::Client::new(),
            &format!("http://{addr}/stale.ipa"),
            &part_path,
            &fast_test_policy(0),
            &CancellationToken::new(),
            || {
                let url = fresh_url.clone();
                async move { Ok(Some(url)) }
            },
            |_| {},
        )
        .await
        .expect("the first refresh must not consume the retry budget");
        assert_eq!(written, payload.len() as u64);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        let _ = tokio::fs::remove_file(&part_path).await;

        // 2. Every URL is rejected: refreshes at the same offset spend the budget and stop.
        let (addr, hits) =
            spawn_scripted_server(|_, _, _| status_response("403 Forbidden", "")).await;
        let refreshes = AtomicUsize::new(0);
        let err = download_file_resumable(
            &reqwest::Client::new(),
            &format!("http://{addr}/stale.ipa"),
            &part_path,
            &fast_test_policy(1),
            &CancellationToken::new(),
            || {
                refreshes.fetch_add(1, Ordering::SeqCst);
                let url = format!("http://{addr}/also-rejected.ipa");
                async move { Ok(Some(url)) }
            },
            |_| {},
        )
        .await
        .expect_err("a URL rejected at the same offset must exhaust the budget");
        assert!(matches!(
            err,
            DownloadTransferError::Exhausted { attempts: 2, .. }
        ));
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(refreshes.load(Ordering::SeqCst), 2);
        let _ = tokio::fs::remove_file(&part_path).await;
    }

    #[tokio::test]
    async fn expired_session_during_url_refresh_fails_fast() {
        let (addr, hits) =
            spawn_scripted_server(|_, _, _| status_response("403 Forbidden", "")).await;
        let part_path = temp_download_path("refresh-expired-session");

        let err = download_file_resumable(
            &reqwest::Client::new(),
            &format!("http://{addr}/app.ipa"),
            &part_path,
            &fast_test_policy(4),
            &CancellationToken::new(),
            || async { Err(ClientError::Store(StoreError::PasswordTokenExpired)) },
            |_| {},
        )
        .await
        .expect_err("an expired session cannot refresh the URL");

        assert!(matches!(&err, DownloadTransferError::Fatal(e) if e.is_token_expired()));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let _ = tokio::fs::remove_file(&part_path).await;
    }

    #[tokio::test]
    async fn unrecoverable_auth_errors_during_url_refresh_abort_immediately_without_retry_storm() {
        for fatal_store_err in [
            StoreError::InvalidCredentials,
            StoreError::AuthCodeRequired,
            StoreError::AccountDisabled,
            StoreError::TermsAcceptanceRequired,
        ] {
            let (addr, hits) =
                spawn_scripted_server(|_, _, _| status_response("403 Forbidden", "")).await;
            let part_path = temp_download_path("refresh-fatal-auth");
            let refresh_calls = AtomicUsize::new(0);
            let expected_msg = fatal_store_err.to_string();

            let err = download_file_resumable(
                &reqwest::Client::new(),
                &format!("http://{addr}/app.ipa"),
                &part_path,
                &fast_test_policy(5),
                &CancellationToken::new(),
                || {
                    refresh_calls.fetch_add(1, Ordering::SeqCst);
                    let se = fatal_store_err.clone();
                    async move { Err(ClientError::Store(se)) }
                },
                |_| {},
            )
            .await
            .expect_err("unrecoverable auth error must abort transfer immediately");

            match err {
                DownloadTransferError::Fatal(ce) => {
                    assert!(ce.is_unrecoverable_auth());
                    assert_eq!(ce.to_string(), expected_msg);
                }
                other => panic!("expected Fatal, got {other:?}"),
            }
            assert_eq!(hits.load(Ordering::SeqCst), 1);
            assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);
            let _ = tokio::fs::remove_file(&part_path).await;
        }

        // Permanent local re-auth failure (`ClientError::ReauthFailed`) also aborts in 1 call.
        let (addr, hits) =
            spawn_scripted_server(|_, _, _| status_response("403 Forbidden", "")).await;
        let part_path = temp_download_path("refresh-reauth-failed");
        let refresh_calls = AtomicUsize::new(0);
        let err = download_file_resumable(
            &reqwest::Client::new(),
            &format!("http://{addr}/app.ipa"),
            &part_path,
            &fast_test_policy(5),
            &CancellationToken::new(),
            || {
                refresh_calls.fetch_add(1, Ordering::SeqCst);
                async {
                    Err(ClientError::ReauthFailed(
                        "no stored password for re-auth".into(),
                    ))
                }
            },
            |_| {},
        )
        .await
        .expect_err("ReauthFailed must abort immediately");
        match err {
            DownloadTransferError::Fatal(ce) => {
                assert!(ce.is_unrecoverable_auth());
                assert_eq!(ce.to_string(), "no stored password for re-auth");
            }
            other => panic!("expected Fatal(ReauthFailed), got {other:?}"),
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);
        let _ = tokio::fs::remove_file(&part_path).await;

        // Transient refresh errors preserve the last refresh failure message when retries exhaust.
        let (addr2, _) =
            spawn_scripted_server(|_, _, _| status_response("403 Forbidden", "")).await;
        let part_path2 = temp_download_path("refresh-transient-exhausted");
        let err2 = download_file_resumable(
            &reqwest::Client::new(),
            &format!("http://{addr2}/app.ipa"),
            &part_path2,
            &fast_test_policy(2),
            &CancellationToken::new(),
            || async {
                Err(ClientError::UnexpectedResponse(
                    "upstream DNS timeout".into(),
                ))
            },
            |_| {},
        )
        .await
        .expect_err("transient refresh errors must exhaust retries");
        match err2 {
            DownloadTransferError::Exhausted { last_error, .. } => {
                assert!(
                    last_error.contains("upstream DNS timeout"),
                    "expected Exhausted reason to preserve refresh failure, got: {last_error}"
                );
            }
            other => panic!("expected Exhausted, got {other:?}"),
        }
        let _ = tokio::fs::remove_file(&part_path2).await;
    }

    /// An `.ipa` whose `Info.plist` declares `platforms` in `CFBundleSupportedPlatforms`.
    fn ipa_for_platforms(platforms: &[&str]) -> Vec<u8> {
        use std::io::Write;

        let mut info = plist::Dictionary::new();
        info.insert(
            "CFBundleSupportedPlatforms".into(),
            plist::Value::Array(
                platforms
                    .iter()
                    .map(|p| plist::Value::String((*p).into()))
                    .collect(),
            ),
        );
        let mut info_bytes = Vec::new();
        plist::to_writer_xml(&mut info_bytes, &info).unwrap();

        let mut archive = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut archive);
            zip.start_file(
                "Payload/Demo.app/Info.plist",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(&info_bytes).unwrap();
            zip.finish().unwrap();
        }
        archive.into_inner()
    }

    /// Answers `Range: bytes=<start>-<end>` requests for `body` like a CDN.
    async fn spawn_range_server(body: Vec<u8>) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let head = read_http_head(&mut sock).await;
                let (start, end) = head
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        let (start, end) = value.trim().strip_prefix("bytes=")?.split_once('-')?;
                        key.trim().eq_ignore_ascii_case("range").then(|| {
                            (
                                start.parse::<usize>().unwrap(),
                                end.parse::<usize>().unwrap(),
                            )
                        })
                    })
                    .expect("a Range request");
                let mut out = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nConnection: close\r\n\r\n",
                    end + 1 - start,
                    body.len()
                )
                .into_bytes();
                out.extend_from_slice(&body[start..=end]);
                let _ = sock.write_all(&out).await;
                let _ = sock.shutdown().await;
            }
        });
        addr
    }

    #[tokio::test]
    async fn tvos_preflight_rejects_another_slice_before_the_download() {
        let http = reqwest::Client::new();

        let ios = spawn_range_server(ipa_for_platforms(&["iPhoneOS"])).await;
        let err = preflight_tvos_slice(&http, &format!("http://{ios}/app.ipa"))
            .await
            .expect_err("an iOS slice is not a tvOS package");
        assert!(err.to_string().contains("instead of tvOS"), "{err}");

        let tv = spawn_range_server(ipa_for_platforms(&["AppleTVOS"])).await;
        preflight_tvos_slice(&http, &format!("http://{tv}/app.ipa"))
            .await
            .expect("a tvOS slice passes");

        // A CDN without `Range` support cannot be checked early: the download proceeds and
        // the slice is verified once it has finished.
        let (no_range, _) = spawn_scripted_server(|_, _, _| status_response("200 OK", "")).await;
        preflight_tvos_slice(&http, &format!("http://{no_range}/app.ipa"))
            .await
            .expect("an unreadable preflight does not block the download");
    }

    #[test]
    fn visionos_unresolved_version_error_omits_version_id_flag_when_listing_versions() {
        let dl_err = unresolved_platform_version_error(
            899247664,
            "us",
            Platform::VisionOS,
            VersionLookupIntent::Download,
        );
        assert!(dl_err.to_string().contains("--version-id"), "{dl_err}");
        assert!(dl_err.to_string().contains("visionOS"), "{dl_err}");

        let list_err = unresolved_platform_version_error(
            899247664,
            "us",
            Platform::VisionOS,
            VersionLookupIntent::ListVersions,
        );
        assert!(
            !list_err.to_string().contains("--version-id"),
            "version list error must not tell the user to pass --version-id: {list_err}"
        );
        assert!(list_err.to_string().contains("visionOS"), "{list_err}");
    }

    #[tokio::test]
    async fn mid_stream_cancellation_flushes_buffered_bytes_for_subsequent_range_resume() {
        // 48 KiB initial transfer is smaller than `STREAM_WRITE_BUFFER_BYTES` (256 KiB), proving
        // cancellation flushes `BufWriter` to disk before returning `Cancelled`.
        let payload: Arc<Vec<u8>> =
            Arc::new((0..98_304u32).map(|i| ((i * 11) % 251) as u8).collect());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv_payload = Arc::clone(&payload);
        let server = tokio::spawn(async move {
            for call in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let head = read_http_head(&mut sock).await;
                let (_, range_start) = parse_request_head(&head);

                if call == 0 {
                    assert_eq!(range_start, None);
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        srv_payload.len()
                    );
                    sock.write_all(hdr.as_bytes()).await.unwrap();
                    sock.write_all(&srv_payload[..49_152]).await.unwrap();
                    sock.flush().await.unwrap();
                    // Hold socket open until client cancels and closes connection.
                    let mut eof_probe = [0u8; 1];
                    let _ = sock.read(&mut eof_probe).await;
                } else {
                    let start = range_start.expect("resume after cancel must send Range") as usize;
                    assert_eq!(start, 49_152);
                    let slice = &srv_payload[start..];
                    let hdr = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                        slice.len(),
                        start,
                        srv_payload.len() - 1,
                        srv_payload.len()
                    );
                    sock.write_all(hdr.as_bytes()).await.unwrap();
                    sock.write_all(slice).await.unwrap();
                    let _ = sock.shutdown().await;
                }
            }
        });

        let part_path = temp_download_path("cancel-flush-buf");
        let http = reqwest::Client::new();
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        let mut cancelled_once = false;
        let mut policy = fast_test_policy(1);
        policy.progress_interval = Duration::ZERO;

        let err = download_file_resumable(
            &http,
            &format!("http://{addr}/app.ipa"),
            &part_path,
            &policy,
            &cancel,
            || async { Ok(None) },
            |ev| {
                if let DownloadStreamEvent::Progress { received_bytes, .. } = ev
                    && received_bytes >= 49_152
                    && !cancelled_once
                {
                    cancelled_once = true;
                    cancel_trigger.cancel();
                }
            },
        )
        .await
        .expect_err("cancelled download must return Err(Cancelled)");

        assert!(matches!(err, DownloadTransferError::Cancelled));
        assert_eq!(
            tokio::fs::metadata(&part_path).await.unwrap().len(),
            49_152,
            "buffered bytes must be flushed to .partial on cancellation"
        );

        let resumed_written = download_file_resumable(
            &http,
            &format!("http://{addr}/app.ipa"),
            &part_path,
            &fast_test_policy(1),
            &CancellationToken::new(),
            || async { Ok(None) },
            |_| {},
        )
        .await
        .expect("resume after buffered cancel must succeed");

        server.await.unwrap();
        assert_eq!(resumed_written, payload.len() as u64);
        assert_eq!(tokio::fs::read(&part_path).await.unwrap(), *payload);
        let _ = tokio::fs::remove_file(&part_path).await;
    }
}
