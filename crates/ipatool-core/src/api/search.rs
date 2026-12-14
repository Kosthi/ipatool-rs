use std::collections::{HashMap, HashSet};

use crate::client::AppleClient;
use crate::error::ClientError;
use crate::model::app::{App, SearchResponse, UNKNOWN_PRICE};
use crate::model::platform::Platform;

const SEARCH_URL: &str = "https://itunes.apple.com/search";
const MAX_VISION_STOREFRONT_RESULTS: usize = 25;

pub(crate) fn build_itunes_search_query_params(
    term: &str,
    country: &str,
    platform: Platform,
    limit: u32,
) -> [(&'static str, String); 5] {
    // Apple's iTunes Search endpoint returns 0 items for pure `entity=tvSoftware` or
    // `entity=xrosSoftware`; querying `software,<platformEntity>` surfaces universal and
    // platform-native apps so we can filter/prioritize cleanly client-side.
    let entity = match platform {
        Platform::IPhone => "software",
        Platform::IPad => "iPadSoftware",
        Platform::AppleTV => "software,tvSoftware",
        Platform::MacOS => "macSoftware",
        Platform::VisionOS => "software,xrosSoftware",
    };
    let fetch_limit = match platform {
        Platform::AppleTV => limit.saturating_mul(3).clamp(limit.max(1), 200),
        Platform::IPhone | Platform::IPad | Platform::MacOS | Platform::VisionOS => {
            limit.clamp(1, 200)
        }
    };

    [
        ("term", term.to_string()),
        ("country", country.to_string()),
        ("media", "software".to_string()),
        ("entity", entity.to_string()),
        ("limit", fetch_limit.to_string()),
    ]
}

pub async fn search(
    client: &AppleClient,
    term: &str,
    country: &str,
    platform: Platform,
    limit: u32,
) -> Result<Vec<App>, ClientError> {
    if limit == 0 || term.trim().is_empty() {
        return Ok(Vec::new());
    }

    if platform == Platform::VisionOS
        && let Ok(Some(vision_apps)) =
            try_search_vision_storefront(client, term, country, limit).await
    {
        return Ok(vision_apps);
    }

    let params = build_itunes_search_query_params(term, country, platform, limit);
    let resp = client.http().get(SEARCH_URL).query(&params).send().await?;

    let body = resp.text().await?;
    let search_resp: SearchResponse =
        serde_json::from_str(&body).map_err(|e| ClientError::UnexpectedResponse(e.to_string()))?;

    Ok(filter_and_rank_results(
        search_resp.results,
        platform,
        limit as usize,
    ))
}

fn filter_and_rank_results(mut results: Vec<App>, platform: Platform, limit: usize) -> Vec<App> {
    match platform {
        Platform::AppleTV => {
            results.retain(app_supports_appletv);
            results.truncate(limit);
            results
        }
        Platform::VisionOS => {
            // Prioritize apps explicitly declaring AppleVisionPro / RealityDevice hardware support.
            results.sort_by_key(|app| !app_declares_native_vision_device(app));
            results.truncate(limit);
            results
        }
        Platform::IPhone | Platform::IPad | Platform::MacOS => {
            results.truncate(limit);
            results
        }
    }
}

fn app_supports_appletv(app: &App) -> bool {
    if app
        .extra
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|k| k.eq_ignore_ascii_case("tv-software"))
    {
        return true;
    }

    if app
        .extra
        .get("appletvScreenshotUrls")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
    {
        return true;
    }

    app.extra
        .get("supportedDevices")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|devices| {
            devices.iter().any(|v| {
                v.as_str()
                    .is_some_and(|dev| dev.to_ascii_lowercase().starts_with("appletv"))
            })
        })
}

fn app_declares_native_vision_device(app: &App) -> bool {
    app.extra
        .get("supportedDevices")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|devices| {
            devices.iter().any(|v| {
                v.as_str().is_some_and(|dev| {
                    let lower = dev.to_ascii_lowercase();
                    lower.starts_with("applevision") || lower.starts_with("realitydevice")
                })
            })
        })
}

