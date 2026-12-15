//! Apple App Store purchased / owned apps history (`MZPurchaseDaap` / DMAP).
//!
//! Queries Apple's cloud purchase-history DAAP service across both the mobile
//! Configurator storefront flavor (`,34`) and the Mac App Store flavor (`,13`),
//! returning owned iPhone, iPad, Apple Arcade, tvOS, visionOS, and macOS apps —
//! including delisted applications that no longer appear in public App Store
//! search or lookup endpoints.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::io::Read;
use std::time::Duration;

use base64::Engine;
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use time::{Month, OffsetDateTime, UtcOffset, Weekday};

use super::auth::ACTION_SIGNATURE_HEADER;
use crate::client::AppleClient;
use crate::error::{ClientError, StoreError};
use crate::model::app::{App, UNKNOWN_PRICE};
use crate::model::{Account, Platform};
use crate::sap::ActionSigner;

const PURCHASE_DAAP_BASE_URL: &str =
    "https://pd.itunes.apple.com/WebObjects/MZPurchaseDaap.woa/purchase";
const DAAP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_DAAP_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const MAX_DMAP_DEPTH: usize = 16;

const MEDIA_KIND_IOS_APP: u64 = 131_072;
const MEDIA_KIND_ARCADE_APP: u64 = 262_144;
const MEDIA_KIND_MAC_APP: u64 = 67_108_864;

/// Storefront flavors queried to cover both mobile (iOS/iPadOS/tvOS/visionOS)
/// and native macOS software purchases.
const PURCHASE_STOREFRONT_FLAVORS: [&str; 2] = ["34", "13"];

pub const DEFAULT_PURCHASES_LIMIT: usize = 25;

/// An application owned by the authenticated Apple Account, as reported by
/// Apple's purchase-history DAAP database (including delisted apps).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchasedApp {
    pub id: i64,
    pub bundle_id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artwork_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purchase_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purchase_date_unix: Option<i64>,
    /// Platforms reported by Apple's purchase-history device mask (`aeMk` / `aeSS`).
    /// May be empty for legacy delisted apps or tvOS-only titles whose device bit
    /// is not encoded in `aeSS`.
    #[serde(default)]
    pub platforms: Vec<Platform>,
}

impl PurchasedApp {
    pub fn supports_platform(&self, platform: Platform) -> bool {
        self.platforms.contains(&platform)
    }

    /// Preferred default download platform based on reported ownership bits
    /// (falling back to [`Platform::IPhone`] when Apple omitted device bits).
    pub fn default_platform(&self) -> Platform {
        self.platforms.first().copied().unwrap_or(Platform::IPhone)
    }

    /// Constructs a local [`PurchasedApp`] snapshot stamped with the current UTC time
    /// when a license is newly claimed in a client session.
    pub fn from_newly_purchased(app: &App, platform: Platform) -> Self {
        let now = OffsetDateTime::now_utc();
        let artwork_url = ["artworkUrl512", "artworkUrl100", "artworkUrl60"]
            .into_iter()
            .find_map(|key| {
                app.extra
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
            });
        Self {
            id: app.id,
            bundle_id: app.bundle_id.clone(),
            name: app.name.clone(),
            version: app.version.clone(),
            artwork_url,
            purchase_date: Some(format_iso8601_utc(now)),
            purchase_date_unix: Some(now.unix_timestamp()),
            platforms: vec![platform],
        }
    }

