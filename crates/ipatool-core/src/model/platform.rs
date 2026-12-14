use serde::{Deserialize, Serialize};

/// Deliverable archive format produced by an App Store download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum PackageFormat {
    /// ZIP-structured `.ipa` bundle (iPhone, iPad, tvOS, visionOS) with `iTunesMetadata.plist`
    /// and `SC_Info/*.sinf` FairPlay metadata.
    #[default]
    #[serde(rename = "ipa")]
    Ipa,
    /// Raw macOS installer package (`.pkg` / XAR) written directly to disk without IPA ZIP patching.
    #[serde(rename = "pkg")]
    Pkg,
}

impl PackageFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Ipa => "ipa",
            Self::Pkg => "pkg",
        }
    }

    pub const fn requires_ipa_patching(self) -> bool {
        match self {
            Self::Ipa => true,
            Self::Pkg => false,
        }
    }
}

/// Supported Apple App Store software platforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Platform {
    #[default]
    #[serde(rename = "iphone")]
    IPhone,
    #[serde(rename = "ipad")]
    IPad,
    #[serde(rename = "appletv", alias = "tvos")]
    AppleTV,
    #[serde(rename = "macos", alias = "mac")]
    MacOS,
    #[serde(rename = "visionos", alias = "vision", alias = "xros")]
    VisionOS,
}

impl Platform {
    pub const ALL: [Self; 5] = [
        Self::IPhone,
        Self::IPad,
        Self::AppleTV,
        Self::MacOS,
        Self::VisionOS,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IPhone => "iphone",
            Self::IPad => "ipad",
            Self::AppleTV => "appletv",
            Self::MacOS => "macos",
            Self::VisionOS => "visionos",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::IPhone => "iPhone",
            Self::IPad => "iPad",
            Self::AppleTV => "tvOS",
            Self::MacOS => "macOS",
            Self::VisionOS => "visionOS",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::IPhone => Self::IPad,
            Self::IPad => Self::AppleTV,
            Self::AppleTV => Self::MacOS,
            Self::MacOS => Self::VisionOS,
            Self::VisionOS => Self::IPhone,
        }
    }

    /// `entity` query value for `https://itunes.apple.com/lookup`.
    pub const fn lookup_entity(self) -> &'static str {
        match self {
            Self::IPhone => "software",
            Self::IPad => "iPadSoftware",
            Self::AppleTV => "tvSoftware",
            Self::MacOS => "macSoftware",
            Self::VisionOS => "xrosSoftware",
        }
    }

    /// Canonical `CFBundleSupportedPlatforms` identifier inside `Info.plist` when distinct
    /// from standard `iPhoneOS` slices.
    pub const fn bundle_platform_name(self) -> Option<&'static str> {
        match self {
            Self::IPhone | Self::IPad => None,
            Self::AppleTV => Some("AppleTVOS"),
            Self::MacOS => Some("MacOSX"),
            Self::VisionOS => Some("XROS"),
        }
    }

    /// Default deliverable package format for this platform.
    pub const fn package_format(self) -> PackageFormat {
        match self {
            Self::IPhone | Self::IPad | Self::AppleTV | Self::VisionOS => PackageFormat::Ipa,
            Self::MacOS => PackageFormat::Pkg,
        }
    }

    /// Default filename extension (`"ipa"` or `"pkg"`).
    pub const fn package_extension(self) -> &'static str {
        self.package_format().extension()
    }

    /// Whether the downloaded artifact can be installed directly onto an iPhone/iPad via
    /// `itms-services://` OTA or local TrollStore loopback.
    pub const fn supports_ios_ota_install(self) -> bool {
        match self {
            Self::IPhone | Self::IPad => true,
            Self::AppleTV | Self::MacOS | Self::VisionOS => false,
        }
    }

    /// Whether an unpinned commerce download request must pre-resolve a platform-specific
    /// `externalVersionId` so universal App Store listings do not default to the iOS slice.
    pub const fn requires_pinned_version_lookup(self) -> bool {
        match self {
            Self::IPhone | Self::IPad => false,
            Self::AppleTV | Self::MacOS | Self::VisionOS => true,
        }
    }

    /// Infers the target [`Platform`] from an IPA's `Info.plist` dictionary when platform
    /// keys (`CFBundleSupportedPlatforms`, `DTPlatformName`, or `UIDeviceFamily`) are present.
    pub fn detect_from_info_plist(info: &plist::Dictionary) -> Option<Self> {
        if let Some(platforms) = info
            .get("CFBundleSupportedPlatforms")
            .and_then(plist::Value::as_array)
        {
            for entry in platforms.iter().filter_map(plist::Value::as_string) {
                let normalized = entry.trim();
                if normalized.eq_ignore_ascii_case("AppleTVOS")
                    || normalized.eq_ignore_ascii_case("AppleTVSimulator")
                {
                    return Some(Self::AppleTV);
                }
                if normalized.eq_ignore_ascii_case("XROS")
                    || normalized.eq_ignore_ascii_case("XRSimulator")
                    || normalized.eq_ignore_ascii_case("visionOS")
                {
                    return Some(Self::VisionOS);
                }
                if normalized.eq_ignore_ascii_case("MacOSX") {
                    return Some(Self::MacOS);
                }
            }
        }

        if let Some(dt_platform) = info
            .get("DTPlatformName")
            .and_then(plist::Value::as_string)
            .map(str::trim)
        {
            if dt_platform.eq_ignore_ascii_case("appletvos") {
                return Some(Self::AppleTV);
            }
            if dt_platform.eq_ignore_ascii_case("xros")
                || dt_platform.eq_ignore_ascii_case("visionos")
            {
                return Some(Self::VisionOS);
            }
            if dt_platform.eq_ignore_ascii_case("macosx") {
                return Some(Self::MacOS);
            }
            if dt_platform.eq_ignore_ascii_case("iphoneos") {
                return Some(Self::infer_ios_family(info));
            }
        }

        if let Some(families) = read_device_families(info) {
            if families.contains(&3) && !families.contains(&1) && !families.contains(&2) {
                return Some(Self::AppleTV);
            }
            if families.contains(&7) && !families.contains(&1) && !families.contains(&2) {
                return Some(Self::VisionOS);
            }
            if families.contains(&2) && !families.contains(&1) {
                return Some(Self::IPad);
            }
            if families.contains(&1) {
                return Some(Self::IPhone);
            }
        }

        if info.contains_key("CFBundleSupportedPlatforms") {
            return Some(Self::infer_ios_family(info));
        }

        None
    }

    fn infer_ios_family(info: &plist::Dictionary) -> Self {
        if let Some(families) = read_device_families(info)
            && families.contains(&2)
            && !families.contains(&1)
        {
            return Self::IPad;
        }
        Self::IPhone
    }

    /// Validates that an IPA's `Info.plist` matches the requested platform slice.
    ///
    /// Specifically guards `Platform::AppleTV` against mistakenly accepting an `iPhoneOS`
    /// slice when downloading a universal iOS + tvOS app. An `Info.plist` without any platform
    /// key only passes for iPhone/iPad, whose earliest (2008–2010) builds predate those keys.
    pub fn matches_info_plist_slice(self, info: &plist::Dictionary) -> bool {
        let Some(detected) = Self::detect_from_info_plist(info) else {
            return matches!(self, Self::IPhone | Self::IPad);
        };

        match self {
            Self::AppleTV => detected == Self::AppleTV,
            Self::MacOS => detected == Self::MacOS,
            // visionOS runs both native `XROS` builds and compatible iPad/iPhone builds.
            Self::VisionOS => matches!(detected, Self::VisionOS | Self::IPad | Self::IPhone),
            Self::IPhone | Self::IPad => matches!(detected, Self::IPhone | Self::IPad),
        }
    }
}

