use std::sync::Arc;

use ipatool_core::api::purchases::PurchasedApp;
use ipatool_core::model::app::App;
use ipatool_core::model::storefront::country_code_from_store_front;
use ipatool_core::model::{AccountSummary, PackageFormat, Platform};
use ipatool_core::ota::{OtaEvent, OtaServer, OtaSessionInfo};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Target Apple App Store software platform exposed across FFI.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, uniffi::Enum,
)]
#[serde(rename_all = "lowercase")]
pub enum FfiPlatform {
    #[default]
    Iphone,
    Ipad,
    Appletv,
    Macos,
    Visionos,
}

impl From<Platform> for FfiPlatform {
    fn from(value: Platform) -> Self {
        match value {
            Platform::IPhone => Self::Iphone,
            Platform::IPad => Self::Ipad,
            Platform::AppleTV => Self::Appletv,
            Platform::MacOS => Self::Macos,
            Platform::VisionOS => Self::Visionos,
        }
    }
}

impl From<FfiPlatform> for Platform {
    fn from(value: FfiPlatform) -> Self {
        match value {
            FfiPlatform::Iphone => Self::IPhone,
            FfiPlatform::Ipad => Self::IPad,
            FfiPlatform::Appletv => Self::AppleTV,
            FfiPlatform::Macos => Self::MacOS,
            FfiPlatform::Visionos => Self::VisionOS,
        }
    }
}

/// Deliverable archive container format (`.ipa` ZIP vs `.pkg` macOS installer).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, uniffi::Enum,
)]
#[serde(rename_all = "lowercase")]
pub enum FfiPackageFormat {
    #[default]
    Ipa,
    Pkg,
}

impl From<PackageFormat> for FfiPackageFormat {
    fn from(value: PackageFormat) -> Self {
        match value {
            PackageFormat::Ipa => Self::Ipa,
            PackageFormat::Pkg => Self::Pkg,
        }
    }
}

impl From<FfiPackageFormat> for PackageFormat {
    fn from(value: FfiPackageFormat) -> Self {
        match value {
            FfiPackageFormat::Ipa => Self::Ipa,
            FfiPackageFormat::Pkg => Self::Pkg,
        }
    }
}

/// Signed-in Apple Account summary (never exposes raw password or token to UI).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAccountInfo {
    pub id: String,
    pub alias: Option<String>,
    pub email: String,
    pub name: String,
    pub directory_services_id: String,
    pub store_front: String,
    pub country_code: String,
    pub pod: Option<String>,
    pub active: bool,
}

impl From<&AccountSummary> for FfiAccountInfo {
    fn from(summary: &AccountSummary) -> Self {
        let country_code = summary
            .country_code
            .clone()
            .or_else(|| country_code_from_store_front(&summary.store_front).map(String::from))
            .unwrap_or_else(|| "US".to_string());
        let display_name = if summary.name.trim().is_empty() {
            summary.email.clone()
        } else {
            summary.name.clone()
        };
        Self {
            id: summary.id.as_str().to_string(),
            alias: summary.alias.clone(),
            email: summary.email.clone(),
            name: display_name,
            directory_services_id: summary.directory_services_id.clone(),
            store_front: summary.store_front.clone(),
            country_code,
            pod: summary.pod.clone(),
            active: summary.active,
        }
    }
}

/// Supported App Store country storefront entry.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiStorefront {
    pub country_code: String,
    pub store_front_id: String,
}

/// App Store search / lookup result enriched with artwork & metadata for mobile UI.
/// `price` is in `currency` (an ISO 4217 code such as `USD`) and negative when unknown.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiApp {
    pub id: i64,
    pub bundle_id: String,
    pub name: String,
    pub version: Option<String>,
    pub price: f64,
    pub currency: Option<String>,
    pub formatted_price: Option<String>,
    pub seller_name: Option<String>,
    pub artwork_url: Option<String>,
    pub description: Option<String>,
    pub release_notes: Option<String>,
    pub file_size_bytes: Option<u64>,
    pub minimum_os_version: Option<String>,
    pub primary_genre: Option<String>,
    pub average_rating: Option<f64>,
    pub current_version_release_date: Option<String>,
    pub platform: FfiPlatform,
}

