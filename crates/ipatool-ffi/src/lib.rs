pub mod error;
mod records;
pub mod types;

use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use ipatool_core::api;
use ipatool_core::api::bag::BagConfig;
use ipatool_core::api::download::{
    DownloadRetryPolicy, DownloadStreamEvent, DownloadTransferError, download_file_resumable,
};
use ipatool_core::client::AppleClient;
use ipatool_core::credential;
use ipatool_core::error::{ClientError, StoreError};
use ipatool_core::fs_util;
use ipatool_core::guid::{MachineIdentity, generate_machine_identity_in};
use ipatool_core::ipa::info::inspect_ipa;
use ipatool_core::ipa::patch::finalize_downloaded_package;
use ipatool_core::model::storefront::{STOREFRONTS, country_code_from_store_front};
use ipatool_core::model::{Account, PackageFormat, Platform};
use ipatool_core::ota::{OtaCa, OtaServer, OtaServerConfig};
use ipatool_core::sap::{self, ActionSigner};

pub use error::FfiError;
use records::{DownloadRegistry, now_unix};
pub use types::{
    FfiAccountInfo, FfiApp, FfiCancelToken, FfiDownloadProgressCallback, FfiDownloadStage,
    FfiDownloadedIpa, FfiOtaEvent, FfiOtaEventCallback, FfiOtaServerHandle, FfiOtaSessionInfo,
    FfiPackageFormat, FfiPlatform, FfiStorefront, FfiVersionEntry, FfiVersionList,
    FfiVersionMetadata,
};

uniffi::setup_scaffolding!();

const PENDING_SAP_TTL: Duration = Duration::from_secs(300);
const DOWNLOAD_PROGRESS_INTERVAL: Duration = Duration::from_millis(80);
const MAX_COMMERCE_RETRIES: u32 = 3;

fn tokio_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("ipatool-ffi-worker")
            .enable_all()
            .build()
            .expect("initialize ipatool-ffi Tokio runtime")
    })
}

pub(crate) async fn run_on_tokio<F, T>(fut: F) -> Result<T, FfiError>
where
    F: std::future::Future<Output = Result<T, FfiError>> + Send + 'static,
    T: Send + 'static,
{
    tokio_runtime()
        .spawn(fut)
        .await
        .map_err(|e| FfiError::Internal {
            message: format!("background task panicked: {e}"),
        })?
}

struct PendingSapSession {
    email: String,
    bag: BagConfig,
    signer: sap::Signer,
    created_at: Instant,
}

/// Primary thread-safe facade exported to Swift via UniFFI.
#[derive(uniffi::Object)]
pub struct IpatoolCore {
    data_dir: PathBuf,
    cache_dir: PathBuf,
    cookie_path: PathBuf,
    ota_ca_dir: PathBuf,
    machine: MachineIdentity,
    client: RwLock<Arc<AppleClient>>,
    account: RwLock<Option<Account>>,
    pending_sap: tokio::sync::Mutex<Option<PendingSapSession>>,
    registry: Mutex<DownloadRegistry>,
}

#[uniffi::export(async_runtime = "tokio")]
impl IpatoolCore {
    /// Creates a new `IpatoolCore` controller using iOS-sandbox-aware defaults
    /// (`Library/Application Support/ipatool` and `Library/Caches/ipatool` on iOS)
    /// or optional directory overrides.
    #[uniffi::constructor]
    pub fn new(
        data_dir_override: Option<String>,
        cache_dir_override: Option<String>,
    ) -> Result<Arc<Self>, FfiError> {
        let data_dir = data_dir_override
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(fs_util::data_dir);
        let cache_dir = cache_dir_override
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(fs_util::cache_dir);

        std::fs::create_dir_all(&data_dir)?;
        std::fs::create_dir_all(&cache_dir)?;

        let cookie_path = data_dir.join("cookies.json");
        let ota_ca_dir = data_dir.join("ota");
        let downloads_dir = data_dir.join("downloads");

        let machine = generate_machine_identity_in(&data_dir)?;
        let client = build_apple_client(&machine, &cookie_path, &cache_dir, &data_dir)?;
        let stored_account = match credential::load_account() {
            Ok(acc) => acc,
            Err(err) => {
                tracing::warn!("failed to load stored account on startup: {err}");
                None
            }
        };
        let registry = DownloadRegistry::new(downloads_dir)?;

        Ok(Arc::new(Self {
            data_dir,
            cache_dir,
            cookie_path,
            ota_ca_dir,
            machine,
            client: RwLock::new(Arc::new(client)),
            account: RwLock::new(stored_account),
            pending_sap: tokio::sync::Mutex::new(None),
            registry: Mutex::new(registry),
        }))
    }

    /// Returns the currently signed-in Apple ID summary, or `nil` if signed out.
    pub fn current_account(&self) -> Option<FfiAccountInfo> {
        self.account
            .read()
            .unwrap()
            .as_ref()
            .map(FfiAccountInfo::from)
    }