    /// Converts this purchased record into a core [`App`] suitable for download
    /// and version-history flows without requiring a public storefront lookup.
    pub fn to_app(&self) -> App {
        App {
            id: self.id,
            bundle_id: self.bundle_id.clone(),
            name: self.name.clone(),
            version: self.version.clone(),
            price: UNKNOWN_PRICE,
            extra: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListPurchasesOutput {
    pub count: usize,
    pub total_count: usize,
    pub page: usize,
    pub apps: Vec<PurchasedApp>,
}

/// Fetches, merges, and sorts (newest purchase first) all apps owned by `account`
/// across mobile (`,34`) and Mac (`,13`) storefronts.
///
/// Overlaps both unsigned DAAP `/login` requests with SAP session establishment,
/// then fetches both storefronts' `/update` and `/items` streams concurrently.
pub async fn list_all_purchases(
    client: &AppleClient,
    account: &Account,
) -> Result<Vec<PurchasedApp>, ClientError> {
    list_all_purchases_at(client, account, PURCHASE_DAAP_BASE_URL, None).await
}

async fn list_all_purchases_at(
    client: &AppleClient,
    account: &Account,
    base_url: &str,
    provided_signer: Option<&dyn ActionSigner>,
) -> Result<Vec<PurchasedApp>, ClientError> {
    let base_sf = storefront_base(&account.store_front)?;
    let sf_mobile = format!("{base_sf},{}", PURCHASE_STOREFRONT_FLAVORS[0]);
    let sf_mac = format!("{base_sf},{}", PURCHASE_STOREFRONT_FLAVORS[1]);

    let (mobile_session, mac_session, owned_signer) = tokio::try_join!(
        daap_login_at(client, account, &sf_mobile, base_url),
        daap_login_at(client, account, &sf_mac, base_url),
        async {
            if provided_signer.is_some() {
                return Ok(None);
            }
            let bag = crate::api::bag::fetch_bag(client).await?;
            let signer =
                crate::sap::new_default_signer(client, &bag.sap, client.hardware_id()).await?;
            Ok(Some(signer))
        }
    )?;

    let signer: &dyn ActionSigner = match provided_signer {
        Some(s) => s,
        None => owned_signer
            .as_ref()
            .expect("default signer initialized when none provided"),
    };

    let (mobile_apps, mac_apps) = tokio::try_join!(
        fetch_storefront_items_at(
            client,
            account,
            &sf_mobile,
            mobile_session,
            signer,
            base_url
        ),
        fetch_storefront_items_at(client, account, &sf_mac, mac_session, signer, base_url),
    )?;

    Ok(finalize_purchased_apps(mobile_apps, mac_apps))
}

/// Resolves an owned app by case-insensitive `bundle_id` from `account`'s purchase
/// history — allowing CLI workflows (`ipatool download -b ...`, `ipatool version list -b ...`)
/// to locate delisted apps that return 404 on the public iTunes Lookup API.
pub async fn find_purchased_app_by_bundle_id(
    client: &AppleClient,
    account: &Account,
    bundle_id: &str,
    preferred_platform: Option<Platform>,
) -> Result<Option<PurchasedApp>, ClientError> {
    let target = bundle_id.trim();
    if target.is_empty() {
        return Ok(None);
    }
    let apps = list_all_purchases(client, account).await?;
    Ok(select_matching_bundle(&apps, target, preferred_platform))
}

pub(crate) fn select_matching_bundle(
    apps: &[PurchasedApp],
    bundle_id: &str,
    preferred_platform: Option<Platform>,
) -> Option<PurchasedApp> {
    if let Some(plat) = preferred_platform
        && let Some(exact) = apps
            .iter()
            .find(|a| a.bundle_id.eq_ignore_ascii_case(bundle_id) && a.supports_platform(plat))
    {
        return Some(exact.clone());
    }
    apps.iter()
        .find(|a| a.bundle_id.eq_ignore_ascii_case(bundle_id))
        .cloned()
}

/// Filters a slice of purchased apps in memory by optional `platform` and case-insensitive
/// `search` substring (matching app name, bundle ID, or numeric Adam ID), then paginates
/// when `limit` is `Some(limit)`.
pub fn filter_and_paginate_purchases(
    apps: &[PurchasedApp],
    platform: Option<Platform>,
    search: Option<&str>,
    page: usize,
    limit: Option<usize>,
) -> ListPurchasesOutput {
    let page = if limit.is_none() { 1 } else { page.max(1) };
    let query = search
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);

    let filtered: Vec<&PurchasedApp> = apps
        .iter()
        .filter(|app| match platform {
            Some(p) => app.supports_platform(p),
            None => true,
        })
        .filter(|app| match query.as_deref() {
            Some(q) => {
                app.name.to_lowercase().contains(q)
                    || app.bundle_id.to_lowercase().contains(q)
                    || app.id.to_string().contains(q)
            }
            None => true,
        })
        .collect();

    let total_count = filtered.len();
    let paged = match limit {
        Some(lim) if lim > 0 => {
            let start = page
                .saturating_sub(1)
                .checked_mul(lim)
                .unwrap_or(total_count);
            filtered
                .into_iter()
                .skip(start)
                .take(lim)
                .cloned()
                .collect()
        }
        Some(_) => Vec::new(),
        None => filtered.into_iter().cloned().collect(),
    };

    ListPurchasesOutput {
        count: paged.len(),
        total_count,
        page,
        apps: paged,
    }
}

fn storefront_base(store_front: &str) -> Result<&str, ClientError> {
    let base = store_front.split(',').next().unwrap_or("").trim();
    if base.is_empty() {
        return Err(ClientError::UnexpectedResponse(
            "account storefront is empty; re-run `ipatool auth login`".into(),
        ));
    }
    Ok(base)
}

fn media_kind_query() -> String {
    format!(
        "('com.apple.itunes.extended\\-media\\-kind:{MEDIA_KIND_IOS_APP}',\
         'com.apple.itunes.extended\\-media\\-kind:{MEDIA_KIND_ARCADE_APP}',\
         'com.apple.itunes.extended\\-media\\-kind:{MEDIA_KIND_MAC_APP}')"
    )
}

async fn daap_login_at(
    client: &AppleClient,
    account: &Account,
    store_front: &str,
    base_url: &str,
) -> Result<u32, ClientError> {
    let url = format!("{}/login", base_url.trim_end_matches('/'));
    let now = OffsetDateTime::now_utc();
    let data = send_daap_post(
        client,
        &url,
        account,
        store_front,
        None,
        Vec::new(),
        now,
        None,
        "purchase history login",
    )
    .await?;

    let session_id = first_dmap_u32(&data, *b"mlid")?.ok_or_else(|| {
        ClientError::UnexpectedResponse(
            "purchase history login response did not contain a valid session ID".into(),
        )
    })?;
    Ok(session_id)
}

async fn fetch_storefront_items_at(
    client: &AppleClient,
    account: &Account,
    store_front: &str,
    session_id: u32,
    signer: &dyn ActionSigner,
    base_url: &str,
) -> Result<Vec<PurchasedApp>, ClientError> {
    let base = base_url.trim_end_matches('/');
    let query = media_kind_query();

    let update_url = format!("{base}/update");
    let update_body = format!("session-id={session_id}&revision-number=(null)&query={query}");
    let update_data = send_daap_post(
        client,
        &update_url,
        account,
        store_front,
        Some("application/x-www-form-urlencoded"),
        update_body.into_bytes(),
        OffsetDateTime::now_utc(),
        Some(signer),
        "purchase history update",
    )
    .await?;

    let revision = first_dmap_u32(&update_data, *b"musr")?.ok_or_else(|| {
        ClientError::UnexpectedResponse(
            "purchase history update response did not contain a valid revision".into(),
        )
    })?;

    let now = OffsetDateTime::now_utc();
    let items_url = format!("{base}/databases/{revision}/items");
    let items_body =
        build_dmap_items_request_body(session_id, revision, &query, now.unix_timestamp());
    let items_data = send_daap_post(
        client,
        &items_url,
        account,
        store_front,
        Some("application/x-dmap-tagged"),
        items_body,
        now,
        Some(signer),
        "purchase history items",
    )
    .await?;

    parse_purchased_apps(&items_data)
}

#[allow(clippy::too_many_arguments)]
async fn send_daap_post(
    client: &AppleClient,
    url: &str,
    account: &Account,
    store_front: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
    now: OffsetDateTime,
    signer: Option<&dyn ActionSigner>,
    label: &str,
) -> Result<Vec<u8>, ClientError> {
    let utc = now.to_offset(UtcOffset::UTC);
    let client_time = format_iso8601_utc(utc);
    let http_date = format_http_date(utc);

    let mut req = client
        .http()
        .post(url)
        .timeout(DAAP_REQUEST_TIMEOUT)
        .header("Accept", "*/*")
        .header("Accept-Encoding", "gzip")
        .header("Accept-Language", "en-us")
        .header("Client-Cloud-DAAP-Request-Reason", "5")
        .header("Client-Cloud-Purchase-Daap-Version", "1.1/Configurator-2.0")
        .header("Client-DAAP-Version", "3.12")
        // Akamai rejects empty POSTs (such as `/login`) with HTTP 411 Length Required
        // unless `Content-Length: 0` is sent explicitly.
        .header(reqwest::header::CONTENT_LENGTH, body.len())
        .header("Date", http_date)
        .header("iCloud-DSID", &account.directory_services_id)
        .header("X-Apple-I-Client-Time", client_time)
        .header("X-Apple-I-Locale", "en_US")
        .header("X-Apple-I-TimeZone", "UTC")
        .header("X-Apple-Store-Front", store_front)
        .header("X-Apple-TZ", "0")
        .header("X-Dsid", &account.directory_services_id)
        .header("X-Guid", client.guid())
        .header("X-Token", &account.password_token);

    if let Some(ct) = content_type {
        req = req.header("Content-Type", ct);
    }

    if let Some(signer) = signer {
        let sig = signer.sign(&body)?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&sig);
        req = req.header(ACTION_SIGNATURE_HEADER, encoded);
    }

    let resp = req.body(body).send().await?;
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(ClientError::Store(StoreError::PasswordTokenExpired));
    }
    if status != reqwest::StatusCode::OK {
        return Err(ClientError::UnexpectedResponse(format!(
            "{label} request returned HTTP {status}"
        )));
    }

