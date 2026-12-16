pub mod error;
mod records;
pub mod types;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use ipatool_core::account_store::AccountStore;
use ipatool_core::api;
use ipatool_core::api::bag::BagConfig;
use ipatool_core::api::download::{
    DownloadRetryPolicy, DownloadStreamEvent, DownloadTransferError, download_file_resumable,
};
use ipatool_core::client::{AppleClient, SharedAmdState};
use ipatool_core::credential::StoreMode;
use ipatool_core::error::{ClientError, IpaError, StoreError};
use ipatool_core::fs_util;
use ipatool_core::guid::{MachineIdentity, generate_machine_identity_in};
use ipatool_core::ipa::info::inspect_ipa;
use ipatool_core::ipa::patch::{
    decrypted_stage_path, mac_dp_info, open_pkg_decrypter, prepare_staged_package_with_progress,
};
use ipatool_core::model::storefront::STOREFRONTS;
use ipatool_core::model::{Account, AccountId, PackageFormat, Platform, ProfileAlias};
use ipatool_core::ota::{OtaCa, OtaServer, OtaServerConfig};
use ipatool_core::sap::{self, ActionSigner};

pub use error::FfiError;
use records::{DownloadRegistry, now_unix};
pub use types::{
    FfiAccountInfo, FfiApp, FfiCancelToken, FfiDownloadProgressCallback, FfiDownloadStage,
    FfiDownloadedIpa, FfiOtaEvent, FfiOtaEventCallback, FfiOtaServerHandle, FfiOtaSessionInfo,
    FfiPackageFormat, FfiPlatform, FfiPurchasedApp, FfiStorefront, FfiVersionEntry, FfiVersionList,
    FfiVersionMetadata,
};

uniffi::setup_scaffolding!();

const PENDING_SAP_TTL: Duration = Duration::from_secs(300);
const DOWNLOAD_PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
const MAX_COMMERCE_RETRIES: u32 = 3;

fn tokio_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        let worker_threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 4))
            .unwrap_or(2);
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(worker_threads)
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
    client: Arc<AppleClient>,
    bag: BagConfig,
    signer: sap::Signer,
    created_at: Instant,
}

struct AccountSession {
    account_id: AccountId,
    client: Arc<AppleClient>,
    account: RwLock<Option<Account>>,
    /// Held while re-authenticating this account, so concurrent requests renew its session once.
    reauth_lock: tokio::sync::Mutex<()>,
    cookie_path: PathBuf,
}

/// `.partial` files written by running downloads, each flagged once its task was discarded.
type InflightDownloads = Mutex<HashMap<PathBuf, bool>>;

/// Marks a `.partial` file as being written by a running download until committed or dropped.
struct InflightDownload<'a> {
    inflight: &'a InflightDownloads,
    path: PathBuf,
    committed: bool,
}

impl<'a> InflightDownload<'a> {
    /// Claims `path`, or returns `None` while another download is writing it.
    fn claim(inflight: &'a InflightDownloads, path: &Path) -> Option<Self> {
        let mut paths = inflight.lock().unwrap();
        if paths.contains_key(path) {
            return None;
        }
        paths.insert(path.to_path_buf(), false);
        Some(Self {
            inflight,
            path: path.to_path_buf(),
            committed: false,
        })
    }

    /// Atomically removes the inflight entry and renames `self.path` onto `final_path` under the
    /// same lock as `discard_partial_path` and `claim`. If the task was discarded while patching,
    /// deletes only `self.path` (leaving any pre-existing `final_path` untouched) and returns
    /// [`FfiError::Cancelled`].
    fn commit_rename(mut self, final_path: &Path) -> Result<(), FfiError> {
        let mut paths = self.inflight.lock().unwrap();
        let discarded = paths.remove(&self.path);
        self.committed = true;
        if discarded == Some(true) {
            let _ = std::fs::remove_file(decrypted_stage_path(&self.path));
            let _ = std::fs::remove_file(&self.path);
            return Err(FfiError::Cancelled);
        }
        std::fs::rename(&self.path, final_path)?;
        Ok(())
    }
}