    /// Returns the persisted 12-hex-character device GUID bound to SAP/ADI requests.
    pub fn device_guid(&self) -> String {
        self.machine.guid.clone()
    }

    /// Returns all supported App Store country storefronts, sorted by ISO country code.
    pub fn supported_storefronts(&self) -> Vec<FfiStorefront> {
        let mut items: Vec<FfiStorefront> = STOREFRONTS
            .entries()
            .map(|(code, id)| FfiStorefront {
                country_code: (*code).to_string(),
                store_front_id: (*id).to_string(),
            })
            .collect();
        items.sort_by(|a, b| a.country_code.cmp(&b.country_code));
        items
    }

    /// Signs in with an Apple ID and password.
    ///
    /// Supports two-step 2FA: call first with `auth_code = None`; if Apple requires a
    /// verification code, this returns `FfiError::AuthCodeRequired` while caching the
    /// active SAP signing session so the follow-up call with `auth_code = Some(code)`
    /// completes without repeating the SAP setup handshake.
    pub async fn login(
        self: Arc<Self>,
        email: String,
        password: String,
        auth_code: Option<String>,
    ) -> Result<FfiAccountInfo, FfiError> {
        run_on_tokio(async move {
            let clean_email = email.trim().to_string();
            if clean_email.is_empty() || password.is_empty() {
                return Err(FfiError::InvalidCredentials {
                    message: "Apple ID email and password must not be empty".into(),
                });
            }
            let clean_code = auth_code
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty());

            let client = self.client_arc();

            // Reuse a cached SAP session from Step 1 if the user is submitting their 2FA code.
            let cached = {
                let mut guard = self.pending_sap.lock().await;
                match guard.take() {
                    Some(session)
                        if session.email.eq_ignore_ascii_case(&clean_email)
                            && session.created_at.elapsed() < PENDING_SAP_TTL =>
                    {
                        Some(session)
                    }
                    _ => None,
                }
            };

            let (bag, signer) = match cached {
                Some(s) => (s.bag, s.signer),
                None => {
                    let bag = api::bag::fetch_bag(&client).await?;
                    client.set_amd_finish_url(bag.amd_finish_url.clone()).await;
                    let signer =
                        sap::new_default_signer(&client, &bag.sap, client.hardware_id()).await?;
                    (bag, signer)
                }
            };

            let auth_res = api::auth::login(
                &client,
                &clean_email,
                &password,
                clean_code.as_deref(),
                &bag.auth_endpoint,
                Some(&signer as &dyn ActionSigner),
            )
            .await;

            match auth_res {
                Ok(mut account) => {
                    account.password = Some(password);
                    credential::store_account(&account)?;
                    let _ = client.save_cookies(&self.cookie_path);
                    let info = FfiAccountInfo::from(&account);
                    *self.account.write().unwrap() = Some(account);
                    Ok(info)
                }
                Err(ClientError::Store(StoreError::AuthCodeRequired)) if clean_code.is_none() => {
                    *self.pending_sap.lock().await = Some(PendingSapSession {
                        email: clean_email,
                        bag,
                        signer,
                        created_at: Instant::now(),
                    });
                    Err(FfiError::AuthCodeRequired)
                }
                Err(ClientError::Store(StoreError::AuthCodeRequired)) => {
                    Err(FfiError::InvalidCredentials {
                        message: "Apple rejected the password or 2FA verification code".into(),
                    })
                }
                Err(err) => Err(FfiError::from(err)),
            }
        })
        .await
    }

    /// Signs out of the current Apple ID, clearing Keychain credentials and session cookies.
    pub fn logout(&self) -> Result<(), FfiError> {
        credential::delete_account()?;
        match std::fs::remove_file(&self.cookie_path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(FfiError::Io {
                    message: e.to_string(),
                });
            }
        }
        *self.account.write().unwrap() = None;
        let fresh_client = build_apple_client(
            &self.machine,
            &self.cookie_path,
            &self.cache_dir,
            &self.data_dir,
        )?;
        *self.client.write().unwrap() = Arc::new(fresh_client);
        Ok(())
    }

    /// Searches the App Store catalog for `platform` (`iphone`, `ipad`, `appletv`, `macos`, `visionos`)
    /// in the given `country` storefront (e.g. `"US"`, `"CN"`).
    pub async fn search_apps(
        self: Arc<Self>,
        term: String,
        country: String,
        platform: FfiPlatform,
        limit: u32,
    ) -> Result<Vec<FfiApp>, FfiError> {
        run_on_tokio(async move {
            let trimmed = term.trim();
            if trimmed.is_empty() {
                return Ok(Vec::new());
            }
            let core_platform = Platform::from(platform);
            let cc = normalize_country(&country, self.account_country().as_deref());
            let client = self.client_arc();
            let apps =
                api::search::search(&client, trimmed, &cc, core_platform, limit.clamp(1, 200))
                    .await?;
            Ok(apps
                .into_iter()
                .map(|app| FfiApp::from_core(app, core_platform))
                .collect())
        })
        .await
    }

    /// Looks up a single App Store app by bundle identifier for `platform`.
    pub async fn lookup_app(
        self: Arc<Self>,
        bundle_id: String,
        country: String,
        platform: FfiPlatform,
    ) -> Result<Option<FfiApp>, FfiError> {
        run_on_tokio(async move {
            let trimmed = bundle_id.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            let core_platform = Platform::from(platform);
            let cc = normalize_country(&country, self.account_country().as_deref());
            let client = self.client_arc();
            let app = api::lookup::lookup(&client, trimmed, &cc, core_platform).await?;
            Ok(app.map(|a| FfiApp::from_core(a, core_platform)))
        })
        .await
    }

    /// Claims a free App Store license for `app_id` on `platform` under the signed-in account.
    pub async fn purchase_license(
        self: Arc<Self>,
        app_id: i64,
        platform: FfiPlatform,
    ) -> Result<(), FfiError> {
        run_on_tokio(async move {
            let core_platform = Platform::from(platform);
            let client = self.client_arc();
            let mut account = self.require_account()?;
            self.purchase_with_reauth(&client, app_id, core_platform, &mut account)
                .await?;
            let _ = client.save_cookies(&self.cookie_path);
            Ok(())
        })
        .await
    }

    /// Lists available historical external version identifiers for `app_id` on `platform`
    /// (ordered newest-first). When `auto_purchase` is `true`, automatically claims a free
    /// license first if needed.
    pub async fn list_versions(
        self: Arc<Self>,
        app_id: i64,
        platform: FfiPlatform,
        auto_purchase: bool,
    ) -> Result<FfiVersionList, FfiError> {
        run_on_tokio(async move {
            let core_platform = Platform::from(platform);
            let client = self.client_arc();
            let mut account = self.require_account()?;
            let mut purchased = false;

            let output = loop {
                match api::versions::list_versions_for_platform(
                    &client,
                    app_id,
                    &account,
                    core_platform,
                )
                .await
                {
                    Ok(out) => break out,
                    Err(e) if e.is_license_not_found() && auto_purchase && !purchased => {
                        self.purchase_with_reauth(&client, app_id, core_platform, &mut account)
                            .await?;
                        purchased = true;
                    }
                    Err(e) if e.is_token_expired() => {
                        account = self.refresh_session(&client, &account).await?;
                    }
                    Err(e) => return Err(FfiError::from(e)),
                }
            };

            let _ = client.save_cookies(&self.cookie_path);
            let latest_id = output.latest_external_version_id.clone();
            let mut versions: Vec<FfiVersionEntry> = output
                .versions
                .into_iter()
                .rev()
                .map(|v| {
                    let is_latest = latest_id
                        .as_deref()
                        .is_some_and(|lat| lat == v.external_version_id);
                    FfiVersionEntry {
                        external_version_id: v.external_version_id,
                        display_version: v.version_string,
                        is_latest,
                    }
                })
                .collect();

            // If Apple omitted `latest_external_version_id`, mark the newest entry (index 0 after rev).
            if latest_id.is_none()
                && let Some(first) = versions.first_mut()
            {
                first.is_latest = true;
            }

            Ok(FfiVersionList {
                app_id: output.app_id,
                latest_external_version_id: latest_id,
                versions,
            })
        })
        .await
    }

    /// Resolves the human-readable `CFBundleShortVersionString` and release date for a specific
    /// historical `external_version_id` on `platform`.
    pub async fn get_version_metadata(
        self: Arc<Self>,
        app_id: i64,
        external_version_id: String,
        platform: FfiPlatform,
    ) -> Result<FfiVersionMetadata, FfiError> {
        run_on_tokio(async move {
            let core_platform = Platform::from(platform);
            let client = self.client_arc();
            let mut account = self.require_account()?;
            let ext_id = external_version_id.trim().to_string();

            let meta = match api::versions::get_version_metadata_for_platform(
                &client,
                app_id,
                &account,
                &ext_id,
                core_platform,
            )
            .await
            {
                Ok(m) => m,
                Err(e) if e.is_token_expired() => {
                    account = self.refresh_session(&client, &account).await?;
                    api::versions::get_version_metadata_for_platform(
                        &client,
                        app_id,
                        &account,
                        &ext_id,
                        core_platform,
                    )
                    .await?
                }
                Err(e) => return Err(FfiError::from(e)),
            };

            Ok(FfiVersionMetadata {
                external_version_id: ext_id,
                bundle_short_version: meta.bundle_short_version,
                bundle_version: meta.bundle_version,
                release_date: meta.release_date,
            })
        })
        .await
    }

    /// Acquires download info for `platform` (optionally auto-purchasing a free license), streams
    /// the `.ipa` or macOS `.pkg` to a resumable `.partial` file with automatic HTTP `Range`
    /// retries and CDN URL refresh, finalizes in place without a 2x flash copy, and records it.
    ///
    /// On network drop or cancellation, the `.partial` file is preserved on disk so subsequent
    /// calls resume seamlessly from the last flushed byte.
    #[allow(clippy::too_many_arguments)]
    pub async fn download_ipa(
        self: Arc<Self>,
        app_id: i64,
        bundle_id: Option<String>,
        app_name: Option<String>,
        artwork_url: Option<String>,
        external_version_id: Option<String>,
        platform: FfiPlatform,
        auto_purchase: bool,
        progress: Option<Arc<dyn FfiDownloadProgressCallback>>,
        cancel_token: Option<Arc<FfiCancelToken>>,
    ) -> Result<FfiDownloadedIpa, FfiError> {
        run_on_tokio(async move {
            let token = cancel_token.map(|c| c.token()).unwrap_or_default();
            if token.is_cancelled() {
                return Err(FfiError::Cancelled);
            }

            if let Some(cb) = &progress {
                cb.on_progress(FfiDownloadStage::Preparing);
            }

            let core_platform = Platform::from(platform);
            let client = self.client_arc();
            let mut account = self.require_account()?;
            let clean_ver = external_version_id
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());

            let mut purchase_attempted = false;
            let mut download_item = None;
            let mut last_err: Option<FfiError> = None;

            for attempt in 0..MAX_COMMERCE_RETRIES {
                if token.is_cancelled() {
                    return Err(FfiError::Cancelled);
                }

                match api::download::get_download_info_for_platform(
                    &client,
                    app_id,
                    &account,
                    clean_ver.as_deref(),
                    core_platform,
                )
                .await
                {
                    Ok(item) => {
                        download_item = Some(item);
                        break;
                    }
                    Err(e) if e.is_license_not_found() && auto_purchase && !purchase_attempted => {
                        if let Some(cb) = &progress {
                            cb.on_progress(FfiDownloadStage::PurchasingLicense);
                        }
                        self.purchase_with_reauth(&client, app_id, core_platform, &mut account)
                            .await?;
                        purchase_attempted = true;
                    }
                    Err(e) if e.is_token_expired() && attempt + 1 < MAX_COMMERCE_RETRIES => {
                        last_err = Some(FfiError::from(e));
                        account = self.refresh_session(&client, &account).await?;
                    }
                    Err(e) => return Err(FfiError::from(e)),
                }
            }

            let item = match download_item {
                Some(i) => i,
                None => {
                    return Err(last_err.unwrap_or_else(|| FfiError::Store {
                        message: "Failed to fetch download metadata after retries".into(),
                    }));
                }
            };
            let _ = client.save_cookies(&self.cookie_path);

            let core_pkg_format = item.resolved_package_format(core_platform)?;
            let ext = core_pkg_format.extension();

            let meta_ver = item
                .metadata
                .get("bundleShortVersionString")
                .and_then(|v| v.as_string())
                .unwrap_or("latest");
            let meta_build = item
                .metadata
                .get("bundleVersion")
                .and_then(|v| v.as_string())
                .map(String::from);
            let meta_bid = item
                .metadata
                .get("softwareVersionBundleId")
                .and_then(|v| v.as_string());
            let meta_item_name = item
                .metadata
                .get("itemName")
                .and_then(|v| v.as_string())
                .map(String::from);

            let resolved_bid = bundle_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or(meta_bid)
                .unwrap_or("app")
                .to_string();
            let resolved_ver_id = clean_ver
                .clone()
                .or_else(|| item.latest_external_version_id())
                .unwrap_or_else(|| "latest".into());

            let safe_bid = sanitize_filename_component(&resolved_bid);
            let safe_ver_id = sanitize_filename_component(&resolved_ver_id);
            let safe_ver = sanitize_filename_component(meta_ver);
            let filename = if core_platform == Platform::IPhone {
                format!("{safe_bid}_{safe_ver_id}_{safe_ver}.{ext}")
            } else {
                format!("{safe_bid}_{core_platform}_{safe_ver_id}_{safe_ver}.{ext}")
            };

            let downloads_dir = self.registry.lock().unwrap().downloads_dir().to_path_buf();
            std::fs::create_dir_all(&downloads_dir)?;
            let final_path = downloads_dir.join(&filename);
            let partial_path = downloads_dir.join(format!("{filename}.partial"));
            let legacy_part_path = downloads_dir.join(format!("{filename}.part"));
            if !partial_path.exists() && legacy_part_path.is_file() {
                let _ = std::fs::rename(&legacy_part_path, &partial_path);
            }

            let policy = DownloadRetryPolicy {
                progress_interval: DOWNLOAD_PROGRESS_INTERVAL,
                ..DownloadRetryPolicy::default()
            };
            let refresh_client = Arc::clone(&client);
            let refresh_account = account.clone();
            let refresh_ver = Some(resolved_ver_id.clone());

            let stream_res = download_file_resumable(
                client.http(),
                &item.url,
                &partial_path,
                &policy,
                &token,
                || {
                    let c = Arc::clone(&refresh_client);
                    let acc = refresh_account.clone();
                    let ver = refresh_ver.clone();
                    async move {
                        let refreshed = api::download::get_download_info_for_platform(
                            &c,
                            app_id,
                            &acc,
                            ver.as_deref(),
                            core_platform,
                        )
                        .await?;
                        Ok(Some(refreshed.url))
                    }
                },
                |event| {
                    let Some(cb) = progress.as_deref() else {
                        return;
                    };
                    match event {
                        DownloadStreamEvent::Progress {
                            received_bytes,
                            total_bytes,
                            bytes_per_sec,
                            ..
                        } => {
                            cb.on_progress(FfiDownloadStage::Downloading {
                                received_bytes,
                                total_bytes,
                                bytes_per_sec,
                            });
                        }
                        DownloadStreamEvent::Retrying {
                            attempt,
                            max_retries,
                            received_bytes,
                            total_bytes,
                            reason,
                        } => {
                            cb.on_progress(FfiDownloadStage::Retrying {
                                attempt,
                                max_retries,
                                received_bytes,
                                total_bytes,
                                reason,
                            });
                        }
                    }
                },
            )
            .await;

            // Preserve `partial_path` on disk across network failures AND cancellations so tapping
            // "Resume" picks up from the exact byte offset already flushed!
            match stream_res {
                Ok(_) => {}
                Err(DownloadTransferError::Cancelled) => return Err(FfiError::Cancelled),
                Err(DownloadTransferError::Exhausted {
                    attempts,
                    persisted_bytes,
                    last_error,
                }) => {
                    return Err(FfiError::Network {
                        message: format!(
                            "{last_error} (tried {attempts}x, {persisted_bytes} bytes saved for resume)"
                        ),
                    });
                }
                Err(DownloadTransferError::Fatal(client_err)) => {
                    return Err(FfiError::from(client_err));
                }
            }

            if token.is_cancelled() {
                return Err(FfiError::Cancelled);
            }

            if let Some(cb) = &progress {
                cb.on_progress(FfiDownloadStage::Patching);
            }

            let part_for_patch = partial_path.clone();
            let final_for_patch = final_path.clone();
            let email_for_patch = account.email.clone();
            let meta_ver_owned = meta_ver.to_string();

            let finalized = tokio::task::spawn_blocking(move || -> Result<_, FfiError> {
                finalize_downloaded_package(
                    &part_for_patch,
                    &final_for_patch,
                    &item,
                    &email_for_patch,
                    core_platform,
                    core_pkg_format,
                )?;

                match core_pkg_format {
                    PackageFormat::Ipa => {
                        let inspected = inspect_ipa(&final_for_patch)?;
                        Ok((Some(inspected), 0u64))
                    }
                    PackageFormat::Pkg => {
                        let size = std::fs::metadata(&final_for_patch)?.len();
                        Ok((None, size))
                    }
                }
            })
            .await
            .map_err(|e| FfiError::Internal {
                message: format!("package finalizer panicked: {e}"),
            })??;

            let record = match finalized {
                (Some(inspected), _) => {
                    let resolved_plat = inspected
                        .platform
                        .map(FfiPlatform::from)
                        .unwrap_or(platform);
                    let display_name = if !inspected.display_name.trim().is_empty() {
                        inspected.display_name
                    } else {
                        app_name.unwrap_or_else(|| inspected.bundle_id.clone())
                    };
                    FfiDownloadedIpa {
                        id: filename,
                        app_id,
                        display_name,
                        bundle_id: inspected.bundle_id,
                        version: inspected.bundle_version,
                        build_version: inspected.build_version,
                        external_version_id: clean_ver
                            .or_else(|| inspected.external_version_id.map(|v| v.to_string())),
                        artwork_url,
                        apple_id: inspected.apple_id,
                        file_path: final_path.to_string_lossy().into_owned(),
                        file_size: inspected.file_size,
                        downloaded_at_unix: now_unix(),
                        has_sinf: inspected.has_sinf,
                        platform: resolved_plat,
                        package_format: FfiPackageFormat::Ipa,
                        supports_local_ios_install: Platform::from(resolved_plat)
                            .supports_ios_ota_install(),
                    }
                }
                (None, pkg_file_size) => {
                    let display_name = app_name
                        .filter(|s| !s.trim().is_empty())
                        .or(meta_item_name)
                        .unwrap_or_else(|| resolved_bid.clone());
                    FfiDownloadedIpa {
                        id: filename,
                        app_id,
                        display_name,
                        bundle_id: resolved_bid,
                        version: meta_ver_owned,
                        build_version: meta_build,
                        external_version_id: Some(resolved_ver_id),
                        artwork_url,
                        apple_id: Some(account.email),
                        file_path: final_path.to_string_lossy().into_owned(),
                        file_size: pkg_file_size,
                        downloaded_at_unix: now_unix(),
                        has_sinf: false,
                        platform: FfiPlatform::Macos,
                        package_format: FfiPackageFormat::Pkg,
                        supports_local_ios_install: false,
                    }
                }
            };

            self.registry.lock().unwrap().upsert(record.clone())?;

            if let Some(cb) = &progress {
                cb.on_progress(FfiDownloadStage::Completed);
            }

            Ok(record)
        })
        .await
    }

    /// Discards any `.partial` staging file for an aborted/failed download task when the user
    /// explicitly removes the task from the queue, returning the number of bytes freed.
    pub fn discard_partial_download(
        &self,
        bundle_id: String,
        external_version_id: Option<String>,
        platform: FfiPlatform,
    ) -> u64 {
        let safe_bid = sanitize_filename_component(bundle_id.trim());
        let safe_ver = external_version_id
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .map(|v| sanitize_filename_component(&v));
        self.registry.lock().unwrap().discard_partial(
            &safe_bid,
            safe_ver.as_deref(),
            Platform::from(platform),
        )
    }

    /// Returns all locally downloaded `.ipa` and `.pkg` packages, reconciled with the filesystem.
    pub fn list_downloads(&self) -> Result<Vec<FfiDownloadedIpa>, FfiError> {
        self.registry.lock().unwrap().list()
    }

    /// Deletes a downloaded package from disk and removes its record.
    pub fn delete_download(&self, id: String) -> Result<(), FfiError> {
        self.registry.lock().unwrap().delete(&id)
    }

    /// Starts the local loopback `OtaServer` bound strictly to `127.0.0.1` (`host = "localhost"`),
    /// streaming `OtaEvent` progress updates to `listener`.
    pub async fn start_local_ota(
        self: Arc<Self>,
        ipa_path: String,
        port: Option<u16>,
        listener: Option<Arc<dyn FfiOtaEventCallback>>,
    ) -> Result<Arc<FfiOtaServerHandle>, FfiError> {
        run_on_tokio(async move {
            let path = PathBuf::from(ipa_path);
            if !path.is_file() {
                return Err(FfiError::Io {
                    message: format!("IPA file does not exist at {}", path.display()),
                });
            }
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("pkg"))
            {
                return Err(FfiError::Io {
                    message: "macOS .pkg installer packages cannot be installed locally on iOS; use Export / AirDrop instead".into(),
                });
            }

            let config = OtaServerConfig {
                ipa_path: path,
                ca_dir: self.ota_ca_dir.clone(),
                host: Some("localhost".to_string()),
                bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                port,
            };

            let (server, mut event_rx) = OtaServer::start(config).await?;
            if let Some(cb) = listener {
                tokio::spawn(async move {
                    while let Some(ev) = event_rx.recv().await {
                        cb.on_event(FfiOtaEvent::from(ev));
                    }
                });
            }

            Ok(FfiOtaServerHandle::new(server))
        })
        .await
    }

    /// Returns the SHA-256 fingerprint of the persistent local OTA Root CA (creating it if needed).
    pub fn ota_ca_fingerprint(&self) -> Result<String, FfiError> {
        let ca = OtaCa::load_or_create(&self.ota_ca_dir)?;
        Ok(ca.fingerprint_sha256().to_string())
    }

    /// Returns total disk bytes currently occupied by purgeable cached assets (`cache_dir`).
    pub fn cache_size_bytes(&self) -> u64 {
        directory_size(&self.cache_dir)
    }

    /// Purges reproducible cached assets under `cache_dir` (and leftover `.partial`/`.part` downloads),
    /// returning the number of bytes freed while preserving credentials, ADI state, OTA Root CA,
    /// and completed downloads.
    pub fn clear_cache(&self) -> Result<u64, FfiError> {
        let before = directory_size(&self.cache_dir);
        if self.cache_dir.exists() {
            std::fs::remove_dir_all(&self.cache_dir)?;
        }
        std::fs::create_dir_all(&self.cache_dir)?;

        let mut freed_parts = 0u64;
        let downloads_dir = self.registry.lock().unwrap().downloads_dir().to_path_buf();
        if let Ok(entries) = std::fs::read_dir(&downloads_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if matches!(
                    p.extension().and_then(|e| e.to_str()),
                    Some("part" | "partial")
                ) {
                    freed_parts += entry.metadata().map(|m| m.len()).unwrap_or(0);
                    let _ = std::fs::remove_file(&p);
                }
            }
        }

        let after = directory_size(&self.cache_dir);
        Ok(before.saturating_sub(after).saturating_add(freed_parts))
    }
}