async fn try_search_vision_storefront(
    client: &AppleClient,
    term: &str,
    country: &str,
    limit: u32,
) -> Result<Option<Vec<App>>, ClientError> {
    let mut url = url::Url::parse(&format!(
        "https://apps.apple.com/{}/vision/search",
        country.trim().to_ascii_lowercase()
    ))
    .map_err(|e| ClientError::UnexpectedResponse(format!("vision search URL: {e}")))?;
    url.query_pairs_mut().append_pair("term", term);

    let Ok(resp) = client.http().get(url).send().await else {
        return Ok(None);
    };
    if !resp.status().is_success() {
        return Ok(None);
    }
    let Ok(raw) = resp.bytes().await else {
        return Ok(None);
    };

    let Some(stubs) =
        parse_vision_storefront_search(&raw, (limit as usize).min(MAX_VISION_STOREFRONT_RESULTS))
    else {
        return Ok(None);
    };
    if stubs.is_empty() {
        return Ok(Some(Vec::new()));
    }

    let ids: Vec<i64> = stubs.iter().map(|s| s.id).collect();
    let hydrated = crate::api::lookup::lookup_by_ids(client, &ids, country, Platform::VisionOS)
        .await
        .unwrap_or_default();
    let mut by_id: HashMap<i64, App> = hydrated.into_iter().map(|a| (a.id, a)).collect();

    let out = stubs
        .into_iter()
        .map(|stub| by_id.remove(&stub.id).unwrap_or(stub))
        .collect();
    Ok(Some(out))
}

fn parse_vision_storefront_search(body: &[u8], limit: usize) -> Option<Vec<App>> {
    let json_slice = extract_serialized_server_data(body)?;
    let root: serde_json::Value = serde_json::from_slice(json_slice).ok()?;
    let pages = root.get("data")?.as_array()?;

    let mut apps = Vec::with_capacity(limit);
    let mut seen = HashSet::new();

    for page in pages {
        let Some(shelves) = page
            .get("data")
            .and_then(|d| d.get("shelves"))
            .and_then(serde_json::Value::as_array)
        else {
            continue;
        };

        for shelf in shelves {
            let Some(items) = shelf.get("items").and_then(serde_json::Value::as_array) else {
                continue;
            };
            for item in items {
                if item.get("$kind").and_then(serde_json::Value::as_str) != Some("AppSearchResult")
                {
                    continue;
                }
                let Some(lockup) = item.get("lockup") else {
                    continue;
                };
                let Some(app_id) = lockup
                    .get("adamId")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|s| s.parse::<i64>().ok())
                    .filter(|&id| id > 0)
                else {
                    continue;
                };
                if seen.contains(&app_id) {
                    continue;
                }
                if find_storefront_external_version_id(item, app_id, "vision", None).is_none() {
                    continue;
                }
                seen.insert(app_id);

                // A stub only stands in when the iTunes lookup cannot hydrate it, so its price
                // is unknown (`-1.0`), never "free".
                apps.push(App {
                    id: app_id,
                    bundle_id: lockup
                        .get("bundleId")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    name: lockup
                        .get("title")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    version: None,
                    price: UNKNOWN_PRICE,
                    extra: HashMap::new(),
                });

                if apps.len() >= limit {
                    return Some(apps);
                }
            }
        }
    }

    Some(apps)
}

/// Extracts the inline `<script ... id="serialized-server-data">...</script>` JSON payload
/// embedded in `apps.apple.com` storefront pages.
pub(crate) fn extract_serialized_server_data(body: &[u8]) -> Option<&[u8]> {
    let text = std::str::from_utf8(body).ok()?;
    let marker_idx = text
        .find("id=\"serialized-server-data\"")
        .or_else(|| text.find("id='serialized-server-data'"))?;
    let _script_open = text[..marker_idx].rfind("<script")?;
    let content_start = marker_idx + text[marker_idx..].find('>')? + 1;
    let content_end = content_start + text[content_start..].find("</script>")?;
    Some(text[content_start..content_end].trim().as_bytes())
}

/// Recursively locates `purchaseConfiguration.buyParams` (`appExtVrsId`) for `app_id` targeting
/// `required_platform` (`"vision"` or `"mac"`) inside `apps.apple.com` `serialized-server-data`.
pub(crate) fn find_storefront_external_version_id(
    value: &serde_json::Value,
    app_id: i64,
    required_platform: &str,
    expected_bundle_id: Option<&str>,
) -> Option<String> {
    match value {
        serde_json::Value::Array(items) => items.iter().find_map(|child| {
            find_storefront_external_version_id(
                child,
                app_id,
                required_platform,
                expected_bundle_id,
            )
        }),
        serde_json::Value::Object(map) => {
            if let Some(cfg) = map
                .get("purchaseConfiguration")
                .and_then(serde_json::Value::as_object)
                && let Some(ext_id) =
                    match_purchase_configuration(cfg, app_id, required_platform, expected_bundle_id)
            {
                return Some(ext_id);
            }
            map.values().find_map(|child| {
                find_storefront_external_version_id(
                    child,
                    app_id,
                    required_platform,
                    expected_bundle_id,
                )
            })
        }
        _ => None,
    }
}