impl FfiApp {
    pub fn from_core(app: App, platform: Platform) -> Self {
        let str_field = |keys: &[&str]| -> Option<String> {
            keys.iter().find_map(|k| {
                app.extra
                    .get(*k)
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
            })
        };

        let file_size_bytes = app.extra.get("fileSizeBytes").and_then(|v| match v {
            serde_json::Value::String(s) => s.trim().parse::<u64>().ok(),
            serde_json::Value::Number(n) => n.as_u64(),
            _ => None,
        });

        let average_rating = app
            .extra
            .get("averageUserRating")
            .and_then(serde_json::Value::as_f64);

        Self {
            id: app.id,
            bundle_id: app.bundle_id,
            name: app.name,
            version: app.version,
            price: app.price,
            currency: str_field(&["currency"]),
            formatted_price: str_field(&["formattedPrice"]),
            seller_name: str_field(&["artistName", "sellerName"]),
            artwork_url: str_field(&["artworkUrl512", "artworkUrl100", "artworkUrl60"]),
            description: str_field(&["description"]),
            release_notes: str_field(&["releaseNotes"]),
            file_size_bytes,
            minimum_os_version: str_field(&["minimumOsVersion"]),
            primary_genre: str_field(&["primaryGenreName"]),
            average_rating,
            current_version_release_date: str_field(&["currentVersionReleaseDate"]),
            platform: FfiPlatform::from(platform),
        }
    }
}

impl From<App> for FfiApp {
    fn from(app: App) -> Self {
        Self::from_core(app, Platform::IPhone)
    }
}

/// Application owned by the signed-in Apple Account (including delisted apps),
/// returned by Apple's purchase-history DAAP database.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiPurchasedApp {
    pub id: i64,
    pub bundle_id: String,
    pub name: String,
    pub version: Option<String>,
    pub artwork_url: Option<String>,
    pub purchase_date: Option<String>,
    pub purchase_date_unix: Option<i64>,
    pub platforms: Vec<FfiPlatform>,
    pub default_platform: FfiPlatform,
}

impl From<PurchasedApp> for FfiPurchasedApp {
    fn from(app: PurchasedApp) -> Self {
        let default_platform = FfiPlatform::from(app.default_platform());
        let platforms = app.platforms.into_iter().map(FfiPlatform::from).collect();
        Self {
            id: app.id,
            bundle_id: app.bundle_id,
            name: app.name,
            version: app.version,
            artwork_url: app.artwork_url,
            purchase_date: app.purchase_date,
            purchase_date_unix: app.purchase_date_unix,
            platforms,
            default_platform,
        }
    }
}

/// Historical version entry for an App Store application.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiVersionEntry {
    pub external_version_id: String,
    pub display_version: Option<String>,
    pub is_latest: bool,
}

/// Complete historical version list returned by Apple's download catalog.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiVersionList {
    pub app_id: i64,
    pub latest_external_version_id: Option<String>,
    pub versions: Vec<FfiVersionEntry>,
}

/// Detailed version string and release date resolved via HTTP Range partial-ZIP inspection
/// (or commerce metadata for macOS `.pkg` archives).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiVersionMetadata {
    pub external_version_id: String,
    pub bundle_short_version: Option<String>,
    pub bundle_version: Option<String>,
    pub release_date: Option<String>,
}

/// Stages emitted during `download_ipa`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiDownloadStage {
    Preparing,
    PurchasingLicense,
    /// The package is resolved, before any byte is written: `partial_path` is the staging file
    /// to pass to `discard_partial_path`, and `external_version_id` pins the build on resume.
    Resolved {
        external_version_id: Option<String>,
        partial_path: String,
    },
    Downloading {
        received_bytes: u64,
        total_bytes: Option<u64>,
        bytes_per_sec: u64,
    },
    Retrying {
        attempt: u32,
        max_retries: u32,
        received_bytes: u64,
        total_bytes: Option<u64>,
        reason: String,
    },
    Patching,
    Decrypting {
        processed_bytes: u64,
        total_bytes: u64,
    },
    Completed,
}