impl IpatoolCore {
    fn client_arc(&self) -> Arc<AppleClient> {
        Arc::clone(&self.client.read().unwrap())
    }

    fn require_account(&self) -> Result<Account, FfiError> {
        if let Some(acc) = self.account.read().unwrap().clone() {
            return Ok(acc);
        }
        if let Some(acc) = credential::load_account()? {
            *self.account.write().unwrap() = Some(acc.clone());
            return Ok(acc);
        }
        Err(FfiError::NotAuthenticated)
    }

    fn account_country(&self) -> Option<String> {
        self.account
            .read()
            .unwrap()
            .as_ref()
            .and_then(|acc| country_code_from_store_front(&acc.store_front))
            .map(String::from)
    }

    async fn refresh_session(
        &self,
        client: &AppleClient,
        account: &Account,
    ) -> Result<Account, FfiError> {
        if account.password.is_none() {
            return Err(FfiError::NotAuthenticated);
        }
        let renewed = api::reauth::reauthenticate(client, account).await?;
        credential::store_account(&renewed)?;
        let _ = client.save_cookies(&self.cookie_path);
        *self.account.write().unwrap() = Some(renewed.clone());
        Ok(renewed)
    }

    async fn purchase_with_reauth(
        &self,
        client: &AppleClient,
        app_id: i64,
        platform: Platform,
        account: &mut Account,
    ) -> Result<(), FfiError> {
        match api::purchase::purchase_with_platform(client, app_id, account, platform).await {
            Ok(()) => Ok(()),
            Err(e) if e.is_license_already_exists() => Ok(()),
            Err(e) if e.is_token_expired() => {
                *account = self.refresh_session(client, account).await?;
                match api::purchase::purchase_with_platform(client, app_id, account, platform).await
                {
                    Ok(()) => Ok(()),
                    Err(e2) if e2.is_license_already_exists() => Ok(()),
                    Err(e2) => Err(FfiError::from(e2)),
                }
            }
            Err(e) => Err(FfiError::from(e)),
        }
    }
}