fn match_purchase_configuration(
    cfg: &serde_json::Map<String, serde_json::Value>,
    app_id: i64,
    required_platform: &str,
    expected_bundle_id: Option<&str>,
) -> Option<String> {
    if required_platform == "vision"
        && let Some(style) = cfg
            .get("metricsPlatformDisplayStyle")
            .and_then(serde_json::Value::as_str)
        && style != "vision"
    {
        return None;
    }

    let platforms = cfg.get("appPlatforms")?.as_array()?;
    if !platforms
        .iter()
        .any(|p| p.as_str() == Some(required_platform))
    {
        return None;
    }

    if let Some(expected_bid) = expected_bundle_id.filter(|s| !s.is_empty())
        && let Some(actual_bid) = cfg.get("bundleId").and_then(serde_json::Value::as_str)
        && actual_bid != expected_bid
    {
        return None;
    }

    let buy_params = cfg.get("buyParams")?.as_str()?;
    let mut matched_adam_id = false;
    let mut ext_id: Option<String> = None;
    let app_id_str = app_id.to_string();

    for (k, v) in url::form_urlencoded::parse(buy_params.as_bytes()) {
        if k == "salableAdamId" && v == app_id_str {
            matched_adam_id = true;
        } else if k == "appExtVrsId" && !v.is_empty() && v != "0" {
            ext_id = Some(v.into_owned());
        }
    }

    if matched_adam_id { ext_id } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_search_query_params_for_all_platforms() {
        let iphone = build_itunes_search_query_params("YouTube", "US", Platform::IPhone, 10);
        assert!(iphone.contains(&("entity", "software".into())));

        let ipad = build_itunes_search_query_params("Procreate", "US", Platform::IPad, 10);
        assert!(ipad.contains(&("entity", "iPadSoftware".into())));

        let tv = build_itunes_search_query_params("Infuse", "US", Platform::AppleTV, 10);
        assert!(tv.contains(&("entity", "software,tvSoftware".into())));
        assert!(tv.contains(&("limit", "30".into())));

        let mac = build_itunes_search_query_params("Xcode", "US", Platform::MacOS, 10);
        assert!(mac.contains(&("entity", "macSoftware".into())));

        let vision = build_itunes_search_query_params("Dinosaurs", "US", Platform::VisionOS, 10);
        assert!(vision.contains(&("entity", "software,xrosSoftware".into())));
    }

    #[test]
    fn appletv_filter_excludes_ios_only_items_and_retains_tvos_items() {
        let ios_only = App {
            id: 1,
            bundle_id: "com.example.iosonly".into(),
            name: "iOS Only".into(),
            version: Some("1.0".into()),
            price: 0.0,
            extra: HashMap::from([(
                "supportedDevices".into(),
                serde_json::json!(["iPhone16-iPhone16", "iPadAir-iPadAir"]),
            )]),
        };
        let tv_supported = App {
            id: 2,
            bundle_id: "com.example.tvapp".into(),
            name: "TV App".into(),
            version: Some("2.0".into()),
            price: 0.0,
            extra: HashMap::from([(
                "supportedDevices".into(),
                serde_json::json!(["iPhone16-iPhone16", "AppleTV4KSecondGen-AppleTV4KSecondGen"]),
            )]),
        };

        let no_device_list = App {
            id: 3,
            bundle_id: "com.example.unknown".into(),
            name: "No Device List".into(),
            version: Some("1.0".into()),
            price: 0.0,
            extra: HashMap::new(),
        };

        let filtered = filter_and_rank_results(
            vec![ios_only, tv_supported, no_device_list],
            Platform::AppleTV,
            10,
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, 2);
    }

    #[test]
    fn extracts_vision_and_mac_external_version_ids_from_serialized_server_data() {
        let html = br#"<html><head><script type="application/json" id="serialized-server-data">
        {"data":[{"data":{"shelves":[{"items":[
            {"$kind":"AppSearchResult","lockup":{"adamId":"6451026544","bundleId":"com.apple.encounterdinosaurs","title":"Encounter Dinosaurs"},
             "action":{"purchaseConfiguration":{"metricsPlatformDisplayStyle":"vision","appPlatforms":["vision"],"buyParams":"productType=C&price=0&salableAdamId=6451026544&appExtVrsId=870219195"}}}
        ]}]}}]}
        </script></head></html>"#;

        let parsed = parse_vision_storefront_search(html, 10).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, 6451026544);
        assert_eq!(parsed[0].bundle_id, "com.apple.encounterdinosaurs");
        // An unhydrated stub must never read as a free app.
        assert_eq!(parsed[0].price, UNKNOWN_PRICE);
        assert_eq!(parsed[0].price_label(), "?");

        let json: serde_json::Value =
            serde_json::from_slice(extract_serialized_server_data(html).unwrap()).unwrap();
        assert_eq!(
            find_storefront_external_version_id(&json, 6451026544, "vision", None).as_deref(),
            Some("870219195")
        );
    }
}
