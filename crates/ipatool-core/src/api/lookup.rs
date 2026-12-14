use crate::client::AppleClient;
use crate::error::ClientError;
use crate::model::app::{App, SearchResponse};
use crate::model::platform::Platform;

const LOOKUP_URL: &str = "https://itunes.apple.com/lookup";

pub(crate) fn build_lookup_query_params<'a>(
    bundle_id: &'a str,
    country: &'a str,
    platform: Platform,
) -> [(&'static str, &'a str); 5] {
    [
        ("bundleId", bundle_id),
        ("country", country),
        ("media", "software"),
        ("entity", platform.lookup_entity()),
        ("limit", "1"),
    ]
}

pub async fn lookup(
    client: &AppleClient,
    bundle_id: &str,
    country: &str,
    platform: Platform,
) -> Result<Option<App>, ClientError> {
    let params = build_lookup_query_params(bundle_id, country, platform);
    let resp = client.http().get(LOOKUP_URL).query(&params).send().await?;

    let body = resp.text().await?;
    let search_resp: SearchResponse =
        serde_json::from_str(&body).map_err(|e| ClientError::UnexpectedResponse(e.to_string()))?;

    Ok(search_resp.results.into_iter().next())
}

pub async fn lookup_by_ids(
    client: &AppleClient,
    ids: &[i64],
    country: &str,
    platform: Platform,
) -> Result<Vec<App>, ClientError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let joined = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");

    let resp = client
        .http()
        .get(LOOKUP_URL)
        .query(&[
            ("id", joined.as_str()),
            ("country", country),
            ("media", "software"),
            ("entity", platform.lookup_entity()),
        ])
        .send()
        .await?;

    let body = resp.text().await?;
    let search_resp: SearchResponse =
        serde_json::from_str(&body).map_err(|e| ClientError::UnexpectedResponse(e.to_string()))?;

    Ok(search_resp.results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_platform_specific_lookup_queries() {
        for (platform, expected_entity) in [
            (Platform::IPhone, "software"),
            (Platform::IPad, "iPadSoftware"),
            (Platform::AppleTV, "tvSoftware"),
            (Platform::MacOS, "macSoftware"),
            (Platform::VisionOS, "xrosSoftware"),
        ] {
            let params = build_lookup_query_params("com.example.app", "US", platform);
            assert!(params.contains(&("entity", expected_entity)));
            assert!(params.contains(&("media", "software")));
            assert!(params.contains(&("bundleId", "com.example.app")));
            assert!(params.contains(&("country", "US")));
        }
    }
}