fn build_apple_client(
    machine: &MachineIdentity,
    cookie_path: &Path,
    cache_dir: &Path,
    data_dir: &Path,
) -> Result<AppleClient, FfiError> {
    let client = AppleClient::new(machine.clone(), Some(cookie_path), cache_dir)
        .map(|c| c.with_adi_state_dir(data_dir.join("adi")))?;
    Ok(client)
}

fn normalize_country(requested: &str, fallback_account_cc: Option<&str>) -> String {
    let trimmed = requested.trim().to_ascii_uppercase();
    if !trimmed.is_empty() && STOREFRONTS.contains_key(trimmed.as_str()) {
        return trimmed;
    }
    if let Some(cc) = fallback_account_cc
        && STOREFRONTS.contains_key(cc)
    {
        return cc.to_string();
    }
    "US".to_string()
}

fn sanitize_filename_component(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "item".to_string()
    } else {
        trimmed.to_string()
    }
}

fn directory_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| directory_size(&entry.path()))
        .sum()
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn temp_test_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ipatool-ffi-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_sample_ipa(path: &Path, supported_platform: Option<&str>) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);

        let mut info = plist::Dictionary::new();
        info.insert(
            "CFBundleIdentifier".into(),
            plist::Value::String("com.example.loopback".into()),
        );
        info.insert(
            "CFBundleShortVersionString".into(),
            plist::Value::String("3.1.0".into()),
        );
        info.insert(
            "CFBundleDisplayName".into(),
            plist::Value::String("Loopback Demo".into()),
        );
        if let Some(plat) = supported_platform {
            info.insert(
                "CFBundleSupportedPlatforms".into(),
                plist::Value::Array(vec![plist::Value::String(plat.into())]),
            );
        }
        let mut info_bytes = Vec::new();
        plist::to_writer_binary(&mut info_bytes, &info).unwrap();

        zip.start_file("Payload/Loopback.app/Info.plist", opts)
            .unwrap();
        zip.write_all(&info_bytes).unwrap();
        zip.start_file("Payload/Loopback.app/Loopback", opts)
            .unwrap();
        zip.write_all(b"binary-payload-bytes").unwrap();
        zip.finish().unwrap();
    }

    #[tokio::test]
    async fn local_ota_binds_loopback_exposes_urls_and_discovers_multi_platform_packages() {
        let root = temp_test_root("ota");
        let data_dir = root.join("data");
        let cache_dir = root.join("cache");

        let core = IpatoolCore::new(
            Some(data_dir.to_string_lossy().into_owned()),
            Some(cache_dir.to_string_lossy().into_owned()),
        )
        .expect("init IpatoolCore");

        assert_eq!(core.device_guid().len(), 12);
        assert!(core.supported_storefronts().len() > 100);

        // Place an iOS `.ipa`, a tvOS `.ipa`, and a macOS `.pkg` in `<data_dir>/downloads/`.
        let ipa_path = data_dir.join("downloads").join("loopback_demo.ipa");
        write_sample_ipa(&ipa_path, Some("iPhoneOS"));

        let tv_ipa_path = data_dir
            .join("downloads")
            .join("com.example.tv_appletv_100_2.0.ipa");
        write_sample_ipa(&tv_ipa_path, Some("AppleTVOS"));

        let pkg_path = data_dir
            .join("downloads")
            .join("com.apple.dt.Xcode_macos_893468794_16.2.pkg");
        std::fs::write(&pkg_path, b"xar!\x00\x1c\x00\x01macos-pkg").unwrap();

        // Also seed a `.partial` staging file and verify `list_downloads` ignores it while `discard_partial_download` cleans it.
        let partial_path = data_dir
            .join("downloads")
            .join("com.example.tv_appletv_100_2.0.ipa.partial");
        std::fs::write(&partial_path, vec![0xAB; 2048]).unwrap();

        let list = core.list_downloads().expect("list downloads");
        assert_eq!(list.len(), 3);

        let ios_rec = list.iter().find(|r| r.id == "loopback_demo.ipa").unwrap();
        assert_eq!(ios_rec.platform, FfiPlatform::Iphone);
        assert_eq!(ios_rec.package_format, FfiPackageFormat::Ipa);
        assert!(ios_rec.supports_local_ios_install);

        let tv_rec = list
            .iter()
            .find(|r| r.id == "com.example.tv_appletv_100_2.0.ipa")
            .unwrap();
        assert_eq!(tv_rec.platform, FfiPlatform::Appletv);
        assert_eq!(tv_rec.package_format, FfiPackageFormat::Ipa);
        assert!(!tv_rec.supports_local_ios_install);

        let mac_rec = list
            .iter()
            .find(|r| r.id == "com.apple.dt.Xcode_macos_893468794_16.2.pkg")
            .unwrap();
        assert_eq!(mac_rec.platform, FfiPlatform::Macos);
        assert_eq!(mac_rec.package_format, FfiPackageFormat::Pkg);
        assert!(!mac_rec.supports_local_ios_install);

        // Local OTA must reject `.pkg` packages cleanly.
        let pkg_ota_err = Arc::clone(&core)
            .start_local_ota(pkg_path.to_string_lossy().into_owned(), Some(0), None)
            .await
            .err()
            .expect("start_local_ota must reject .pkg");
        assert!(pkg_ota_err.to_string().contains(".pkg"));

        let freed_partial = core.discard_partial_download(
            "com.example.tv".into(),
            Some("100".into()),
            FfiPlatform::Appletv,
        );
        assert_eq!(freed_partial, 2048);
        assert!(!partial_path.exists());

        // Start local loopback OtaServer on iOS IPA and verify `127.0.0.1` / `localhost` URLs + live HTTP CA.
        struct CollectEvents(Mutex<Vec<FfiOtaEvent>>);
        impl FfiOtaEventCallback for CollectEvents {
            fn on_event(&self, event: FfiOtaEvent) {
                self.0.lock().unwrap().push(event);
            }
        }
        let events = Arc::new(CollectEvents(Mutex::new(Vec::new())));

        let handle = Arc::clone(&core)
            .start_local_ota(
                ipa_path.to_string_lossy().into_owned(),
                Some(0),
                Some(events.clone()),
            )
            .await
            .expect("start loopback OTA server");

        let info = handle.info();
        assert!(info.manifest_url.starts_with("https://localhost:"));
        assert!(info.ca_url.starts_with("http://localhost:"));
        assert!(info.ipa_url.starts_with("https://localhost:"));
        assert!(info.http_ipa_url.starts_with("http://127.0.0.1:"));
        assert!(info.ping_url.starts_with("https://localhost:"));
        assert!(info.itms_url.starts_with("itms-services://"));
        assert_eq!(info.ca_fingerprint, core.ota_ca_fingerprint().unwrap());

        // Fetch CA certificate over loopback HTTP to verify listener is bound and events fire.
        let ca_resp = reqwest::get(&info.ca_url).await.expect("GET ca_url");
        assert!(ca_resp.status().is_success());
        assert!(!ca_resp.bytes().await.unwrap().is_empty());

        handle.shutdown().await;

        assert!(
            events
                .0
                .lock()
                .unwrap()
                .contains(&FfiOtaEvent::CaDownloaded)
        );

        // Verify cache clearing leaves `downloads` intact while removing cache files.
        std::fs::write(cache_dir.join("dummy.bin"), vec![0u8; 4096]).unwrap();
        assert!(core.cache_size_bytes() >= 4096);
        let freed = core.clear_cache().expect("clear cache");
        assert!(freed >= 4096);
        assert_eq!(core.list_downloads().unwrap().len(), 3);

        for rec in core.list_downloads().unwrap() {
            core.delete_download(rec.id).expect("delete download");
        }
        assert!(core.list_downloads().unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }
}