fn read_device_families(info: &plist::Dictionary) -> Option<Vec<i64>> {
    let arr = info.get("UIDeviceFamily")?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for val in arr {
        match val {
            plist::Value::Integer(n) => {
                if let Some(i) = n.as_signed() {
                    out.push(i);
                }
            }
            plist::Value::String(s) => {
                if let Ok(i) = s.trim().parse::<i64>() {
                    out.push(i);
                }
            }
            _ => {}
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

impl std::fmt::Display for Platform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Platform {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "iphone" | "ios" => Ok(Self::IPhone),
            "ipad" | "ipados" => Ok(Self::IPad),
            "appletv" | "apple_tv" | "apple-tv" | "tvos" | "tv" => Ok(Self::AppleTV),
            "macos" | "mac" | "osx" | "mac_os" | "mac-os" => Ok(Self::MacOS),
            "visionos" | "vision" | "visionpro" | "vision_pro" | "vision-pro" | "xros" | "xr"
            | "realitydevice" => Ok(Self::VisionOS),
            other => Err(format!(
                "unknown platform '{other}' (expected one of: iphone, ipad, appletv/tvos, macos/mac, visionos/vision)"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_platforms_and_aliases() {
        for alias in ["iphone", "iPhone", "ios", "iOS"] {
            assert_eq!(alias.parse::<Platform>().unwrap(), Platform::IPhone);
        }
        for alias in ["ipad", "iPad", "ipados", "iPadOS"] {
            assert_eq!(alias.parse::<Platform>().unwrap(), Platform::IPad);
        }
        for alias in ["appletv", "apple_tv", "apple-tv", "tvos", "tvOS", "tv"] {
            assert_eq!(alias.parse::<Platform>().unwrap(), Platform::AppleTV);
        }
        for alias in ["macos", "macOS", "mac", "osx", "mac-os", "mac_os"] {
            assert_eq!(alias.parse::<Platform>().unwrap(), Platform::MacOS);
        }
        for alias in [
            "visionos",
            "visionOS",
            "vision",
            "visionpro",
            "vision-pro",
            "xros",
            "xrOS",
            "realitydevice",
        ] {
            assert_eq!(alias.parse::<Platform>().unwrap(), Platform::VisionOS);
        }
        assert!("watch".parse::<Platform>().is_err());
    }

    #[test]
    fn entities_extensions_and_cycling_cover_all_five_platforms() {
        let mut cur = Platform::IPhone;
        let mut visited = Vec::new();
        for _ in 0..Platform::ALL.len() {
            visited.push(cur);
            cur = cur.next();
        }
        assert_eq!(visited, Platform::ALL);
        assert_eq!(cur, Platform::IPhone);

        assert_eq!(Platform::IPhone.lookup_entity(), "software");
        assert_eq!(Platform::IPad.lookup_entity(), "iPadSoftware");
        assert_eq!(Platform::AppleTV.lookup_entity(), "tvSoftware");
        assert_eq!(Platform::MacOS.lookup_entity(), "macSoftware");
        assert_eq!(Platform::VisionOS.lookup_entity(), "xrosSoftware");

        assert_eq!(Platform::MacOS.package_format(), PackageFormat::Pkg);
        assert_eq!(Platform::MacOS.package_extension(), "pkg");
        assert_eq!(Platform::VisionOS.package_format(), PackageFormat::Ipa);
        assert_eq!(Platform::AppleTV.package_extension(), "ipa");

        assert!(Platform::IPhone.supports_ios_ota_install());
        assert!(Platform::IPad.supports_ios_ota_install());
        assert!(!Platform::AppleTV.supports_ios_ota_install());
        assert!(!Platform::MacOS.supports_ios_ota_install());
        assert!(!Platform::VisionOS.supports_ios_ota_install());
    }

    #[test]
    fn appletv_slice_validation_rejects_ios_slice_and_accepts_tvos_slice() {
        let mut ios_info = plist::Dictionary::new();
        ios_info.insert(
            "CFBundleSupportedPlatforms".into(),
            plist::Value::Array(vec![plist::Value::String("iPhoneOS".into())]),
        );
        ios_info.insert(
            "DTPlatformName".into(),
            plist::Value::String("iphoneos".into()),
        );

        assert!(!Platform::AppleTV.matches_info_plist_slice(&ios_info));
        assert!(Platform::IPhone.matches_info_plist_slice(&ios_info));

        let mut tv_info = plist::Dictionary::new();
        tv_info.insert(
            "CFBundleSupportedPlatforms".into(),
            plist::Value::Array(vec![plist::Value::String("AppleTVOS".into())]),
        );
        tv_info.insert(
            "DTPlatformName".into(),
            plist::Value::String("appletvos".into()),
        );

        assert!(Platform::AppleTV.matches_info_plist_slice(&tv_info));
        assert!(!Platform::IPhone.matches_info_plist_slice(&tv_info));

        let mut vision_info = plist::Dictionary::new();
        vision_info.insert(
            "CFBundleSupportedPlatforms".into(),
            plist::Value::Array(vec![plist::Value::String("XROS".into())]),
        );
        assert_eq!(
            Platform::detect_from_info_plist(&vision_info),
            Some(Platform::VisionOS)
        );
        assert!(Platform::VisionOS.matches_info_plist_slice(&vision_info));

        // No platform key at all: only a legacy iPhone/iPad build can be that old.
        let mut legacy_info = plist::Dictionary::new();
        legacy_info.insert(
            "CFBundleIdentifier".into(),
            plist::Value::String("com.example.legacy".into()),
        );
        assert_eq!(Platform::detect_from_info_plist(&legacy_info), None);
        assert!(Platform::IPhone.matches_info_plist_slice(&legacy_info));
        assert!(Platform::IPad.matches_info_plist_slice(&legacy_info));
        assert!(!Platform::AppleTV.matches_info_plist_slice(&legacy_info));
        assert!(!Platform::MacOS.matches_info_plist_slice(&legacy_info));
    }
}