    let is_gzip = resp
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|enc| {
            enc.split(',').any(|part| {
                part.trim().eq_ignore_ascii_case("gzip")
                    || part.trim().eq_ignore_ascii_case("x-gzip")
            })
        });

    let raw = resp.bytes().await?;
    let data = if is_gzip {
        decompress_gzip_bounded(&raw)?
    } else {
        Vec::from(raw)
    };

    check_dmap_status(label, &data)?;
    Ok(data)
}

fn decompress_gzip_bounded(compressed: &[u8]) -> Result<Vec<u8>, ClientError> {
    let mut decoder = GzDecoder::new(compressed).take((MAX_DAAP_RESPONSE_BYTES as u64) + 1);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).map_err(|e| {
        ClientError::UnexpectedResponse(format!(
            "failed to decompress gzipped purchase history response: {e}"
        ))
    })?;
    if out.len() > MAX_DAAP_RESPONSE_BYTES {
        return Err(ClientError::UnexpectedResponse(
            "decompressed purchase history response exceeds 32 MiB limit".into(),
        ));
    }
    Ok(out)
}

pub(crate) fn build_dmap_items_request_body(
    session_id: u32,
    revision: u32,
    query: &str,
    now_unix: i64,
) -> Vec<u8> {
    let ts = u32::try_from(now_unix.max(0)).unwrap_or(u32::MAX);
    let mut inner = Vec::with_capacity(73 + query.len());
    push_dmap_u32(&mut inner, *b"mstc", ts);
    push_dmap_u32(&mut inner, *b"mlid", session_id);
    push_dmap_u8(&mut inner, *b"mikd", 2);
    push_dmap_u32(&mut inner, *b"musr", revision);
    push_dmap_u32(&mut inner, *b"mder", 0);
    push_dmap_bytes(&mut inner, *b"mque", query.as_bytes());
    push_dmap_bytes(&mut inner, *b"aetl", &[]);

    let mut out = Vec::with_capacity(8 + inner.len());
    push_dmap_bytes(&mut out, *b"adsr", &inner);
    out
}