/// Callback implemented in Swift to receive live download progress updates.
#[uniffi::export(with_foreign)]
pub trait FfiDownloadProgressCallback: Send + Sync {
    fn on_progress(&self, stage: FfiDownloadStage);
}

/// Thread-safe cancellation token allowing Swift UI to abort an in-flight download.
#[derive(uniffi::Object)]
pub struct FfiCancelToken {
    inner: CancellationToken,
}

#[uniffi::export]
impl FfiCancelToken {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: CancellationToken::new(),
        })
    }

    pub fn cancel(&self) {
        self.inner.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
}

impl FfiCancelToken {
    pub(crate) fn token(&self) -> CancellationToken {
        self.inner.clone()
    }
}

const fn default_supports_ios_install() -> bool {
    true
}

/// Persisted record for a locally downloaded `.ipa` or macOS `.pkg` package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct FfiDownloadedIpa {
    pub id: String,
    pub app_id: i64,
    pub display_name: String,
    pub bundle_id: String,
    pub version: String,
    pub build_version: Option<String>,
    pub external_version_id: Option<String>,
    pub artwork_url: Option<String>,
    pub apple_id: Option<String>,
    pub file_path: String,
    pub file_size: u64,
    pub downloaded_at_unix: i64,
    pub has_sinf: bool,
    #[serde(default)]
    pub platform: FfiPlatform,
    #[serde(default)]
    pub package_format: FfiPackageFormat,
    #[serde(default = "default_supports_ios_install")]
    pub supports_local_ios_install: bool,
}

impl FfiDownloadedIpa {
    pub fn normalize_capabilities(&mut self) {
        if self.file_path.to_ascii_lowercase().ends_with(".pkg")
            || self.id.to_ascii_lowercase().ends_with(".pkg")
        {
            self.package_format = FfiPackageFormat::Pkg;
            self.platform = FfiPlatform::Macos;
        }
        let core_platform = Platform::from(self.platform);
        self.supports_local_ios_install = self.package_format == FfiPackageFormat::Ipa
            && core_platform.supports_ios_ota_install();
    }
}

/// Session endpoints and metadata for a running loopback `OtaServer` (`ipatool.localhost`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiOtaSessionInfo {
    pub port: u16,
    pub token: String,
    pub manifest_url: String,
    pub itms_url: String,
    pub ca_url: String,
    pub ipa_url: String,
    /// Plain HTTP loopback IPA URL (`http://127.0.0.1:{port}/{token}/app.ipa`) for
    /// CA-free installation via TrollStore (`apple-magnifier://install?url=...`).
    pub http_ipa_url: String,
    /// HTTPS probe endpoint (`https://ipatool.localhost:{port}/{token}/ping`) used by iOS
    /// `URLSession` to verify system Root CA trust before launching `itms-services://`.
    pub ping_url: String,
    pub landing_url: String,
    pub ca_fingerprint: String,
    pub display_name: String,
    pub bundle_id: String,
    pub bundle_version: String,
    pub file_size: u64,
}

impl From<&OtaSessionInfo> for FfiOtaSessionInfo {
    fn from(info: &OtaSessionInfo) -> Self {
        let authority = if info.host.contains(':') && !info.host.starts_with('[') {
            format!("[{}]:{}", info.host, info.port)
        } else {
            format!("{}:{}", info.host, info.port)
        };
        let ping_url = format!("https://{authority}/{}/ping", info.token);
        let http_ipa_url = format!("http://127.0.0.1:{}/{}/app.ipa", info.port, info.token);
        Self {
            port: info.port,
            token: info.token.clone(),
            manifest_url: info.manifest_url.clone(),
            itms_url: info.itms_url.clone(),
            ca_url: info.ca_cert_url.clone(),
            ipa_url: info.ipa_url.clone(),
            http_ipa_url,
            ping_url,
            landing_url: info.landing_url.clone(),
            ca_fingerprint: info.ca_fingerprint.clone(),
            display_name: info.metadata.display_name.clone(),
            bundle_id: info.metadata.bundle_id.clone(),
            bundle_version: info.metadata.bundle_version.clone(),
            file_size: info.metadata.file_size,
        }
    }
}

