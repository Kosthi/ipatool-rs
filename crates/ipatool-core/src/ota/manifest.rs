use crate::error::IpaError;
use crate::ipa::info::IpaMetadata;

pub fn build_manifest_plist(ipa_https_url: &str, meta: &IpaMetadata) -> Result<Vec<u8>, IpaError> {
    let mut asset = plist::Dictionary::new();
    asset.insert(
        "kind".into(),
        plist::Value::String("software-package".into()),
    );
    asset.insert("url".into(), plist::Value::String(ipa_https_url.into()));

    let mut metadata = plist::Dictionary::new();
    metadata.insert(
        "bundle-identifier".into(),
        plist::Value::String(meta.bundle_id.clone()),
    );
    metadata.insert(
        "bundle-version".into(),
        plist::Value::String(meta.bundle_version.clone()),
    );
    metadata.insert("kind".into(), plist::Value::String("software".into()));
    metadata.insert(
        "title".into(),
        plist::Value::String(meta.display_name.clone()),
    );

    let mut item = plist::Dictionary::new();
    item.insert(
        "assets".into(),
        plist::Value::Array(vec![plist::Value::Dictionary(asset)]),
    );
    item.insert("metadata".into(), plist::Value::Dictionary(metadata));

    let mut root = plist::Dictionary::new();
    root.insert(
        "items".into(),
        plist::Value::Array(vec![plist::Value::Dictionary(item)]),
    );

    let mut xml = Vec::new();
    plist::to_writer_xml(&mut xml, &plist::Value::Dictionary(root))
        .map_err(|e| IpaError::Other(format!("failed to serialize manifest.plist: {e}")))?;
    Ok(xml)
}

pub fn build_itms_services_url(manifest_https_url: &str) -> String {
    format!(
        "itms-services://?action=download-manifest&url={}",
        encode_uri_component(manifest_https_url)
    )
}

pub fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_manifest_plist_and_itms_url() {
        let meta = IpaMetadata {
            display_name: "Test & Demo <App>".into(),
            bundle_id: "com.example.demo".into(),
            bundle_version: "1.2.3".into(),
            build_version: Some("123".into()),
            file_size: 1024,
            apple_id: None,
            external_version_id: None,
            has_sinf: true,
            platform: None,
        };

        let ipa_url = "https://192.168.1.23:8443/k9x2m4/app.ipa";
        let xml = build_manifest_plist(ipa_url, &meta).unwrap();
        let parsed: plist::Dictionary = plist::from_bytes(&xml).unwrap();

        let items = parsed.get("items").and_then(|v| v.as_array()).unwrap();
        assert_eq!(items.len(), 1);
        let item = items[0].as_dictionary().unwrap();
        let assets = item.get("assets").and_then(|v| v.as_array()).unwrap();
        assert_eq!(
            assets[0]
                .as_dictionary()
                .unwrap()
                .get("url")
                .and_then(|v| v.as_string()),
            Some(ipa_url)
        );
        let md = item
            .get("metadata")
            .and_then(|v| v.as_dictionary())
            .unwrap();
        assert_eq!(
            md.get("bundle-identifier").and_then(|v| v.as_string()),
            Some("com.example.demo")
        );
        assert_eq!(
            md.get("title").and_then(|v| v.as_string()),
            Some("Test & Demo <App>")
        );

        let itms = build_itms_services_url("https://192.168.1.23:8443/k9x2m4/manifest.plist");
        assert_eq!(
            itms,
            "itms-services://?action=download-manifest&url=https%3A%2F%2F192.168.1.23%3A8443%2Fk9x2m4%2Fmanifest.plist"
        );
    }
}