fn push_dmap_bytes(buf: &mut Vec<u8>, tag: [u8; 4], payload: &[u8]) {
    buf.extend_from_slice(&tag);
    buf.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    buf.extend_from_slice(payload);
}

fn push_dmap_u8(buf: &mut Vec<u8>, tag: [u8; 4], value: u8) {
    push_dmap_bytes(buf, tag, &[value]);
}

fn push_dmap_u32(buf: &mut Vec<u8>, tag: [u8; 4], value: u32) {
    push_dmap_bytes(buf, tag, &value.to_be_bytes());
}

fn check_dmap_status(label: &str, data: &[u8]) -> Result<(), ClientError> {
    if let Some(status) = first_dmap_u64(data, *b"mstt")? {
        if status == 401 {
            return Err(ClientError::Store(StoreError::PasswordTokenExpired));
        }
        if status != 200 {
            return Err(ClientError::UnexpectedResponse(format!(
                "{label} response returned DAAP status {status}"
            )));
        }
    }
    Ok(())
}

fn first_dmap_u32(data: &[u8], target: [u8; 4]) -> Result<Option<u32>, ClientError> {
    match first_dmap_u64(data, target)? {
        Some(v) => u32::try_from(v).map(Some).map_err(|_| {
            ClientError::UnexpectedResponse(format!(
                "DMAP tag {} exceeds u32 range: {v}",
                String::from_utf8_lossy(&target)
            ))
        }),
        None => Ok(None),
    }
}

fn first_dmap_u64(data: &[u8], target: [u8; 4]) -> Result<Option<u64>, ClientError> {
    let mut found: Option<u64> = None;
    walk_dmap(data, 0, &mut |tag, payload| {
        if found.is_some() || tag != target {
            return Ok(());
        }
        found = Some(decode_dmap_uint(tag, payload)?);
        Ok(())
    })?;
    Ok(found)
}

pub(crate) fn parse_purchased_apps(data: &[u8]) -> Result<Vec<PurchasedApp>, ClientError> {
    let mut items = Vec::new();
    walk_dmap(data, 0, &mut |tag, payload| {
        if tag != *b"mlit" {
            return Ok(());
        }
        let app = parse_single_purchased_app(payload)?;
        if app.id > 0 {
            items.push(app);
        }
        Ok(())
    })?;
    Ok(items)
}

fn parse_single_purchased_app(data: &[u8]) -> Result<PurchasedApp, ClientError> {
    let mut id: i64 = 0;
    let mut bundle_id = String::new();
    let mut localized_name = String::new();
    let mut fallback_name = String::new();
    let mut version: Option<String> = None;
    let mut artwork_url: Option<String> = None;
    let mut artwork_template: Option<String> = None;
    let mut purchase_date_unix: Option<i64> = None;
    let mut media_kind: u64 = 0;
    let mut supported_products: u64 = 0;

    walk_dmap(data, 0, &mut |tag, payload| {
        match &tag {
            b"aeMk" => {
                media_kind = decode_dmap_uint(tag, payload)?;
            }
            b"aeSS" => {
                supported_products = decode_dmap_uint(tag, payload)?;
            }
            b"aeSI" => {
                id = decode_dmap_i64(tag, payload)?;
            }
            b"aeBI" => {
                bundle_id = String::from_utf8_lossy(payload).trim().to_string();
            }
            b"aeLN" => {
                localized_name = String::from_utf8_lossy(payload).trim().to_string();
            }
            b"minm" => {
                fallback_name = String::from_utf8_lossy(payload).trim().to_string();
            }
            b"aePd" => {
                let s = String::from_utf8_lossy(payload).trim().to_string();
                version = (!s.is_empty()).then_some(s);
            }
            b"aeCa" => {
                let s = String::from_utf8_lossy(payload).trim().to_string();
                if s.starts_with("https://") || s.starts_with("http://") {
                    artwork_url = Some(s);
                }
            }
            b"aecA" => {
                let s = String::from_utf8_lossy(payload).trim().to_string();
                if s.starts_with("https://") || s.starts_with("http://") {
                    artwork_template = Some(s);
                }
            }
            b"asdp" => {
                if let Ok(raw) = decode_dmap_uint(tag, payload)
                    && let Ok(secs) = i64::try_from(raw)
                    && secs > 0
                {
                    purchase_date_unix = Some(secs);
                }
            }
            _ => {}
        }
        Ok(())
    })?;

    let artwork_url = artwork_url.or_else(|| {
        artwork_template.map(|tpl| {
            tpl.replace("{w}", "512")
                .replace("{h}", "512")
                .replace("{f}", "jpg")
        })
    });

    let name = if !localized_name.is_empty() {
        localized_name
    } else if !fallback_name.is_empty() {
        fallback_name
    } else if !bundle_id.is_empty() {
        bundle_id.clone()
    } else {
        format!("App {id}")
    };

    let mut platforms = Vec::new();
    match media_kind {
        MEDIA_KIND_MAC_APP => {
            platforms.push(Platform::MacOS);
        }
        MEDIA_KIND_IOS_APP | MEDIA_KIND_ARCADE_APP => {
            for (mask, plat) in [
                (1u64, Platform::IPhone),
                (2u64, Platform::IPad),
                (16u64, Platform::VisionOS),
                (8u64, Platform::MacOS),
            ] {
                if supported_products & mask != 0 {
                    platforms.push(plat);
                }
            }
        }
        _ => {}
    }

    let purchase_date = purchase_date_unix
        .and_then(|ts| OffsetDateTime::from_unix_timestamp(ts).ok())
        .map(format_iso8601_utc);

    Ok(PurchasedApp {
        id,
        bundle_id,
        name,
        version,
        artwork_url,
        purchase_date,
        purchase_date_unix,
        platforms,
    })
}