/// Lifecycle & byte-level progress events emitted by the local `OtaServer`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiOtaEvent {
    LandingVisited,
    CaDownloaded,
    HttpsVerified,
    ManifestRequested,
    TransferStarted {
        total_bytes: u64,
    },
    TransferProgress {
        sent_bytes: u64,
        total_bytes: u64,
        bytes_per_sec: u64,
    },
    TransferComplete {
        total_bytes: u64,
    },
}

impl From<OtaEvent> for FfiOtaEvent {
    fn from(ev: OtaEvent) -> Self {
        match ev {
            OtaEvent::LandingVisited => Self::LandingVisited,
            OtaEvent::CaDownloaded => Self::CaDownloaded,
            OtaEvent::HttpsVerified => Self::HttpsVerified,
            OtaEvent::ManifestRequested => Self::ManifestRequested,
            OtaEvent::TransferStarted { total } => Self::TransferStarted { total_bytes: total },
            OtaEvent::TransferProgress {
                sent,
                total,
                bytes_per_sec,
            } => Self::TransferProgress {
                sent_bytes: sent,
                total_bytes: total,
                bytes_per_sec,
            },
            OtaEvent::TransferComplete { total } => Self::TransferComplete { total_bytes: total },
        }
    }
}

/// Callback implemented in Swift to observe `installd` / TrollStore OTA transfer events.
#[uniffi::export(with_foreign)]
pub trait FfiOtaEventCallback: Send + Sync {
    fn on_event(&self, event: FfiOtaEvent);
}

struct OtaHandleSlot {
    server: Arc<OtaServer>,
    token: String,
    route_id: u64,
    shared_server: Arc<Mutex<Option<Arc<OtaServer>>>>,
}

/// Handle controlling one registered IPA route on the shared loopback `OtaServer`.
#[derive(uniffi::Object)]
pub struct FfiOtaServerHandle {
    info: FfiOtaSessionInfo,
    slot: Mutex<Option<OtaHandleSlot>>,
}

impl FfiOtaServerHandle {
    pub(crate) fn new(
        server: Arc<OtaServer>,
        info: &OtaSessionInfo,
        route_id: u64,
        shared_server: Arc<Mutex<Option<Arc<OtaServer>>>>,
    ) -> Arc<Self> {
        let ffi_info = FfiOtaSessionInfo::from(info);
        Arc::new(Self {
            slot: Mutex::new(Some(OtaHandleSlot {
                server,
                token: ffi_info.token.clone(),
                route_id,
                shared_server,
            })),
            info: ffi_info,
        })
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl FfiOtaServerHandle {
    pub fn info(&self) -> FfiOtaSessionInfo {
        self.info.clone()
    }

    /// Unregisters this IPA route immediately without interrupting other concurrent OTA sessions;
    /// gracefully shuts down the shared loopback listener once the last route is removed.
    pub async fn shutdown(&self) {
        let taken = self.slot.lock().await.take();
        if let Some(slot) = taken {
            let _ = crate::run_on_tokio(async move {
                let server_to_stop = {
                    let mut shared = slot.shared_server.lock().await;
                    let has_remaining = slot.server.unregister_route(&slot.token, slot.route_id);
                    if !has_remaining {
                        if shared
                            .as_ref()
                            .is_some_and(|cur| Arc::ptr_eq(cur, &slot.server))
                        {
                            *shared = None;
                        }
                        Some(slot.server)
                    } else {
                        None
                    }
                };
                if let Some(srv) = server_to_stop {
                    srv.shutdown();
                    srv.stopped().await;
                }
                Ok(())
            })
            .await;
        }
    }
}