impl Drop for InflightDownload<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut paths = self.inflight.lock().unwrap();
        if paths.remove(&self.path) == Some(true) {
            let _ = std::fs::remove_file(decrypted_stage_path(&self.path));
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Primary thread-safe facade exported to Swift via UniFFI.
#[derive(uniffi::Object)]
pub struct IpatoolCore {
    data_dir: PathBuf,
    cache_dir: PathBuf,
    ota_ca_dir: PathBuf,
    machine: MachineIdentity,
    account_store: AccountStore,
    shared_amd: SharedAmdState,
    anonymous_client: Arc<AppleClient>,
    sessions: RwLock<HashMap<AccountId, Arc<AccountSession>>>,
    active_account_id: RwLock<Option<AccountId>>,
    pending_sap: Mutex<Option<PendingSapSession>>,
    registry: Mutex<DownloadRegistry>,
    inflight_downloads: InflightDownloads,
    local_ota_server: Arc<tokio::sync::Mutex<Option<Arc<OtaServer>>>>,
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
        let data_dir_override = data_dir_override
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        // An overridden data dir (tests, previews) keeps its accounts there, out of the Keychain.
        let credential_mode = if data_dir_override.is_some() {
            StoreMode::File
        } else {
            StoreMode::from_env()?
        };
        let data_dir = data_dir_override.unwrap_or_else(fs_util::data_dir);
        let cache_dir = cache_dir_override
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(fs_util::cache_dir);

        std::fs::create_dir_all(&data_dir)?;
        std::fs::create_dir_all(&cache_dir)?;

        let ota_ca_dir = data_dir.join("ota");
        let downloads_dir = data_dir.join("downloads");

        let machine = generate_machine_identity_in(&data_dir)?;
        let account_store =
            AccountStore::open_recovering_corrupt_in_with_mode(&data_dir, credential_mode)?;
        let shared_amd = SharedAmdState::new();
        let anonymous_client = Arc::new(build_apple_client(
            &machine,
            None,
            &cache_dir,
            &data_dir,
            &shared_amd,
        )?);
        let registry = DownloadRegistry::new(downloads_dir)?;

        let core = Arc::new(Self {
            data_dir,
            cache_dir,
            ota_ca_dir,
            machine,
            account_store,
            shared_amd,
            anonymous_client,
            sessions: RwLock::new(HashMap::new()),
            active_account_id: RwLock::new(None),
            pending_sap: Mutex::new(None),
            registry: Mutex::new(registry),
            inflight_downloads: Mutex::new(HashMap::new()),
            local_ota_server: Arc::new(tokio::sync::Mutex::new(None)),
        });

        if let Some(initial_id) = core.account_store.active_account_id() {
            match core.ensure_session(&initial_id) {
                Ok(_) => {
                    *core.active_account_id.write().unwrap() = Some(initial_id);
                }
                Err(err) => {
                    tracing::warn!(
                        "failed to load stored active account {initial_id} on startup: {err}"
                    );
                }
            }
        }

        Ok(core)
    }

    /// Returns the currently active Apple ID summary, or `nil` if signed out.
    pub fn current_account(&self) -> Option<FfiAccountInfo> {
        let active_id = self.active_account_id.read().unwrap().clone()?;
        self.account_store
            .summaries()
            .into_iter()
            .find(|s| s.id == active_id)
            .map(|mut s| {
                s.active = true;
                FfiAccountInfo::from(&s)
            })
    }

    /// Lists all saved Apple ID accounts using pure metadata without unlocking the Keychain.
    pub fn list_accounts(&self) -> Vec<FfiAccountInfo> {
        let active_id = self.active_account_id.read().unwrap().clone();
        self.account_store
            .summaries()
            .into_iter()
            .map(|mut s| {
                s.active = active_id.as_ref().is_some_and(|act| *act == s.id);
                FfiAccountInfo::from(&s)
            })
            .collect()
    }

    /// Switches the active Apple ID account, loading its credentials, preparing an isolated
    /// session, and clearing any stale pending 2FA handshake.
    pub fn switch_account(&self, account_id: String) -> Result<FfiAccountInfo, FfiError> {
        let meta = self
            .account_store
            .resolve(Some(&account_id))
            .map_err(map_account_store_error)?;
        let _ = self.ensure_session(&meta.id)?;
        let updated = self
            .account_store
            .switch_active(&meta.id)
            .map_err(map_account_store_error)?;
        *self.active_account_id.write().unwrap() = Some(updated.id.clone());
        *self.pending_sap.lock().unwrap() = None;

        let mut summary = self.account_store.summary_for(&updated);
        summary.active = true;
        Ok(FfiAccountInfo::from(&summary))
    }

    /// Sets or clears a human-friendly profile alias for `account_id`.
    /// Passing `None` or a whitespace-only string clears the alias.
    pub fn set_account_alias(
        &self,
        account_id: String,
        alias: Option<String>,
    ) -> Result<FfiAccountInfo, FfiError> {
        let meta = self
            .account_store
            .resolve(Some(&account_id))
            .map_err(map_account_store_error)?;
        let parsed_alias = match alias.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(ProfileAlias::new(raw).map_err(map_account_store_error)?),
            None => None,
        };
        let updated = self
            .account_store
            .set_alias(&meta.id, parsed_alias)
            .map_err(map_account_store_error)?;
        let mut summary = self.account_store.summary_for(&updated);
        summary.active = self
            .active_account_id
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(|act| *act == updated.id);
        Ok(FfiAccountInfo::from(&summary))
    }

    /// Removes `account_id`, wiping its isolated session, Keychain/file credentials, and
    /// `cookies.json`. If the removed account was currently active, automatically activates
    /// the fallback account (most recently used) and returns the resulting active account
    /// (`Some(active)` or `None` when no accounts remain).
    pub fn remove_account(&self, account_id: String) -> Result<Option<FfiAccountInfo>, FfiError> {
        let meta = self
            .account_store
            .resolve(Some(&account_id))
            .map_err(map_account_store_error)?;
        {
            let mut pending = self.pending_sap.lock().unwrap();
            if pending.as_ref().is_some_and(|p| {
                p.email.eq_ignore_ascii_case(&meta.email)
                    || p.created_at.elapsed() >= PENDING_SAP_TTL
            }) {
                *pending = None;
            }
        }

        let outcome = self
            .account_store
            .revoke(&meta.id)
            .map_err(map_account_store_error)?;

        if let Some(removed_session) = self.sessions.write().unwrap().remove(&meta.id) {
            *removed_session.account.write().unwrap() = None;
        }

        if outcome.was_active {
            match outcome.new_active {
                Some(ref next_meta) => match self.ensure_session(&next_meta.id) {
                    Ok(_) => {
                        *self.active_account_id.write().unwrap() = Some(next_meta.id.clone());
                    }
                    Err(err) => {
                        tracing::warn!(
                            "failed to prepare fallback account {} after removal: {err}",
                            next_meta.id
                        );
                        *self.active_account_id.write().unwrap() = None;
                    }
                },
                None => {
                    *self.active_account_id.write().unwrap() = None;
                }
            }
        }

        Ok(self.current_account())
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

    /// Signs in with an Apple ID and password using an isolated cookie jar so signing into or
    /// abandoning a 2FA flow never pollutes any other active account's cookies.
    ///
    /// Supports two-step 2FA: call first with `auth_code = None`; if Apple requires a
    /// verification code, this returns `FfiError::AuthCodeRequired` while caching the
    /// active SAP signing session and isolated `AppleClient` so the follow-up call with
    /// `auth_code = Some(code)` completes without repeating the SAP setup handshake.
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

            // Reuse the cached SAP session and isolated client from Step 1 if submitting a 2FA code.
            let cached = match self.pending_sap.lock().unwrap().take() {
                Some(session)
                    if session.email.eq_ignore_ascii_case(&clean_email)
                        && session.created_at.elapsed() < PENDING_SAP_TTL =>
                {
                    Some(session)
                }
                _ => None,
            };

            let (client, bag, signer) = match cached {
                Some(s) => (s.client, s.bag, s.signer),
                None => {
                    let existing_cookie_path = self
                        .account_store
                        .list()
                        .into_iter()
                        .find(|m| m.email.eq_ignore_ascii_case(&clean_email))
                        .map(|m| self.account_store.cookie_path_for(&m.id));
                    let login_client = Arc::new(build_apple_client(
                        &self.machine,
                        existing_cookie_path.as_deref(),
                        &self.cache_dir,
                        &self.data_dir,
                        &self.shared_amd,
                    )?);
                    let bag = api::bag::fetch_bag(&login_client).await?;
                    login_client
                        .set_amd_finish_url(bag.amd_finish_url.clone())
                        .await;
                    let signer = sap::new_default_signer(
                        &login_client,
                        &bag.sap,
                        login_client.hardware_id(),
                    )
                    .await?;
                    (login_client, bag, signer)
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
                    let outcome = self
                        .account_store
                        .upsert_login(&account, None, true)
                        .map_err(map_account_store_error)?;
                    let id = outcome.metadata.id.clone();
                    let cookie_path = self.account_store.cookie_path_for(&id);
                    let _ = client.save_cookies(&cookie_path);

                    let new_session = Arc::new(AccountSession {
                        account_id: id.clone(),
                        client,
                        account: RwLock::new(Some(account.clone())),
                        reauth_lock: tokio::sync::Mutex::new(()),
                        cookie_path,
                    });
                    {
                        let mut sessions = self.sessions.write().unwrap();
                        if let Some(prev) = sessions.insert(id.clone(), new_session) {
                            *prev.account.write().unwrap() = Some(account);
                        }
                    }
                    *self.active_account_id.write().unwrap() = Some(id);

                    Ok(FfiAccountInfo::from(&outcome.summary))
                }
                Err(ClientError::Store(StoreError::AuthCodeRequired)) if clean_code.is_none() => {
                    *self.pending_sap.lock().unwrap() = Some(PendingSapSession {
                        email: clean_email,
                        client,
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

    /// Signs out of the currently active Apple ID, clearing its Keychain credentials, session
    /// cookies, and any pending 2FA sign-in. If other saved accounts remain, automatically falls
    /// back to the next active account; if no active account is selected, returns `Ok(())`
    /// without removing saved accounts.
    pub fn logout(&self) -> Result<(), FfiError> {
        *self.pending_sap.lock().unwrap() = None;
        let active_id = self
            .active_account_id
            .read()
            .unwrap()
            .clone()
            .or_else(|| self.account_store.active_account_id());
        if let Some(id) = active_id {
            let _ = self.remove_account(id.into_inner())?;
        }
        Ok(())
    }

    /// Searches the App Store catalog for `platform` (`iphone`, `ipad`, `appletv`, `macos`, `visionos`)
    /// in the given `country` storefront (e.g. `"US"`, `"CN"`) using the anonymous client.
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
            let apps = api::search::search(
                &self.anonymous_client,
                trimmed,
                &cc,
                core_platform,
                limit.clamp(1, 200),
            )
            .await?;
            Ok(apps
                .into_iter()
                .map(|app| FfiApp::from_core(app, core_platform))
                .collect())
        })
        .await
    }

    /// Looks up a single App Store app by bundle identifier for `platform` using the anonymous client.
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
            let app =
                api::lookup::lookup(&self.anonymous_client, trimmed, &cc, core_platform).await?;
            Ok(app.map(|a| FfiApp::from_core(a, core_platform)))
        })
        .await
    }

    /// Claims a free App Store license for `app_id` on `platform` under the active account.
    pub async fn purchase_license(
        self: Arc<Self>,
        app_id: i64,
        platform: FfiPlatform,
    ) -> Result<(), FfiError> {
        run_on_tokio(async move {
            let core_platform = Platform::from(platform);
            let (session, mut account) = self.require_active_session()?;
            self.purchase_with_reauth(&session, app_id, core_platform, &mut account)
                .await?;
            let _ = session.client.save_cookies(&session.cookie_path);
            Ok(())
        })
        .await
    }

    /// Lists all applications owned by the signed-in Apple Account across mobile and Mac
    /// storefronts (including delisted applications no longer searchable on the App Store),
    /// ordered newest purchase first.
    pub async fn list_purchased_apps(self: Arc<Self>) -> Result<Vec<FfiPurchasedApp>, FfiError> {
        run_on_tokio(async move {
            let (session, mut account) = self.require_active_session()?;
            let mut attempt = 0;

            let apps = loop {
                match api::purchases::list_all_purchases(&session.client, &account).await {
                    Ok(apps) => break apps,
                    Err(e) if e.is_token_expired() && attempt + 1 < MAX_COMMERCE_RETRIES => {
                        attempt += 1;
                        account = self.refresh_session(&session, &account).await?;
                    }
                    Err(e) => return Err(FfiError::from(e)),
                }
            };
            let _ = session.client.save_cookies(&session.cookie_path);

            Ok(apps.into_iter().map(FfiPurchasedApp::from).collect())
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
            let (session, mut account) = self.require_active_session()?;
            let mut purchased = false;
            let mut listed = None;

            for attempt in 0..MAX_COMMERCE_RETRIES {
                match api::versions::list_versions_for_platform(
                    &session.client,
                    app_id,
                    &account,
                    core_platform,
                )
                .await
                {
                    Ok(out) => {
                        listed = Some(out);
                        break;
                    }
                    Err(e) if e.is_license_not_found() && auto_purchase && !purchased => {
                        self.purchase_with_reauth(&session, app_id, core_platform, &mut account)
                            .await?;
                        purchased = true;
                    }
                    Err(e) if e.is_token_expired() && attempt + 1 < MAX_COMMERCE_RETRIES => {
                        account = self.refresh_session(&session, &account).await?;
                    }
                    Err(e) => return Err(FfiError::from(e)),
                }
            }
            let output = listed.ok_or_else(|| FfiError::Store {
                message: "Failed to list versions after retries".into(),
            })?;

            let _ = session.client.save_cookies(&session.cookie_path);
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
            let (session, mut account) = self.require_active_session()?;
            let ext_id = external_version_id.trim().to_string();

            let meta = match api::versions::get_version_metadata_for_platform(
                &session.client,
                app_id,
                &account,
                &ext_id,
                core_platform,
            )
            .await
            {
                Ok(m) => m,
                Err(e) if e.is_token_expired() => {
                    account = self.refresh_session(&session, &account).await?;
                    api::versions::get_version_metadata_for_platform(
                        &session.client,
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

    /// Acquires download info for `platform` under the currently active account (optionally
    /// auto-purchasing a free license), streams the `.ipa` or macOS `.pkg` to a resumable
    /// `.partial` file with automatic HTTP `Range` retries and CDN URL refresh, finalizes it
    /// (`.ipa` in place without a 2x flash copy; FairPlay-protected macOS `.pkg` via a sibling
    /// `.partial.decrypted` stream so `.partial` stays intact if interrupted), and records it.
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
        self.download_ipa_for_account(
            None,
            app_id,
            bundle_id,
            app_name,
            artwork_url,
            external_version_id,
            platform,
            auto_purchase,
            progress,
            cancel_token,
        )
        .await
    }

    /// Acquires download info for `platform` pinned to a specific `account_id` (or the active
    /// account at call time when `account_id` is `None`), locking onto that account's isolated
    /// session for the entire transfer so switching UI active accounts mid-download never crosses
    /// sessions or tokens.
    #[allow(clippy::too_many_arguments)]
    pub async fn download_ipa_for_account(
        self: Arc<Self>,
        account_id: Option<String>,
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
            let (session, mut account) = self.require_session_for(account_id.as_deref())?;
            let clean_ver = external_version_id
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());

            let mut purchase_attempted = false;
            let mut download_item = None;
            let mut last_err: Option<FfiError> = None;

            for attempt in 0..MAX_COMMERCE_RETRIES {
                let info_res = token
                    .run_until_cancelled(api::download::get_download_info_for_platform(
                        &session.client,
                        app_id,
                        &account,
                        clean_ver.as_deref(),
                        core_platform,
                    ))
                    .await
                    .ok_or(FfiError::Cancelled)?;

                match info_res {
                    Ok(item) => {
                        download_item = Some(item);
                        break;
                    }
                    Err(e) if e.is_license_not_found() && auto_purchase && !purchase_attempted => {
                        if let Some(cb) = &progress {
                            cb.on_progress(FfiDownloadStage::PurchasingLicense);
                        }
                        token
                            .run_until_cancelled(self.purchase_with_reauth(
                                &session,
                                app_id,
                                core_platform,
                                &mut account,
                            ))
                            .await
                            .ok_or(FfiError::Cancelled)??;
                        purchase_attempted = true;
                    }
                    Err(e) if e.is_token_expired() && attempt + 1 < MAX_COMMERCE_RETRIES => {
                        last_err = Some(FfiError::from(e));
                        account = token
                            .run_until_cancelled(self.refresh_session(&session, &account))
                            .await
                            .ok_or(FfiError::Cancelled)??;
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
            let _ = session.client.save_cookies(&session.cookie_path);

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
            // The version this download is pinned to, so URL refreshes and resumes fetch the same build.
            let pinned_ver = clean_ver
                .clone()
                .or_else(|| item.latest_external_version_id());

            let filename = format_download_filename(
                &resolved_bid,
                &session.account_id,
                pinned_ver.as_deref(),
                meta_ver,
                core_platform,
                ext,
            );

            let downloads_dir = self.registry.lock().unwrap().downloads_dir().to_path_buf();
            std::fs::create_dir_all(&downloads_dir)?;
            let final_path = downloads_dir.join(&filename);
            let partial_path = downloads_dir.join(format!("{filename}.partial"));
            if token.is_cancelled() {
                return Err(FfiError::Cancelled);
            }
            // Held until the package is finalized: one writer per `.partial` file.
            let inflight = InflightDownload::claim(&self.inflight_downloads, &partial_path)
                .ok_or_else(|| FfiError::Internal {
                    message: format!("{filename} is already being downloaded"),
                })?;
            if let Some(cb) = &progress {
                cb.on_progress(FfiDownloadStage::Resolved {
                    external_version_id: pinned_ver.clone(),
                    partial_path: partial_path.to_string_lossy().into_owned(),
                });
            }

            let policy = DownloadRetryPolicy {
                progress_interval: DOWNLOAD_PROGRESS_INTERVAL,
                ..DownloadRetryPolicy::default()
            };
            let refresh_core = Arc::clone(&self);
            let refresh_session = Arc::clone(&session);
            let refresh_ver = pinned_ver.clone();

            let stream_res = download_file_resumable(
                session.client.http(),
                &item.url,
                &partial_path,
                &policy,
                &token,
                || {
                    let core = Arc::clone(&refresh_core);
                    let sess = Arc::clone(&refresh_session);
                    let ver = refresh_ver.clone();
                    async move {
                        core.refresh_download_url(&sess, app_id, ver.as_deref(), core_platform)
                            .await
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

            let is_encrypted_pkg =
                core_pkg_format == PackageFormat::Pkg && mac_dp_info(&item.sinfs).is_some();

            if let Some(cb) = &progress {
                if is_encrypted_pkg {
                    cb.on_progress(FfiDownloadStage::Decrypting {
                        processed_bytes: 0,
                        total_bytes: 0,
                    });
                } else {
                    cb.on_progress(FfiDownloadStage::Patching);
                }
            }

            let pkg_agent = if is_encrypted_pkg {
                token
                    .run_until_cancelled(open_pkg_decrypter(&session.client, &item))
                    .await
                    .ok_or(FfiError::Cancelled)??
            } else {
                None
            };

            let part_for_patch = partial_path.clone();
            let email_for_patch = account.email.clone();
            let meta_ver_owned = meta_ver.to_string();
            let cancel_for_patch = token.clone();
            let progress_for_patch = progress.clone();

            let finalized = tokio::task::spawn_blocking(move || -> Result<_, FfiError> {
                let mut last_sent = Instant::now() - DOWNLOAD_PROGRESS_INTERVAL;
                if let Err(err) = prepare_staged_package_with_progress(
                    &part_for_patch,
                    &item,
                    &email_for_patch,
                    core_platform,
                    core_pkg_format,
                    pkg_agent,
                    Some(&cancel_for_patch),
                    |done, total| {
                        let Some(cb) = progress_for_patch.as_deref() else {
                            return;
                        };
                        if done == total || last_sent.elapsed() >= DOWNLOAD_PROGRESS_INTERVAL {
                            last_sent = Instant::now();
                            cb.on_progress(FfiDownloadStage::Decrypting {
                                processed_bytes: done,
                                total_bytes: total,
                            });
                        }
                    },
                ) {
                    if cancel_for_patch.is_cancelled() {
                        return Err(FfiError::Cancelled);
                    }
                    return Err(err.into());
                }

                match core_pkg_format {
                    PackageFormat::Ipa => {
                        let inspected = inspect_ipa(&part_for_patch)?;
                        Ok((Some(inspected), 0u64))
                    }
                    PackageFormat::Pkg => {
                        let size = std::fs::metadata(&part_for_patch)?.len();
                        Ok((None, size))
                    }
                }
            })
            .await
            .map_err(|e| FfiError::Internal {
                message: format!("package finalizer panicked: {e}"),
            })??;

            inflight.commit_rename(&final_path)?;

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
                        external_version_id: pinned_ver,
                        artwork_url,
                        apple_id: Some(account.email.clone()),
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

    /// Discards the `.partial` staging file a download reported in `FfiDownloadStage::Resolved`
    /// when the user removes its task, returning the number of bytes freed. A file its
    /// (cancelled) download is still writing is deleted once that download stops instead.
    /// Only `.partial` files in the downloads folder are touched.
    pub fn discard_partial_path(&self, partial_path: String) -> u64 {
        let downloads_dir = self.registry.lock().unwrap().downloads_dir().to_path_buf();
        let Some(name) = Path::new(&partial_path)
            .file_name()
            .filter(|name| name.to_string_lossy().ends_with(".partial"))
        else {
            return 0;
        };
        let path = downloads_dir.join(name);
        let mut inflight = self.inflight_downloads.lock().unwrap();
        if let Some(discarded) = inflight.get_mut(&path) {
            *discarded = true;
            return 0;
        }
        let decrypted = decrypted_stage_path(&path);
        let mut freed = 0u64;
        for candidate in [&decrypted, &path] {
            let len = std::fs::metadata(candidate).map(|m| m.len()).unwrap_or(0);
            if std::fs::remove_file(candidate).is_ok() {
                freed = freed.saturating_add(len);
            }
        }
        freed
    }

    /// Returns all locally downloaded `.ipa` and `.pkg` packages, reconciled with the filesystem.
    pub fn list_downloads(&self) -> Result<Vec<FfiDownloadedIpa>, FfiError> {
        self.registry.lock().unwrap().list()
    }

    /// Deletes a downloaded package from disk and removes its record.
    pub fn delete_download(&self, id: String) -> Result<(), FfiError> {
        self.registry.lock().unwrap().delete(&id)
    }

    /// Starts the local loopback `OtaServer` bound strictly to loopback (`127.0.0.1` and `[::1]`)
    /// advertising `ipatool.localhost` (RFC 6761: resolves natively to loopback offline and bypasses
    /// both Fake-IP proxies and iOS `appstored`'s `ASDErrorDomain Code=850` literal-IP rejection),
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

            let (server, info, route_id, mut event_rx) = {
                let mut shared = self.local_ota_server.lock().await;
                let reusable = shared.as_ref().filter(|srv| {
                    !srv.is_stopped()
                        && match port {
                            None | Some(0) => true,
                            Some(p) => srv.info().port == p,
                        }
                });
                if let Some(existing) = reusable.cloned() {
                    let (info, route_id, rx) = existing.register_ipa(path, true)?;
                    (existing, info, route_id, rx)
                } else {
                    let (host, bind_ip) = resolve_local_ota_host();
                    let config = OtaServerConfig {
                        ipa_path: path,
                        ca_dir: self.ota_ca_dir.clone(),
                        host: Some(host),
                        bind_ip,
                        port,
                        deterministic_token: true,
                    };

                    let (started, rx) = match OtaServer::start(config.clone()).await {
                        Ok(pair) => pair,
                        // If a persisted explicit port is now held by another process, fall back to
                        // the default preferred port / OS-assigned ephemeral port instead of failing.
                        Err(_) if port.is_some_and(|p| p != 0) => {
                            let mut fallback = config;
                            fallback.port = None;
                            OtaServer::start(fallback).await?
                        }
                        Err(e) => return Err(e.into()),
                    };
                    let info = started.info().clone();
                    let route_id = started.initial_route_id();
                    let arc_srv = Arc::new(started);
                    *shared = Some(Arc::clone(&arc_srv));
                    (arc_srv, info, route_id, rx)
                }
            };

            if let Some(cb) = listener {
                tokio::spawn(async move {
                    while let Some(ev) = event_rx.recv().await {
                        cb.on_event(FfiOtaEvent::from(ev));
                    }
                });
            }

            Ok(FfiOtaServerHandle::new(
                server,
                &info,
                route_id,
                Arc::clone(&self.local_ota_server),
            ))
        })
        .await
    }

    /// Returns the SHA-256 fingerprint of the persistent local OTA Root CA (creating it if needed).
    pub fn ota_ca_fingerprint(&self) -> Result<String, FfiError> {
        let ca = OtaCa::load_or_create(&self.ota_ca_dir)?;
        Ok(ca.fingerprint_sha256().to_string())
    }

    /// Returns total disk bytes occupied by what `clear_cache` purges: cached assets
    /// (`cache_dir`) and `.partial` files of downloads that are not running.
    pub fn cache_size_bytes(&self) -> u64 {
        let partials: u64 = self
            .idle_partial_files()
            .iter()
            .filter_map(|p| std::fs::metadata(p).ok())
            .map(|m| m.len())
            .sum();
        directory_size(&self.cache_dir).saturating_add(partials)
    }

    /// Purges reproducible cached assets under `cache_dir` and `.partial` files of downloads that
    /// are not running, returning the number of bytes freed while preserving credentials,
    /// ADI state, OTA Root CA, and completed downloads.
    pub fn clear_cache(&self) -> Result<u64, FfiError> {
        let before = directory_size(&self.cache_dir);
        if self.cache_dir.exists() {
            std::fs::remove_dir_all(&self.cache_dir)?;
        }
        std::fs::create_dir_all(&self.cache_dir)?;

        let mut freed_parts = 0u64;
        for path in self.idle_partial_files() {
            let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if std::fs::remove_file(&path).is_ok() {
                freed_parts += len;
            }
        }

        let after = directory_size(&self.cache_dir);
        Ok(before.saturating_sub(after).saturating_add(freed_parts))
    }
}

impl IpatoolCore {
    /// `.partial` and companion `.partial.decrypted` staging files in the downloads
    /// folder that no running download is writing.
    fn idle_partial_files(&self) -> Vec<PathBuf> {
        let downloads_dir = self.registry.lock().unwrap().downloads_dir().to_path_buf();
        let Ok(entries) = std::fs::read_dir(&downloads_dir) else {
            return Vec::new();
        };
        let inflight = self.inflight_downloads.lock().unwrap();
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|p| {
                let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                    return false;
                };
                if name.ends_with(".partial") {
                    !inflight.contains_key(p)
                } else if let Some(parent_name) = name.strip_suffix(".decrypted")
                    && parent_name.ends_with(".partial")
                {
                    !inflight.contains_key(&downloads_dir.join(parent_name))
                } else {
                    false
                }
            })
            .collect()
    }

    fn ensure_session(&self, id: &AccountId) -> Result<(Arc<AccountSession>, Account), FfiError> {
        if let Some(existing) = self.sessions.read().unwrap().get(id).cloned() {
            let maybe_acc = existing.account.read().unwrap().clone();
            if let Some(acc) = maybe_acc {
                return Ok((existing, acc));
            }
        }

        let loaded = self
            .account_store
            .load_account(id)
            .map_err(map_account_store_error)?
            .ok_or(FfiError::NotAuthenticated)?;

        let mut sessions = self.sessions.write().unwrap();
        if let Some(existing) = sessions.get(id).cloned() {
            let mut slot = existing.account.write().unwrap();
            let acc = match slot.as_ref() {
                Some(live) => live.clone(),
                None => {
                    *slot = Some(loaded.clone());
                    loaded
                }
            };
            drop(slot);
            return Ok((existing, acc));
        }

        let cookie_path = self.account_store.cookie_path_for(id);
        let client = Arc::new(build_apple_client(
            &self.machine,
            Some(&cookie_path),
            &self.cache_dir,
            &self.data_dir,
            &self.shared_amd,
        )?);
        let session = Arc::new(AccountSession {
            account_id: id.clone(),
            client,
            account: RwLock::new(Some(loaded.clone())),
            reauth_lock: tokio::sync::Mutex::new(()),
            cookie_path,
        });
        sessions.insert(id.clone(), Arc::clone(&session));
        Ok((session, loaded))
    }

    fn require_active_session(&self) -> Result<(Arc<AccountSession>, Account), FfiError> {
        let active_id = self
            .active_account_id
            .read()
            .unwrap()
            .clone()
            .or_else(|| self.account_store.active_account_id())
            .ok_or(FfiError::NotAuthenticated)?;
        let res = self.ensure_session(&active_id)?;
        *self.active_account_id.write().unwrap() = Some(active_id);
        Ok(res)
    }

    fn require_session_for(
        &self,
        account_id: Option<&str>,
    ) -> Result<(Arc<AccountSession>, Account), FfiError> {
        match account_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                let meta = self
                    .account_store
                    .resolve(Some(raw))
                    .map_err(|_| FfiError::NotAuthenticated)?;
                self.ensure_session(&meta.id)
            }
            None => self.require_active_session(),
        }
    }

    fn account_country(&self) -> Option<String> {
        self.current_account().map(|acc| acc.country_code)
    }

    /// Renews the session `account` used on `session`, once for all concurrent requests on
    /// `session.account_id` that found it expired, writing refreshed tokens directly to
    /// `session.account_id` without altering `active_account_id` or `alias`.
    async fn refresh_session(
        &self,
        session: &AccountSession,
        account: &Account,
    ) -> Result<Account, FfiError> {
        let _reauth = session.reauth_lock.lock().await;
        // While this request waited, the account may have been removed or another request renewed it.
        let current = session
            .account
            .read()
            .unwrap()
            .clone()
            .ok_or(FfiError::NotAuthenticated)?;
        if !current.password_token.is_empty() && current.password_token != account.password_token {
            return Ok(current);
        }
        if current.password.is_none() {
            return Err(FfiError::NotAuthenticated);
        }
        let renewed = api::reauth::reauthenticate(&session.client, &current).await?;
        if session.account.read().unwrap().is_none() {
            return Err(FfiError::NotAuthenticated);
        }
        self.account_store
            .update_refreshed_account(&session.account_id, &renewed)
            .map_err(|e| match e {
                IpaError::Credential(_) => FfiError::NotAuthenticated,
                other => FfiError::from(other),
            })?;
        let _ = session.client.save_cookies(&session.cookie_path);
        *session.account.write().unwrap() = Some(renewed.clone());
        Ok(renewed)
    }

    async fn purchase_with_reauth(
        &self,
        session: &AccountSession,
        app_id: i64,
        platform: Platform,
        account: &mut Account,
    ) -> Result<(), FfiError> {
        match api::purchase::purchase_with_platform(&session.client, app_id, account, platform)
            .await
        {
            Ok(()) => Ok(()),
            Err(e) if e.is_license_already_exists() => Ok(()),
            Err(e) if e.is_token_expired() => {
                *account = self.refresh_session(session, account).await?;
                match api::purchase::purchase_with_platform(
                    &session.client,
                    app_id,
                    account,
                    platform,
                )
                .await
                {
                    Ok(()) => Ok(()),
                    Err(e2) if e2.is_license_already_exists() => Ok(()),
                    Err(e2) => Err(FfiError::from(e2)),
                }
            }
            Err(e) => Err(FfiError::from(e)),
        }
    }

    async fn refresh_download_url(
        &self,
        session: &Arc<AccountSession>,
        app_id: i64,
        external_version_id: Option<&str>,
        platform: Platform,
    ) -> Result<Option<String>, ClientError> {
        let session_for_fetch = Arc::clone(session);
        let session_for_renew = Arc::clone(session);
        self.refresh_download_url_with(
            session,
            move |c, acc| {
                let sess = Arc::clone(&session_for_fetch);
                async move {
                    let item = api::download::get_download_info_for_platform(
                        &c,
                        app_id,
                        &acc,
                        external_version_id,
                        platform,
                    )
                    .await?;
                    let _ = c.save_cookies(&sess.cookie_path);
                    Ok(item.url)
                }
            },
            move |_c, acc| {
                let sess = Arc::clone(&session_for_renew);
                async move { self.refresh_session(&sess, &acc).await }
            },
        )
        .await
    }

    async fn refresh_download_url_with<F, FFut, R, RFut>(
        &self,
        session: &AccountSession,
        mut fetch: F,
        mut renew: R,
    ) -> Result<Option<String>, ClientError>
    where
        F: FnMut(Arc<AppleClient>, Account) -> FFut,
        FFut: std::future::Future<Output = Result<String, ClientError>>,
        R: FnMut(Arc<AppleClient>, Account) -> RFut,
        RFut: std::future::Future<Output = Result<Account, FfiError>>,
    {
        let c = Arc::clone(&session.client);
        let acc = session
            .account
            .read()
            .unwrap()
            .clone()
            .ok_or(ClientError::Store(StoreError::SignInRequired))?;
        match fetch(Arc::clone(&c), acc.clone()).await {
            Ok(url) => Ok(Some(url)),
            Err(e) if e.is_token_expired() => {
                let renewed = renew(Arc::clone(&c), acc)
                    .await
                    .map_err(map_ffi_reauth_error)?;
                let url = fetch(c, renewed).await?;
                Ok(Some(url))
            }
            Err(e) => Err(e),
        }
    }
}

fn map_account_store_error(err: IpaError) -> FfiError {
    match err {
        IpaError::Credential(message) => FfiError::Internal { message },
        other => FfiError::from(other),
    }
}

fn map_ffi_reauth_error(err: FfiError) -> ClientError {
    match err {
        FfiError::NotAuthenticated => ClientError::Store(StoreError::SignInRequired),
        FfiError::InvalidCredentials { .. } => ClientError::Store(StoreError::InvalidCredentials),
        FfiError::AuthCodeRequired => ClientError::Store(StoreError::AuthCodeRequired),
        FfiError::LicenseRequired { .. } => ClientError::Store(StoreError::LicenseNotFound),
        FfiError::Network { message } => ClientError::UnexpectedResponse(message),
        FfiError::Store { ref message } if message == &StoreError::AccountDisabled.to_string() => {
            ClientError::Store(StoreError::AccountDisabled)
        }
        FfiError::Store { ref message }
            if message == &StoreError::TemporarilyUnavailable.to_string() =>
        {
            ClientError::Store(StoreError::TemporarilyUnavailable)
        }
        FfiError::Store { ref message } if message == &StoreError::RateLimited.to_string() => {
            ClientError::Store(StoreError::RateLimited)
        }
        other => ClientError::ReauthFailed(other.to_string()),
    }
}

fn build_apple_client(
    machine: &MachineIdentity,
    cookie_path: Option<&Path>,
    cache_dir: &Path,
    data_dir: &Path,
    shared_amd: &SharedAmdState,
) -> Result<AppleClient, FfiError> {
    let raw_client = match AppleClient::new(machine.clone(), cookie_path, cache_dir) {
        Ok(client) => client,
        Err(err) if cookie_path.is_some_and(Path::exists) => {
            if let Some(p) = cookie_path {
                tracing::warn!(
                    "failed to load cookie jar at {}, resetting to empty jar: {err}",
                    p.display()
                );
                let _ = std::fs::remove_file(p);
            }
            AppleClient::new(machine.clone(), None, cache_dir)?
        }
        Err(err) => return Err(FfiError::from(err)),
    };
    Ok(raw_client
        .with_adi_state_dir(data_dir.join("adi"))
        .with_shared_amd_state(shared_amd.clone()))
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

fn format_download_filename(
    bundle_id: &str,
    account_id: &AccountId,
    version_id: Option<&str>,
    version: &str,
    platform: Platform,
    ext: &str,
) -> String {
    let safe_bid = sanitize_filename_component(bundle_id);
    let safe_acc = sanitize_filename_component(account_id.as_str());
    let safe_ver_id = sanitize_filename_component(version_id.unwrap_or("latest"));
    let safe_ver = sanitize_filename_component(version);
    if platform == Platform::IPhone {
        format!("{safe_bid}_{safe_acc}_{safe_ver_id}_{safe_ver}.{ext}")
    } else {
        format!("{safe_bid}_{platform}_{safe_acc}_{safe_ver_id}_{safe_ver}.{ext}")
    }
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

/// Chooses the advertised host and bind IP for on-device iOS OTA installation.
///
/// iOS `appstored` rejects literal local IP hosts (`127.0.0.1`, `::1`, and even the device's
/// own Wi-Fi LAN IP) and bare `localhost` via `nw_path_evaluator` with `ASDErrorDomain Code=850`
/// (`"The manifest URL isn't external"`). Using the RFC 6761 subdomain `ipatool.localhost`
/// resolves natively to `127.0.0.1` / `::1` offline (unaffected by Fake-IP VPNs/proxies) while
/// passing `appstored`'s external manifest URL validation.
fn resolve_local_ota_host() -> (String, IpAddr) {
    (
        "ipatool.localhost".to_string(),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    )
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
        write_sample_ipa_with_bundle_id(path, "com.example.loopback", supported_platform);
    }

    fn write_sample_ipa_with_bundle_id(
        path: &Path,
        bundle_id: &str,
        supported_platform: Option<&str>,
    ) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);

        let mut info = plist::Dictionary::new();
        info.insert(
            "CFBundleIdentifier".into(),
            plist::Value::String(bundle_id.into()),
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

        // Also seed a `.partial` staging file and verify `list_downloads` ignores it while `discard_partial_path` cleans it.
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

        let freed_partial = core.discard_partial_path(partial_path.to_string_lossy().into_owned());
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
        assert!(info.manifest_url.starts_with("https://ipatool.localhost:"));
        assert!(info.ca_url.starts_with("http://ipatool.localhost:"));
        assert!(info.ipa_url.starts_with("https://ipatool.localhost:"));
        assert!(info.http_ipa_url.starts_with("http://127.0.0.1:"));
        assert!(info.ping_url.starts_with("https://ipatool.localhost:"));
        assert!(info.itms_url.starts_with("itms-services://"));
        assert_eq!(info.ca_fingerprint, core.ota_ca_fingerprint().unwrap());

        // Fetch CA certificate over loopback HTTP to verify listener is bound and events fire.
        // Pin `ipatool.localhost` explicitly so Linux/Windows CI runners without RFC 6761
        // subdomain resolution in `/etc/hosts` still connect cleanly to 127.0.0.1.
        let http_client = reqwest::Client::builder()
            .no_proxy()
            .resolve(
                "ipatool.localhost",
                std::net::SocketAddr::from(([127, 0, 0, 1], info.port)),
            )
            .build()
            .expect("build HTTP client");
        let ca_resp = http_client
            .get(&info.ca_url)
            .send()
            .await
            .expect("GET ca_url");
        assert!(ca_resp.status().is_success());
        let ca_der = ca_resp.bytes().await.unwrap();
        assert!(!ca_der.is_empty());

        // Verify HTTPS `HEAD` on `manifest.plist` works with the issued `ipatool.localhost` SAN.
        let root_cert = reqwest::Certificate::from_der(&ca_der).expect("parse CA DER");
        let https_client = reqwest::Client::builder()
            .no_proxy()
            .add_root_certificate(root_cert)
            .resolve(
                "ipatool.localhost",
                std::net::SocketAddr::from(([127, 0, 0, 1], info.port)),
            )
            .build()
            .expect("build OTA TLS client");
        let head_manifest = https_client
            .head(&info.manifest_url)
            .send()
            .await
            .expect("HEAD manifest_url");
        assert!(head_manifest.status().is_success());
        assert_eq!(
            head_manifest
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("text/xml")
        );

        let ipv6_ping = format!("https://[::1]:{}/{}/ping", info.port, info.token);
        if let Ok(v6_resp) = https_client.get(&ipv6_ping).send().await {
            assert!(v6_resp.status().is_success());
        }

        // Register a second IPA concurrently on the exact same shared loopback server without
        // restarting or interrupting the first IPA's route.
        let ipa_path_b = root.join("second_app.ipa");
        write_sample_ipa_with_bundle_id(&ipa_path_b, "com.example.second", Some("iPhoneOS"));
        let handle_b = Arc::clone(&core)
            .start_local_ota(ipa_path_b.to_string_lossy().into_owned(), Some(0), None)
            .await
            .expect("register second concurrent IPA on shared OTA server");
        let info_b = handle_b.info();
        assert_eq!(info_b.port, info.port);
        assert_ne!(info_b.token, info.token);

        // Both routes serve simultaneously; shutting down route A leaves route B live.
        let manifest_b = https_client
            .head(&info_b.manifest_url)
            .send()
            .await
            .expect("HEAD second manifest_url");
        assert!(manifest_b.status().is_success());

        handle.shutdown().await;
        let removed_a = https_client
            .head(&info.manifest_url)
            .send()
            .await
            .expect("HEAD removed first manifest_url");
        assert_eq!(removed_a.status(), reqwest::StatusCode::NOT_FOUND);
        let still_live_b = https_client
            .head(&info_b.manifest_url)
            .send()
            .await
            .expect("HEAD still-live second manifest_url");
        assert!(still_live_b.status().is_success());

        handle_b.shutdown().await;

        // Restarting local OTA for the same IPA must reproduce the exact same token so iOS
        // `appstored` retries reconnect seamlessly after a mid-install force-kill.
        let handle2 = Arc::clone(&core)
            .start_local_ota(ipa_path.to_string_lossy().into_owned(), Some(0), None)
            .await
            .expect("restart loopback OTA server");
        assert_eq!(handle2.info().token, info.token);
        handle2.shutdown().await;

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

    fn sample_account(token: &str) -> Account {
        Account {
            email: "user@example.com".into(),
            password_token: token.into(),
            directory_services_id: "1".into(),
            name: "User".into(),
            store_front: "143441-1,29".into(),
            pod: None,
            password: Some("secret".into()),
        }
    }

    fn core_in(root: &Path) -> Arc<IpatoolCore> {
        IpatoolCore::new(
            Some(root.join("data").to_string_lossy().into_owned()),
            Some(root.join("cache").to_string_lossy().into_owned()),
        )
        .expect("init IpatoolCore")
    }

    #[test]
    fn running_downloads_keep_their_partial_files() {
        let root = temp_test_root("inflight");
        let core = core_in(&root);
        let downloads = root.join("data").join("downloads");
        let running = downloads.join("com.example.app_1_1.0.ipa.partial");
        let idle = downloads.join("com.example.app_ipad_2_1.0.ipa.partial");
        std::fs::write(&running, vec![0u8; 100]).unwrap();
        std::fs::write(&idle, vec![0u8; 10]).unwrap();

        let guard = InflightDownload::claim(&core.inflight_downloads, &running).unwrap();
        assert!(
            InflightDownload::claim(&core.inflight_downloads, &running).is_none(),
            "a second download of the same package must not write the same file"
        );

        assert_eq!(core.cache_size_bytes(), 10);
        assert_eq!(core.clear_cache().unwrap(), 10);
        assert!(running.exists());
        assert!(!idle.exists());

        // Removing the running task deletes its file only once the download lets go of it.
        assert_eq!(
            core.discard_partial_path(running.to_string_lossy().into_owned()),
            0
        );
        assert!(running.exists());
        drop(guard);
        assert!(!running.exists());
        assert!(InflightDownload::claim(&core.inflight_downloads, &running).is_some());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn discard_partial_path_only_deletes_partial_files_in_the_downloads_folder() {
        let root = temp_test_root("discard");
        let core = core_in(&root);
        let downloads = root.join("data").join("downloads");
        let package = downloads.join("com.example.app_1_1.0.ipa");
        std::fs::write(&package, b"ipa").unwrap();
        let outside = root.join("com.example.app_1_1.0.ipa.partial");
        std::fs::write(&outside, b"elsewhere").unwrap();
        let partial = downloads.join("com.example.app_1_1.0.ipa.partial");
        std::fs::write(&partial, b"partial").unwrap();

        assert_eq!(
            core.discard_partial_path(package.to_string_lossy().into_owned()),
            0
        );
        assert!(package.exists());

        // Only the file name counts: this resolves to the downloads folder's copy.
        assert_eq!(
            core.discard_partial_path(outside.to_string_lossy().into_owned()),
            7
        );
        assert!(outside.exists());
        assert!(!partial.exists());

        // Companion `.partial.decrypted` files are also removed by `discard_partial_path`,
        // accounted for by `cache_size_bytes`, and purged by `clear_cache` when idle.
        let pkg_partial = downloads.join("com.example.mac_macos_1_1.0.pkg.partial");
        let pkg_decrypted = decrypted_stage_path(&pkg_partial);
        std::fs::write(&pkg_partial, vec![0u8; 12]).unwrap();
        std::fs::write(&pkg_decrypted, vec![0u8; 30]).unwrap();
        assert_eq!(
            core.discard_partial_path(pkg_partial.to_string_lossy().into_owned()),
            42
        );
        assert!(!pkg_partial.exists());
        assert!(!pkg_decrypted.exists());

        // Orphaned `.partial.decrypted` left after a crash is purged by `clear_cache`,
        // while one belonging to an active download is spared.
        let orphan_decrypted =
            downloads.join("com.example.orphan_macos_2_1.0.pkg.partial.decrypted");
        let active_partial = downloads.join("com.example.active_macos_3_1.0.pkg.partial");
        let active_decrypted = decrypted_stage_path(&active_partial);
        std::fs::write(&orphan_decrypted, vec![0u8; 25]).unwrap();
        std::fs::write(&active_partial, vec![0u8; 50]).unwrap();
        std::fs::write(&active_decrypted, vec![0u8; 40]).unwrap();
        let _guard = InflightDownload::claim(&core.inflight_downloads, &active_partial).unwrap();

        assert_eq!(core.cache_size_bytes(), 25);
        assert_eq!(core.clear_cache().unwrap(), 25);
        assert!(!orphan_decrypted.exists());
        assert!(active_partial.exists());
        assert!(active_decrypted.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn commit_rename_preserves_existing_final_package_when_discarded_and_replaces_when_active() {
        let root = temp_test_root("commit-rename");
        let core = core_in(&root);
        let downloads = root.join("data").join("downloads");
        let final_path = downloads.join("com.example.app_1_1.0.ipa");
        let partial_path = downloads.join("com.example.app_1_1.0.ipa.partial");

        // 1. Duplicate download cancelled + discarded during Patching must NOT overwrite or delete
        //    the pre-existing completed package at `final_path`.
        std::fs::write(&final_path, b"original-completed-ipa").unwrap();
        std::fs::write(&partial_path, b"newly-patched-staged-ipa").unwrap();

        let discarded_guard = InflightDownload::claim(&core.inflight_downloads, &partial_path)
            .expect("claim partial");
        assert_eq!(
            core.discard_partial_path(partial_path.to_string_lossy().into_owned()),
            0
        );

        let res = discarded_guard.commit_rename(&final_path);
        assert!(matches!(res, Err(FfiError::Cancelled)));
        assert!(!partial_path.exists(), "staged .partial must be removed");
        assert_eq!(
            std::fs::read(&final_path).unwrap(),
            b"original-completed-ipa",
            "existing completed package must remain untouched"
        );

        // 2. Non-discarded download atomically replaces `final_path`.
        std::fs::write(&partial_path, b"replacement-completed-ipa").unwrap();
        let active_guard = InflightDownload::claim(&core.inflight_downloads, &partial_path)
            .expect("re-claim partial after discarded commit");
        active_guard
            .commit_rename(&final_path)
            .expect("non-discarded commit_rename must succeed");
        assert!(!partial_path.exists());
        assert_eq!(
            std::fs::read(&final_path).unwrap(),
            b"replacement-completed-ipa"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_overridden_data_dir_keeps_the_account_out_of_the_keychain_and_migrates_v040_legacy_files()
    {
        let root = temp_test_root("credentials");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        // Seed true v0.4.0 single-account `<data_dir>/credentials.json` + `<data_dir>/cookies.json`
        // (without `<data_dir>/accounts.json`).
        let legacy_cred_path = data_dir.join("credentials.json");
        let legacy_cookie_path = data_dir.join("cookies.json");
        std::fs::write(
            &legacy_cred_path,
            serde_json::to_vec_pretty(&sample_account("token-v040")).unwrap(),
        )
        .unwrap();
        let seed_jar = ipatool_core::client::cookie_jar::new_cookie_store(None).unwrap();
        ipatool_core::client::cookie_jar::save_cookie_store(&seed_jar, &legacy_cookie_path)
            .unwrap();
        assert!(legacy_cred_path.is_file());
        assert!(legacy_cookie_path.is_file());

        let core = core_in(&root);
        assert_eq!(core.account_store.mode(), StoreMode::File);

        let cur = core.current_account().expect("migrated active account");
        assert_eq!(cur.id, "1");
        assert_eq!(cur.email, "user@example.com");
        assert_eq!(cur.country_code, "US");
        assert!(cur.active);
        assert_eq!(core.list_accounts(), vec![cur]);

        // Legacy files are migrated into `<data_dir>/accounts/1/` and `<data_dir>/accounts.json`.
        assert!(!legacy_cred_path.exists());
        assert!(!legacy_cookie_path.exists());
        assert!(data_dir.join("accounts.json").is_file());
        let migrated_cookie = data_dir.join("accounts").join("1").join("cookies.json");
        assert!(migrated_cookie.is_file());

        core.logout().unwrap();
        assert!(core.current_account().is_none());
        assert!(core.list_accounts().is_empty());
        assert!(!migrated_cookie.exists());
        #[allow(deprecated)]
        let legacy_loaded =
            ipatool_core::credential::load_account_in(&data_dir, StoreMode::File).unwrap();
        assert!(legacy_loaded.is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    fn seed_multi_account(
        core: &IpatoolCore,
        dsid: &str,
        email: &str,
        name: &str,
        store_front: &str,
        alias: Option<&str>,
        set_active: bool,
    ) -> AccountId {
        let acc = Account {
            email: email.to_string(),
            password_token: format!("tok-{dsid}"),
            directory_services_id: dsid.to_string(),
            name: name.to_string(),
            store_front: store_front.to_string(),
            pod: Some("25".to_string()),
            password: Some(format!("pw-{dsid}")),
        };
        let parsed_alias = alias.map(|a| ProfileAlias::new(a).unwrap());
        let outcome = core
            .account_store
            .upsert_login(&acc, parsed_alias, set_active)
            .unwrap();
        let cookie_path = core.account_store.cookie_path_for(&outcome.metadata.id);
        let jar = ipatool_core::client::cookie_jar::new_cookie_store(None).unwrap();
        ipatool_core::client::cookie_jar::save_cookie_store(&jar, &cookie_path).unwrap();
        if set_active {
            let _ = core.ensure_session(&outcome.metadata.id).unwrap();
            *core.active_account_id.write().unwrap() = Some(outcome.metadata.id.clone());
        }
        outcome.metadata.id
    }

    #[test]
    fn multi_account_list_switch_alias_remove_and_logout_lifecycle() {
        let root = temp_test_root("multi-lifecycle");
        let core = core_in(&root);

        let id_us = seed_multi_account(
            &core,
            "1001",
            "alice@example.com",
            "Alice US",
            "143441-1,29",
            Some("us"),
            true,
        );
        let id_jp = seed_multi_account(
            &core,
            "2002",
            "bob@example.jp",
            "Bob JP",
            "143462-9,29",
            Some("jp"),
            false,
        );
        let id_gb = seed_multi_account(
            &core,
            "3003",
            "carol@example.co.uk",
            "Carol GB",
            "143444-2,29",
            None,
            false,
        );

        // 1. `list_accounts` returns all 3 secret-free summaries with `1001` marked active.
        let list = core.list_accounts();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].id, "1001");
        assert_eq!(list[0].alias.as_deref(), Some("us"));
        assert_eq!(list[0].country_code, "US");
        assert!(list[0].active);
        assert_eq!(list[1].id, "2002");
        assert_eq!(list[1].alias.as_deref(), Some("jp"));
        assert_eq!(list[1].country_code, "JP");
        assert!(!list[1].active);
        assert_eq!(list[2].id, "3003");
        assert_eq!(list[2].alias, None);
        assert_eq!(list[2].country_code, "GB");
        assert!(!list[2].active);

        // 2. `set_account_alias`: set, conflict error, invalid error, and clear (both empty string and None).
        let aliased_gb = core
            .set_account_alias("3003".into(), Some("UK-Main".into()))
            .expect("set alias");
        assert_eq!(aliased_gb.alias.as_deref(), Some("uk-main"));
        assert!(!aliased_gb.active);

        let conflict_err = core
            .set_account_alias("3003".into(), Some("JP".into()))
            .unwrap_err();
        assert!(conflict_err.to_string().contains("already in use"));

        for bad_alias in ["all", "default", "9999", "bad@alias"] {
            assert!(
                core.set_account_alias("3003".into(), Some(bad_alias.into()))
                    .is_err(),
                "expected invalid alias '{bad_alias}' to fail"
            );
        }

        let cleared_empty = core
            .set_account_alias("3003".into(), Some("   ".into()))
            .expect("clear alias via empty string");
        assert_eq!(cleared_empty.alias, None);

        let _ = core
            .set_account_alias("3003".into(), Some("uk".into()))
            .unwrap();
        let cleared_none = core
            .set_account_alias("3003".into(), None)
            .expect("clear alias via None");
        assert_eq!(cleared_none.alias, None);

        // 3. `switch_account` activates JP, prepares its isolated session, and updates `current_account`.
        let switched_jp = core.switch_account("2002".into()).expect("switch to JP");
        assert_eq!(switched_jp.id, "2002");
        assert!(switched_jp.active);
        assert_eq!(switched_jp.country_code, "JP");
        assert_eq!(core.current_account(), Some(switched_jp));
        assert!(core.sessions.read().unwrap().contains_key(&id_jp));

        // Switch to US and then back to JP so US (`1001`) has a newer `last_used_at_unix` than GB (`3003`).
        let _ = core.switch_account("1001".into()).unwrap();
        let _ = core.switch_account("2002".into()).unwrap();
        let _ = core.ensure_session(&id_gb).unwrap();

        // 4. `remove_account` on non-active account (`3003`) cleans its session/cookies without affecting active (`2002`).
        let gb_cookie = core.account_store.cookie_path_for(&id_gb);
        assert!(gb_cookie.is_file());
        let after_remove_inactive = core
            .remove_account("3003".into())
            .expect("remove non-active account");
        assert_eq!(
            after_remove_inactive.as_ref().map(|a| a.id.as_str()),
            Some("2002")
        );
        assert!(!gb_cookie.exists());
        assert!(!core.sessions.read().unwrap().contains_key(&id_gb));
        assert!(core.sessions.read().unwrap().contains_key(&id_jp));
        assert_eq!(core.list_accounts().len(), 2);

        // 5. `remove_account` on active account (`2002`) falls back automatically to `1001` (US).
        let jp_cookie = core.account_store.cookie_path_for(&id_jp);
        assert!(jp_cookie.is_file());
        let after_remove_active = core
            .remove_account("2002".into())
            .expect("remove active account");
        let fallback = after_remove_active.expect("fallback active account");
        assert_eq!(fallback.id, "1001");
        assert!(fallback.active);
        assert_eq!(fallback.country_code, "US");
        assert_eq!(core.current_account(), Some(fallback));
        assert!(!jp_cookie.exists());
        assert!(!core.sessions.read().unwrap().contains_key(&id_jp));
        assert!(core.sessions.read().unwrap().contains_key(&id_us));

        // 6. Removing the last remaining account returns `None` and leaves `current_account` empty.
        let after_remove_last = core
            .remove_account("1001".into())
            .expect("remove last account");
        assert_eq!(after_remove_last, None);
        assert_eq!(core.current_account(), None);
        assert!(core.list_accounts().is_empty());
        assert!(core.sessions.read().unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn isolated_account_sessions_separate_cookies_and_share_amd_and_adi() {
        let root = temp_test_root("isolated-sessions");
        let core = core_in(&root);

        let id_us = seed_multi_account(
            &core,
            "1001",
            "us@example.com",
            "US User",
            "143441-1,29",
            Some("us"),
            true,
        );
        let id_jp = seed_multi_account(
            &core,
            "2002",
            "jp@example.jp",
            "JP User",
            "143462-9,29",
            Some("jp"),
            false,
        );

        let (sess_us, _) = core.ensure_session(&id_us).unwrap();
        let (sess_jp, _) = core.ensure_session(&id_jp).unwrap();

        // Separate client instances and separate per-account cookie paths.
        assert!(!Arc::ptr_eq(&sess_us.client, &sess_jp.client));
        assert!(!Arc::ptr_eq(&sess_us.client, &core.anonymous_client));
        assert_eq!(
            sess_us.cookie_path,
            root.join("data")
                .join("accounts")
                .join("1001")
                .join("cookies.json")
        );
        assert_eq!(
            sess_jp.cookie_path,
            root.join("data")
                .join("accounts")
                .join("2002")
                .join("cookies.json")
        );

        // Shared ADI directory (`<data_dir>/adi`) and shared `SharedAmdState` across all clients,
        // while keeping `has_custom_amd() == false`.
        let expected_adi_dir = root.join("data").join("adi");
        for client in [&sess_us.client, &sess_jp.client, &core.anonymous_client] {
            assert_eq!(client.adi_state_dir(), expected_adi_dir);
            assert!(!client.has_custom_amd());
        }

        let finish_url = "https://auth.itunes.apple.com/auth/v1/otp/1.5/finish?pod=77"
            .parse()
            .unwrap();
        sess_us.client.set_amd_finish_url(finish_url).await;
        assert_eq!(
            sess_jp.client.amd_finish_url().await.as_str(),
            "https://auth.itunes.apple.com/auth/v1/otp/1.5/finish?pod=77"
        );
        assert_eq!(
            core.anonymous_client.amd_finish_url().await.as_str(),
            "https://auth.itunes.apple.com/auth/v1/otp/1.5/finish?pod=77"
        );

        // Switching UI active account to JP while US has an in-flight download session MUST keep
        // US's pinned session resolving and refreshing US (`1001`) without altering JP's active flag.
        core.switch_account("2002".into()).unwrap();
        assert_eq!(core.current_account().unwrap().id, "2002");

        let (pinned_us, pinned_acc) = core.require_session_for(Some("1001")).unwrap();
        assert!(Arc::ptr_eq(&pinned_us, &sess_us));
        assert_eq!(pinned_acc.email, "us@example.com");

        // `logout()` only signs out active account JP (`2002`) and automatically falls back to US (`1001`).
        core.logout().unwrap();
        assert_eq!(core.current_account().unwrap().id, "1001");
        assert!(sess_jp.account.read().unwrap().is_none());
        assert!(sess_us.account.read().unwrap().is_some());

        // When saved accounts exist on disk with `active_account_id: null` and `core.active_account_id`
        // is `None`, `logout()` returns `Ok(())` idempotently without deleting any saved account.
        let index_path = root.join("data").join("accounts.json");
        let mut index_val: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&index_path).unwrap()).unwrap();
        index_val["active_account_id"] = serde_json::Value::Null;
        std::fs::write(&index_path, serde_json::to_vec_pretty(&index_val).unwrap()).unwrap();
        *core.active_account_id.write().unwrap() = None;
        assert!(core.current_account().is_none());
        assert_eq!(core.list_accounts().len(), 1);

        core.logout().unwrap();
        assert_eq!(
            core.list_accounts().len(),
            1,
            "logout() with no active account must never wipe saved accounts"
        );
        assert_eq!(core.list_accounts()[0].id, "1001");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn refresh_session_reuses_a_renewed_session_and_stops_after_sign_out() {
        let root = temp_test_root("reauth");
        let core = core_in(&root);
        let id = seed_multi_account(
            &core,
            "1",
            "user@example.com",
            "User",
            "143441-1,29",
            None,
            true,
        );
        let (session, _) = core.ensure_session(&id).unwrap();
        let expired = sample_account("expired");

        // Another request renewed the session while this one waited for the lock.
        *session.account.write().unwrap() = Some(sample_account("renewed"));
        let account = core.refresh_session(&session, &expired).await.unwrap();
        assert_eq!(account.password_token, "renewed");

        // Removing/logging out the account invalidates `session.account` so in-flight reauth stops.
        core.logout().unwrap();
        assert!(matches!(
            core.refresh_session(&session, &expired).await,
            Err(FfiError::NotAuthenticated)
        ));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn refresh_download_url_reads_live_account_across_multiple_token_expirations() {
        let root = temp_test_root("refresh-url-live");
        let core = core_in(&root);
        let id = seed_multi_account(
            &core,
            "1",
            "user@example.com",
            "User",
            "143441-1,29",
            None,
            true,
        );
        let (session, _) = core.ensure_session(&id).unwrap();
        *session.account.write().unwrap() = Some(sample_account("token-1"));

        let renew_calls = Arc::new(Mutex::new(Vec::<String>::new()));

        // First CDN URL refresh: `token-1` is expired; renews to `token-2` and updates `session.account`.
        let calls_1 = Arc::clone(&renew_calls);
        let sess_1 = Arc::clone(&session);
        let url_1 = core
            .refresh_download_url_with(
                &session,
                |_c, acc| async move {
                    if acc.password_token == "token-2" {
                        Ok("https://cdn.example.invalid/v2.ipa".to_string())
                    } else {
                        Err(ClientError::Store(StoreError::PasswordTokenExpired))
                    }
                },
                move |_c, stale_acc| {
                    let calls = Arc::clone(&calls_1);
                    let sess_ref = Arc::clone(&sess_1);
                    async move {
                        calls.lock().unwrap().push(stale_acc.password_token.clone());
                        let next = sample_account("token-2");
                        *sess_ref.account.write().unwrap() = Some(next.clone());
                        Ok(next)
                    }
                },
            )
            .await
            .unwrap();
        assert_eq!(url_1.as_deref(), Some("https://cdn.example.invalid/v2.ipa"));

        // Second CDN URL refresh later in the same download: `token-2` ALSO expired.
        // `refresh_download_url_with` must pass live `token-2` (NOT stale `token-1`) to `renew`,
        // so `refresh_session` does not short-circuit on `current != account`.
        let calls_2 = Arc::clone(&renew_calls);
        let sess_2 = Arc::clone(&session);
        let url_2 = core
            .refresh_download_url_with(
                &session,
                |_c, acc| async move {
                    if acc.password_token == "token-3" {
                        Ok("https://cdn.example.invalid/v3.ipa".to_string())
                    } else {
                        Err(ClientError::Store(StoreError::PasswordTokenExpired))
                    }
                },
                move |_c, stale_acc| {
                    let calls = Arc::clone(&calls_2);
                    let sess_ref = Arc::clone(&sess_2);
                    async move {
                        calls.lock().unwrap().push(stale_acc.password_token.clone());
                        assert_eq!(
                            stale_acc.password_token, "token-2",
                            "must pass live token-2 rather than initial token-1"
                        );
                        let next = sample_account("token-3");
                        *sess_ref.account.write().unwrap() = Some(next.clone());
                        Ok(next)
                    }
                },
            )
            .await
            .unwrap();
        assert_eq!(url_2.as_deref(), Some("https://cdn.example.invalid/v3.ipa"));
        assert_eq!(
            *renew_calls.lock().unwrap(),
            vec!["token-1".to_string(), "token-2".to_string()]
        );

        // Signing out that account mid-download causes `refresh_download_url` to fail with `SignInRequired`.
        core.logout().unwrap();
        let signed_out_err = core
            .refresh_download_url_with(
                &session,
                |_c, _acc| async { Ok("unreachable".to_string()) },
                |_c, _acc| async { Err(FfiError::NotAuthenticated) },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            signed_out_err,
            ClientError::Store(StoreError::SignInRequired)
        ));
        assert!(signed_out_err.is_token_expired());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ffi_account_isolated_filenames_preserve_registry_invariants_and_legacy_records() {
        let root = temp_test_root("isolated-filenames");
        let downloads_dir = root.join("downloads");
        let registry = DownloadRegistry::new(downloads_dir.clone()).unwrap();

        let id_us = AccountId::new("1001").unwrap();
        let id_jp = AccountId::new("2002").unwrap();
        let id_mac = AccountId::new("3003").unwrap();

        let f_us = format_download_filename(
            "com.example.app",
            &id_us,
            Some("850000"),
            "2.1.0",
            Platform::IPhone,
            "ipa",
        );
        let f_jp = format_download_filename(
            "com.example.app",
            &id_jp,
            Some("850000"),
            "2.1.0",
            Platform::IPhone,
            "ipa",
        );
        let f_mac = format_download_filename(
            "com.apple.dt.Xcode",
            &id_mac,
            Some("893468794"),
            "16.2",
            Platform::MacOS,
            "pkg",
        );
        let f_ipad = format_download_filename(
            "com.example.tablet",
            &id_us,
            None,
            "1.0",
            Platform::IPad,
            "ipa",
        );

        assert_eq!(f_us, "com.example.app_1001_850000_2.1.0.ipa");
        assert_eq!(f_jp, "com.example.app_2002_850000_2.1.0.ipa");
        assert_ne!(f_us, f_jp);
        assert_eq!(f_mac, "com.apple.dt.Xcode_macos_3003_893468794_16.2.pkg");
        assert_eq!(f_ipad, "com.example.tablet_ipad_1001_latest_1.0.ipa");

        // Seed Account A and Account B downloads of the exact same app + version + legacy record
        // with a stale container path to verify UUID re-anchoring and orphan `.pkg` parsing.
        let path_us = downloads_dir.join(&f_us);
        let path_jp = downloads_dir.join(&f_jp);
        let path_mac = downloads_dir.join(&f_mac);
        let legacy_name = "com.example.legacy_42_1.0.ipa";
        let path_legacy = downloads_dir.join(legacy_name);

        write_sample_ipa(&path_us, Some("iPhoneOS"));
        write_sample_ipa(&path_jp, Some("iPhoneOS"));
        std::fs::write(&path_mac, b"pkg-bytes").unwrap();
        write_sample_ipa(&path_legacy, Some("iPhoneOS"));

        let make_rec = |id: &str, file_path: String, apple_id: &str| FfiDownloadedIpa {
            id: id.to_string(),
            app_id: 123,
            display_name: "App".into(),
            bundle_id: "com.example.app".into(),
            version: "2.1.0".into(),
            build_version: None,
            external_version_id: Some("850000".into()),
            artwork_url: None,
            apple_id: Some(apple_id.into()),
            file_path,
            file_size: 10,
            downloaded_at_unix: 100,
            has_sinf: false,
            platform: FfiPlatform::Iphone,
            package_format: FfiPackageFormat::Ipa,
            supports_local_ios_install: true,
        };

        registry
            .upsert(make_rec(
                &f_us,
                path_us.to_string_lossy().into_owned(),
                "us@example.com",
            ))
            .unwrap();
        registry
            .upsert(make_rec(
                &f_jp,
                path_jp.to_string_lossy().into_owned(),
                "jp@example.jp",
            ))
            .unwrap();
        // Simulate iOS app upgrade changing container UUID on a legacy record (`record.id == filename`).
        registry
            .upsert(make_rec(
                legacy_name,
                "/var/mobile/Containers/Data/Application/OLD-UUID/Library/Application Support/ipatool/downloads/com.example.legacy_42_1.0.ipa".into(),
                "legacy@example.com",
            ))
            .unwrap();

        let listed = registry.list().unwrap();
        assert_eq!(listed.len(), 4);
        assert!(
            listed
                .iter()
                .any(|r| r.id == f_us && r.apple_id.as_deref() == Some("us@example.com"))
        );
        assert!(
            listed
                .iter()
                .any(|r| r.id == f_jp && r.apple_id.as_deref() == Some("jp@example.jp"))
        );
        let reanchored = listed.iter().find(|r| r.id == legacy_name).unwrap();
        assert_eq!(reanchored.file_path, path_legacy.to_string_lossy());

        // Orphan `.pkg` with AccountId filename parses `bundle_id` (first segment) and `version` (last segment).
        let adopted_pkg = listed.iter().find(|r| r.id == f_mac).unwrap();
        assert_eq!(adopted_pkg.bundle_id, "com.apple.dt.Xcode");
        assert_eq!(adopted_pkg.version, "16.2");
        assert_eq!(adopted_pkg.platform, FfiPlatform::Macos);
        assert_eq!(adopted_pkg.package_format, FfiPackageFormat::Pkg);

        registry.delete(&f_us).unwrap();
        assert!(!path_us.exists());
        assert!(path_jp.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ffi_new_recovers_corrupt_accounts_json_but_rejects_newer_schema_version() {
        // 1. Corrupt JSON syntax in `accounts.json` is quarantined to `accounts.json.corrupt`.
        let root = temp_test_root("corrupt-recovery");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let index_path = data_dir.join("accounts.json");
        std::fs::write(&index_path, b"{truncated-corrupt-json").unwrap();

        let core = core_in(&root);
        assert!(core.list_accounts().is_empty());
        assert!(core.current_account().is_none());
        assert!(!index_path.exists());
        assert!(data_dir.join("accounts.json.corrupt").is_file());

        // 2. Structural corruption (missing `schema_version`) is also quarantined cleanly.
        std::fs::write(&index_path, br#"{"unexpected": true}"#).unwrap();
        let core2 = core_in(&root);
        assert!(core2.list_accounts().is_empty());
        assert!(data_dir.join("accounts.json.corrupt").is_file());

        // 2b. Non-UTF-8 binary garbage in `accounts.json` is also classified as Corrupt (not Io)
        //     and quarantined cleanly.
        std::fs::write(&index_path, [0xffu8, 0xfe, 0x00, 0x80]).unwrap();
        let core_bin = core_in(&root);
        assert!(core_bin.list_accounts().is_empty());
        assert!(!index_path.exists());
        assert!(data_dir.join("accounts.json.corrupt").is_file());

        // 3. `schema_version > 1` MUST NOT be quarantined or overwritten — startup fails safely.
        let future_json = r#"{"schema_version": 2, "active_account_id": "1", "accounts": []}"#;
        std::fs::write(&index_path, future_json).unwrap();
        let err = IpatoolCore::new(
            Some(data_dir.to_string_lossy().into_owned()),
            Some(root.join("cache").to_string_lossy().into_owned()),
        )
        .err()
        .expect("schema_version 2 must fail FFI init without renaming accounts.json");
        assert!(err.to_string().contains("schema_version 2"));
        assert!(
            index_path.is_file(),
            "newer schema_version accounts.json must remain untouched"
        );

        // Also verify `map_ffi_reauth_error` preserves fatal vs transient classification.
        assert!(
            map_ffi_reauth_error(FfiError::Store {
                message: StoreError::AccountDisabled.to_string()
            })
            .is_unrecoverable_auth()
        );
        assert!(map_ffi_reauth_error(FfiError::AuthCodeRequired).is_unrecoverable_auth());
        assert!(
            map_ffi_reauth_error(FfiError::InvalidCredentials {
                message: "bad".into()
            })
            .is_unrecoverable_auth()
        );
        assert!(
            map_ffi_reauth_error(FfiError::Internal {
                message: "no stored password for re-auth".into()
            })
            .is_unrecoverable_auth()
        );
        assert!(
            map_ffi_reauth_error(FfiError::Store {
                message: StoreError::TermsAcceptanceRequired.to_string()
            })
            .is_unrecoverable_auth()
        );
        let transient_net = map_ffi_reauth_error(FfiError::Network {
            message: "connection reset".into(),
        });
        assert!(!transient_net.is_unrecoverable_auth() && !transient_net.is_token_expired());
        let transient_store = map_ffi_reauth_error(FfiError::Store {
            message: StoreError::TemporarilyUnavailable.to_string(),
        });
        assert!(!transient_store.is_unrecoverable_auth() && !transient_store.is_token_expired());

        let _ = std::fs::remove_dir_all(&root);
    }
}