fn decode_dmap_uint(tag: [u8; 4], payload: &[u8]) -> Result<u64, ClientError> {
    match payload.len() {
        1 => Ok(u64::from(payload[0])),
        2 => Ok(u64::from(u16::from_be_bytes(payload.try_into().unwrap()))),
        4 => Ok(u64::from(u32::from_be_bytes(payload.try_into().unwrap()))),
        8 => Ok(u64::from_be_bytes(payload.try_into().unwrap())),
        other => Err(ClientError::UnexpectedResponse(format!(
            "owned app tag {} has invalid integer length {other}",
            String::from_utf8_lossy(&tag)
        ))),
    }
}

fn decode_dmap_i64(tag: [u8; 4], payload: &[u8]) -> Result<i64, ClientError> {
    match payload.len() {
        4 => Ok(i64::from(u32::from_be_bytes(payload.try_into().unwrap()))),
        8 => {
            let raw = u64::from_be_bytes(payload.try_into().unwrap());
            i64::try_from(raw).map_err(|_| {
                ClientError::UnexpectedResponse(format!(
                    "owned app tag {} exceeds i64: {raw}",
                    String::from_utf8_lossy(&tag)
                ))
            })
        }
        other => Err(ClientError::UnexpectedResponse(format!(
            "owned app tag {} has invalid integer length {other}",
            String::from_utf8_lossy(&tag)
        ))),
    }
}

fn finalize_purchased_apps(
    mobile_apps: Vec<PurchasedApp>,
    mac_apps: Vec<PurchasedApp>,
) -> Vec<PurchasedApp> {
    let mut combined = Vec::with_capacity(mobile_apps.len() + mac_apps.len());
    combined.extend(mobile_apps);
    combined.extend(mac_apps);
    let mut merged = merge_purchased_apps(combined);
    sort_purchased_apps_by_date(&mut merged);
    merged
}

fn merge_purchased_apps(apps: Vec<PurchasedApp>) -> Vec<PurchasedApp> {
    let mut merged: Vec<PurchasedApp> = Vec::with_capacity(apps.len());
    let mut index_by_id: HashMap<i64, usize> = HashMap::with_capacity(apps.len());

    for app in apps {
        if let Some(&idx) = index_by_id.get(&app.id) {
            let existing = &mut merged[idx];
            for plat in app.platforms {
                if !existing.platforms.contains(&plat) {
                    existing.platforms.push(plat);
                }
            }
            if app.purchase_date_unix > existing.purchase_date_unix {
                existing.purchase_date_unix = app.purchase_date_unix;
                existing.purchase_date = app.purchase_date;
            }
            if existing.bundle_id.is_empty() && !app.bundle_id.is_empty() {
                existing.bundle_id = app.bundle_id;
            }
            if existing.version.is_none() && app.version.is_some() {
                existing.version = app.version;
            }
            if existing.artwork_url.is_none() && app.artwork_url.is_some() {
                existing.artwork_url = app.artwork_url;
            }
        } else {
            index_by_id.insert(app.id, merged.len());
            merged.push(app);
        }
    }

    merged
}

fn sort_purchased_apps_by_date(apps: &mut [PurchasedApp]) {
    // Stable sort: newest purchase timestamp first, missing timestamps last,
    // preserving server order on ties.
    apps.sort_by(
        |left, right| match (left.purchase_date_unix, right.purchase_date_unix) {
            (Some(l), Some(r)) => r.cmp(&l),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
    );
}

fn walk_dmap<'a, F>(data: &'a [u8], depth: usize, visit: &mut F) -> Result<(), ClientError>
where
    F: FnMut([u8; 4], &'a [u8]) -> Result<(), ClientError>,
{
    if depth > MAX_DMAP_DEPTH {
        return Err(ClientError::UnexpectedResponse(
            "DMAP nesting is too deep".into(),
        ));
    }

    let mut offset = 0usize;
    while offset < data.len() {
        if data.len() - offset < 8 {
            return Err(ClientError::UnexpectedResponse(format!(
                "truncated DMAP tag header at byte {offset}"
            )));
        }

        let tag: [u8; 4] = data[offset..offset + 4].try_into().unwrap();
        let len = u32::from_be_bytes(data[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let payload_start = offset + 8;
        let remaining = data.len() - payload_start;
        if len > remaining {
            return Err(ClientError::UnexpectedResponse(format!(
                "DMAP tag {} length {len} exceeds remaining response length {remaining}",
                String::from_utf8_lossy(&tag)
            )));
        }

        let end = payload_start + len;
        let payload = &data[payload_start..end];
        visit(tag, payload)?;

        if is_dmap_container(&tag) {
            walk_dmap(payload, depth + 1, visit)?;
        }

        offset = end;
    }

    Ok(())
}

const fn is_dmap_container(tag: &[u8; 4]) -> bool {
    matches!(
        tag,
        b"adbs"
            | b"adsr"
            | b"aply"
            | b"avdb"
            | b"mbcl"
            | b"mccr"
            | b"mcty"
            | b"mdcl"
            | b"mlcl"
            | b"mlog"
            | b"msrv"
            | b"mupd"
    )
}

fn format_iso8601_utc(dt: OffsetDateTime) -> String {
    let utc = dt.to_offset(UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        utc.year(),
        utc.month() as u8,
        utc.day(),
        utc.hour(),
        utc.minute(),
        utc.second()
    )
}

fn format_http_date(dt: OffsetDateTime) -> String {
    let utc = dt.to_offset(UtcOffset::UTC);
    let weekday = match utc.weekday() {
        Weekday::Monday => "Mon",
        Weekday::Tuesday => "Tue",
        Weekday::Wednesday => "Wed",
        Weekday::Thursday => "Thu",
        Weekday::Friday => "Fri",
        Weekday::Saturday => "Sat",
        Weekday::Sunday => "Sun",
    };
    let month = match utc.month() {
        Month::January => "Jan",
        Month::February => "Feb",
        Month::March => "Mar",
        Month::April => "Apr",
        Month::May => "May",
        Month::June => "Jun",
        Month::July => "Jul",
        Month::August => "Aug",
        Month::September => "Sep",
        Month::October => "Oct",
        Month::November => "Nov",
        Month::December => "Dec",
    };
    format!(
        "{weekday}, {:02} {month} {:04} {:02}:{:02}:{:02} GMT",
        utc.day(),
        utc.year(),
        utc.hour(),
        utc.minute(),
        utc.second()
    )
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    struct StubSigner {
        calls: AtomicUsize,
    }

    impl ActionSigner for StubSigner {
        fn sign(&self, data: &[u8]) -> Result<Vec<u8>, ClientError> {
            self.calls.fetch_add(1, AtomicOrdering::SeqCst);
            Ok(format!("sig:{}", data.len()).into_bytes())
        }
    }

    fn dmap_tag(tag: [u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        push_dmap_bytes(&mut out, tag, payload);
        out
    }

    fn dmap_u32(tag: [u8; 4], val: u32) -> Vec<u8> {
        dmap_tag(tag, &val.to_be_bytes())
    }

    fn dmap_u64(tag: [u8; 4], val: u64) -> Vec<u8> {
        dmap_tag(tag, &val.to_be_bytes())
    }

    fn dmap_str(tag: [u8; 4], val: &str) -> Vec<u8> {
        dmap_tag(tag, val.as_bytes())
    }

    fn make_mlit(
        id: u64,
        bundle_id: &str,
        name: &str,
        version: &str,
        media_kind: u32,
        products_mask: u32,
        purchase_ts: Option<u32>,
    ) -> Vec<u8> {
        let mut inner = Vec::new();
        inner.extend_from_slice(&dmap_u64(*b"aeSI", id));
        inner.extend_from_slice(&dmap_str(*b"aeBI", bundle_id));
        inner.extend_from_slice(&dmap_str(*b"aeLN", name));
        if !version.is_empty() {
            inner.extend_from_slice(&dmap_str(*b"aePd", version));
        }
        inner.extend_from_slice(&dmap_u32(*b"aeMk", media_kind));
        inner.extend_from_slice(&dmap_u32(*b"aeSS", products_mask));
        if let Some(ts) = purchase_ts {
            inner.extend_from_slice(&dmap_u32(*b"asdp", ts));
        }
        dmap_tag(*b"mlit", &inner)
    }

    #[test]
    fn formats_rfc7231_http_date_and_iso8601_utc() {
        let dt = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
        assert_eq!(format_iso8601_utc(dt), "2023-11-14T22:13:20Z");
        assert_eq!(format_http_date(dt), "Tue, 14 Nov 2023 22:13:20 GMT");
    }

    #[test]
    fn builds_valid_dmap_items_request_body() {
        let query = media_kind_query();
        let body = build_dmap_items_request_body(42, 99, &query, 1_700_000_000);
        assert_eq!(
            first_dmap_u32(&body, *b"mstc").unwrap(),
            Some(1_700_000_000)
        );
        assert_eq!(first_dmap_u32(&body, *b"mlid").unwrap(), Some(42));
        assert_eq!(first_dmap_u32(&body, *b"musr").unwrap(), Some(99));
    }

    #[test]
    fn merges_mobile_and_mac_storefronts_sorts_by_date_and_filters() {
        let mobile_raw = {
            let mut mlcl = Vec::new();
            // Delisted legacy / tvOS app with no aeSS device bits and no timestamp
            mlcl.extend_from_slice(&make_mlit(
                101,
                "com.legacy.delisted",
                "Delisted Classic",
                "1.0",
                131_072,
                0,
                None,
            ));
            // Universal app (iPhone + iPad + visionOS = 1 | 2 | 16 = 19)
            mlcl.extend_from_slice(&make_mlit(
                202,
                "com.universal.suite",
                "Universal Suite",
                "3.4",
                131_072,
                19,
                Some(1_700_000_200),
            ));
            // iPhone-only app
            mlcl.extend_from_slice(&make_mlit(
                303,
                "com.dotgears.flap",
                "Flappy Bird",
                "1.2",
                131_072,
                1,
                Some(1_700_000_300),
            ));
            dmap_tag(*b"adbs", &dmap_tag(*b"mlcl", &mlcl))
        };

        let mac_raw = {
            let mut mlcl = Vec::new();
            // Same universal app also returned in Mac storefront with Mac media kind
            mlcl.extend_from_slice(&make_mlit(
                202,
                "com.universal.suite",
                "Universal Suite",
                "3.4",
                67_108_864,
                0,
                Some(1_700_000_250),
            ));
            // Standalone Mac app (newest purchase)
            mlcl.extend_from_slice(&make_mlit(
                404,
                "com.apple.dt.Xcode",
                "Xcode",
                "16.2",
                67_108_864,
                0,
                Some(1_700_000_500),
            ));
            dmap_tag(*b"adbs", &dmap_tag(*b"mlcl", &mlcl))
        };

        let mobile = parse_purchased_apps(&mobile_raw).unwrap();
        let mac = parse_purchased_apps(&mac_raw).unwrap();
        let all = finalize_purchased_apps(mobile, mac);

        // Ordered newest first, missing date last: 404 (500), 303 (300), 202 (250), 101 (None)
        let ids: Vec<i64> = all.iter().map(|a| a.id).collect();
        assert_eq!(ids, vec![404, 303, 202, 101]);

        let universal = all.iter().find(|a| a.id == 202).unwrap();
        assert_eq!(
            universal.platforms,
            vec![
                Platform::IPhone,
                Platform::IPad,
                Platform::VisionOS,
                Platform::MacOS
            ]
        );
        assert_eq!(universal.purchase_date_unix, Some(1_700_000_250));
        assert_eq!(all[0].default_platform(), Platform::MacOS);
        assert_eq!(all[3].default_platform(), Platform::IPhone);

        // Filtering by platform, search query, and pagination
        let mac_only = filter_and_paginate_purchases(&all, Some(Platform::MacOS), None, 1, Some(1));
        assert_eq!(mac_only.total_count, 2);
        assert_eq!(mac_only.count, 1);
        assert_eq!(mac_only.apps[0].id, 404);

        let mac_page2 =
            filter_and_paginate_purchases(&all, Some(Platform::MacOS), None, 2, Some(1));
        assert_eq!(mac_page2.apps[0].id, 202);

        let search_delisted = filter_and_paginate_purchases(&all, None, Some("flappy"), 1, None);
        assert_eq!(search_delisted.total_count, 1);
        assert_eq!(search_delisted.apps[0].bundle_id, "com.dotgears.flap");

        // Lookup by bundle ID for delisted CLI fallback
        let found = select_matching_bundle(&all, "COM.DOTGEARS.FLAP", Some(Platform::IPhone));
        assert_eq!(found.map(|a| a.id), Some(303));
    }

    #[test]
    fn maps_dmap_401_to_token_expired_keeps_403_as_refusal_and_handles_edge_frames() {
        let unauthorized = dmap_tag(*b"mlog", &dmap_u32(*b"mstt", 401));
        let err = check_dmap_status("login", &unauthorized).unwrap_err();
        assert!(err.is_token_expired());

        let forbidden = dmap_tag(*b"mlog", &dmap_u32(*b"mstt", 403));
        let err = check_dmap_status("login", &forbidden).unwrap_err();
        assert!(!err.is_token_expired());
        assert!(err.to_string().contains("403"));

        let truncated = b"adbs\x00\x00\x00\x10short";
        let err = parse_purchased_apps(truncated).unwrap_err();
        assert!(
            err.to_string()
                .contains("exceeds remaining response length")
        );

        // Non-ASCII unknown tag, malformed optional `asdp`, and artwork template (`aecA`) fallback.
        let mut inner = Vec::new();
        inner.extend_from_slice(&dmap_u64(*b"aeSI", 555));
        inner.extend_from_slice(&dmap_str(*b"aeBI", "com.example.uber"));
        inner.extend_from_slice(&dmap_str(*b"aeLN", "Über App"));
        inner.extend_from_slice(&dmap_u32(*b"aeMk", 131_072));
        inner.extend_from_slice(&dmap_u32(*b"aeSS", 1));
        inner.extend_from_slice(&dmap_str(
            *b"aecA",
            "https://is1-ssl.mzstatic.com/image/thumb/AppIcon.png/{w}x{h}bb.{f}",
        ));
        inner.extend_from_slice(&dmap_tag([0xA9, b'n', b'a', b'm'], b"opaque"));
        inner.extend_from_slice(&dmap_tag(*b"asdp", &[1, 2, 3]));
        let body = dmap_tag(*b"adbs", &dmap_tag(*b"mlcl", &dmap_tag(*b"mlit", &inner)));
        let parsed = parse_purchased_apps(&body).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].purchase_date_unix, None);
        assert_eq!(
            parsed[0].artwork_url.as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/AppIcon.png/512x512bb.jpg")
        );

        // Direct `aeCa` takes precedence over `aecA` template.
        inner.extend_from_slice(&dmap_str(
            *b"aeCa",
            "https://is1-ssl.mzstatic.com/image/thumb/DirectIcon.png/512x512bb.jpg",
        ));
        let body_direct = dmap_tag(*b"adbs", &dmap_tag(*b"mlcl", &dmap_tag(*b"mlit", &inner)));
        let parsed_direct = parse_purchased_apps(&body_direct).unwrap();
        assert_eq!(
            parsed_direct[0].artwork_url.as_deref(),
            Some("https://is1-ssl.mzstatic.com/image/thumb/DirectIcon.png/512x512bb.jpg")
        );

        // Unicode case-insensitive search and unbounded pagination ignore page > 1.
        let matched = filter_and_paginate_purchases(&parsed, None, Some("über"), 2, None);
        assert_eq!(matched.total_count, 1);
        assert_eq!(matched.count, 1);
        assert_eq!(matched.page, 1);
        assert_eq!(matched.apps[0].id, 555);
    }

    #[tokio::test]
    async fn end_to_end_daap_session_handles_concurrent_storefronts_signing_and_gzip() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..6 {
                let (mut stream, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let mut total = 0usize;
                    loop {
                        let n = stream.read(&mut buf[total..]).await.unwrap();
                        if n == 0 {
                            break;
                        }
                        total += n;
                        if let Some(hdr_end) =
                            buf[..total].windows(4).position(|w| w == b"\r\n\r\n")
                        {
                            let hdr_str = String::from_utf8_lossy(&buf[..hdr_end]);
                            let content_len = hdr_str
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    k.trim()
                                        .eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            if total >= hdr_end + 4 + content_len {
                                break;
                            }
                        }
                    }

                    let req_text = String::from_utf8_lossy(&buf[..total]);
                    let req_lower = req_text.to_ascii_lowercase();
                    let first_line = req_text.lines().next().unwrap_or("");
                    let is_mac_sf = req_lower.contains("x-apple-store-front: 143441-1,13");
                    let has_sig = req_lower
                        .lines()
                        .any(|l| l.starts_with("x-apple-actionsignature:"));

                    let (body, gzip_it) = if first_line.contains("/login ") {
                        assert!(
                            req_lower.lines().any(|l| l.trim() == "content-length: 0"),
                            "/login POST must send explicit Content-Length: 0 for Akamai"
                        );
                        let sid = if is_mac_sf { 22 } else { 11 };
                        (dmap_tag(*b"mlog", &dmap_u32(*b"mlid", sid)), false)
                    } else if first_line.contains("/update ") {
                        assert!(has_sig, "/update must carry X-Apple-ActionSignature");
                        (dmap_tag(*b"mupd", &dmap_u32(*b"musr", 77)), false)
                    } else if first_line.contains("/databases/77/items ") {
                        assert!(has_sig, "/items must carry X-Apple-ActionSignature");
                        let item = if is_mac_sf {
                            make_mlit(
                                9002,
                                "com.example.macapp",
                                "Mac Pro Tool",
                                "2.1",
                                67_108_864,
                                0,
                                Some(1_710_000_000),
                            )
                        } else {
                            make_mlit(
                                9001,
                                "com.example.delisted",
                                "Delisted Gem",
                                "1.4",
                                131_072,
                                3,
                                Some(1_705_000_000),
                            )
                        };
                        (dmap_tag(*b"adbs", &dmap_tag(*b"mlcl", &item)), true)
                    } else {
                        panic!("unexpected path: {first_line}");
                    };

                    if gzip_it {
                        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
                        enc.write_all(&body).unwrap();
                        let compressed = enc.finish().unwrap();
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/x-dmap-tagged\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            compressed.len()
                        );
                        stream.write_all(header.as_bytes()).await.unwrap();
                        stream.write_all(&compressed).await.unwrap();
                    } else {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/x-dmap-tagged\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        stream.write_all(header.as_bytes()).await.unwrap();
                        stream.write_all(&body).await.unwrap();
                    }
                });
            }
        });

        let client = AppleClient::for_tests();
        let account = Account {
            email: "user@example.com".into(),
            password_token: "secret-token".into(),
            directory_services_id: "123456789".into(),
            name: "Test User".into(),
            store_front: "143441-1,29".into(),
            pod: None,
            password: None,
        };
        let signer = Arc::new(StubSigner {
            calls: AtomicUsize::new(0),
        });
        let base_url = format!("http://{addr}/WebObjects/MZPurchaseDaap.woa/purchase");

        let apps = list_all_purchases_at(&client, &account, &base_url, Some(signer.as_ref()))
            .await
            .expect("DAAP purchase history succeeds");

        server.await.unwrap();
        // 2 storefronts * 2 signed endpoints (/update + /items) = 4 SAP signatures
        assert_eq!(signer.calls.load(AtomicOrdering::SeqCst), 4);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].id, 9002);
        assert_eq!(apps[0].platforms, vec![Platform::MacOS]);
        assert_eq!(apps[1].id, 9001);
        assert_eq!(apps[1].name, "Delisted Gem");
        assert_eq!(apps[1].platforms, vec![Platform::IPhone, Platform::IPad]);
    }
}
