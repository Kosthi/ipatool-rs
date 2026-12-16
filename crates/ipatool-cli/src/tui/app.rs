use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use ratatui::widgets::{ListState, TableState};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{Mutex, Semaphore};
use tokio_util::sync::CancellationToken;
use tui_input::Input;

use ipatool_core::account_store::AccountStore;
use ipatool_core::api::purchases::PurchasedApp;
use ipatool_core::client::{AppleClient, SharedAmdState};
use ipatool_core::guid::MachineIdentity;
use ipatool_core::model::storefront::country_code_from_store_front;
use ipatool_core::model::{Account, AccountId, AccountSummary, App, Platform};
use ipatool_core::ota::OtaServer;

use super::action::Action;
use super::ota::OtaUiState;
use super::versions::VersionPickerState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Search,
    Library,
    Downloads,
    Account,
}

impl ActiveTab {
    pub const ALL: [ActiveTab; 4] = [
        ActiveTab::Search,
        ActiveTab::Library,
        ActiveTab::Downloads,
        ActiveTab::Account,
    ];

    pub fn title(&self) -> &'static str {
        match self {
            Self::Search => "Search",
            Self::Library => "Library",
            Self::Downloads => "Downloads",
            Self::Account => "Account",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    SearchInput,
    LibraryFilterInput,
    LoginEmail,
    LoginPassword,
    LoginAuthCode,
    EditAccountAlias,
    Popup(String),
    OtaInstall,
    VersionPicker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadStage {
    Queued,
    Purchasing,
    Downloading,
    Retrying,
    Patching,
    Decrypting,
    Complete,
    Failed,
    Cancelled,
}

impl DownloadStage {
    /// Whether a worker is (or is about to be) running for the download.
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Queued
                | Self::Purchasing
                | Self::Downloading
                | Self::Retrying
                | Self::Patching
                | Self::Decrypting
        )
    }
}

impl std::fmt::Display for DownloadStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Queued => write!(f, "Queued"),
            Self::Purchasing => write!(f, "Purchasing"),
            Self::Downloading => write!(f, "Downloading"),
            Self::Retrying => write!(f, "Retrying"),
            Self::Patching => write!(f, "Patching"),
            Self::Decrypting => write!(f, "Decrypting"),
            Self::Complete => write!(f, "Complete"),
            Self::Failed => write!(f, "Failed"),
            Self::Cancelled => write!(f, "Cancelled"),
        }
    }
}

pub struct DownloadTask {
    pub id: usize,
    pub account_id: AccountId,
    pub account_email: String,
    pub account_label: String,
    pub app_id: i64,
    pub bundle_id: String,
    pub app_name: String,
    pub platform: Platform,
    pub stage: DownloadStage,
    pub progress: u64,
    pub total: u64,
    pub decrypt_progress: u64,
    pub decrypt_total: u64,
    pub output_path: Option<PathBuf>,
    pub partial_path: Option<PathBuf>,
    /// The build being downloaded, so a resume continues the same one.
    pub external_version_id: Option<String>,
    /// True when downloading the storefront/latest build rather than an older build.
    pub is_latest: bool,
    /// Optional version/build label shown on the Downloads tab (e.g. `v1.2 (#865432100)`).
    pub version_label: Option<String>,
    pub auto_install: bool,
    pub retry_status: Option<String>,
    pub error: Option<String>,
    pub cancel_token: CancellationToken,
}

impl DownloadTask {
    pub fn matches_target(
        &self,
        app_id: i64,
        platform: Platform,
        external_version_id: Option<&str>,
        is_latest: bool,
    ) -> bool {
        if self.app_id != app_id || self.platform != platform {
            return false;
        }
        if self.is_latest && is_latest {
            return true;
        }
        match (self.external_version_id.as_deref(), external_version_id) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }
}

pub struct ResolvedAccountSession {
    pub account: Account,
    pub cookie_path: PathBuf,
    pub client: Arc<Mutex<AppleClient>>,
}

pub struct App_ {
    pub active_tab: ActiveTab,
    pub input_mode: InputMode,
    pub should_quit: bool,
    pub action_tx: UnboundedSender<Action>,

    pub search_input: Input,
    pub search_results: Vec<App>,
    pub search_table_state: TableState,
    pub search_platform: Platform,
    pub search_country: String,
    pub is_loading: bool,
    pub selected_detail: Option<App>,
    pub search_seq: u64,
    pub search_task: Option<tokio::task::JoinHandle<()>>,

    pub library_apps: Vec<PurchasedApp>,
    pub library_table_state: TableState,
    pub library_filter_input: Input,
    pub library_platform_filter: Option<Platform>,
    pub library_target_platform: Option<Platform>,
    pub library_is_loading: bool,
    pub library_has_loaded: bool,
    pub library_error: Option<String>,
    pub library_seq: u64,
    pub library_task: Option<tokio::task::JoinHandle<()>>,

    pub downloads: Vec<DownloadTask>,
    pub download_list_state: ListState,
    pub download_semaphore: Arc<Semaphore>,
    pub next_download_id: usize,
    pub inflight_partials: Arc<std::sync::Mutex<HashSet<PathBuf>>>,
    pub downloads_path: Option<PathBuf>,

    pub version_picker: Option<VersionPickerState>,
    pub version_picker_seq: u64,

    pub account: Option<Account>,
    pub account_id: Option<AccountId>,
    pub accounts: Vec<AccountSummary>,
    pub account_list_state: ListState,
    pub showing_login_form: bool,
    pub account_store: Arc<AccountStore>,
    pub machine: MachineIdentity,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub shared_amd: SharedAmdState,
    pub clients: HashMap<AccountId, Arc<Mutex<AppleClient>>>,
    pub account_snapshots: HashMap<AccountId, Account>,
    pub anonymous_client: Arc<Mutex<AppleClient>>,
    pub login_email: Input,
    pub login_password: String,
    pub login_auth_code: Input,
    pub login_error: Option<String>,
    pub pending_revoke_account: Option<AccountId>,
    pub alias_edit_input: Input,
    pub alias_edit_target: Option<AccountId>,

    pub ota_session: Option<(usize, OtaUiState)>,
    pub next_ota_session_id: usize,
    /// The last OTA server closed in the background; quitting waits for it to finish sending.
    pub closing_ota: Option<OtaServer>,

    pub status_message: String,
}

impl App_ {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        account_store: Arc<AccountStore>,
        machine: MachineIdentity,
        data_dir: PathBuf,
        cache_dir: PathBuf,
        account_id: Option<AccountId>,
        account: Option<Account>,
        action_tx: UnboundedSender<Action>,
        downloads_path: Option<PathBuf>,
    ) -> Result<Self> {
        let search_country = account
            .as_ref()
            .and_then(|a| country_code_from_store_front(&a.store_front))
            .unwrap_or("US")
            .to_string();

        let shared_amd = SharedAmdState::new();
        let anonymous_client = AppleClient::new(machine.clone(), None, &cache_dir)
            .map(|c| {
                c.with_adi_state_dir(data_dir.join("adi"))
                    .with_shared_amd_state(shared_amd.clone())
            })
            .context("failed to create anonymous Apple client")?;

        let accounts = account_store.summaries();
        let showing_login_form = accounts.is_empty();

        let downloads = downloads_path
            .as_deref()
            .map(|p| load_downloads_from_disk(p, &accounts))
            .unwrap_or_default();
        let next_download_id = downloads.len();
        let mut download_list_state = ListState::default();
        if !downloads.is_empty() {
            download_list_state.select(Some(0));
        }

        let mut app = Self {
            active_tab: ActiveTab::Search,
            input_mode: InputMode::Normal,
            should_quit: false,
            action_tx,

            search_input: Input::default(),
            search_results: Vec::new(),
            search_table_state: TableState::default(),
            search_platform: Platform::IPhone,
            search_country,
            is_loading: false,
            selected_detail: None,
            search_seq: 0,
            search_task: None,

            library_apps: Vec::new(),
            library_table_state: TableState::default(),
            library_filter_input: Input::default(),
            library_platform_filter: None,
            library_target_platform: None,
            library_is_loading: false,
            library_has_loaded: false,
            library_error: None,
            library_seq: 0,
            library_task: None,

            downloads,
            download_list_state,
            download_semaphore: Arc::new(Semaphore::new(3)),
            next_download_id,
            inflight_partials: Arc::new(std::sync::Mutex::new(HashSet::new())),
            downloads_path,

            version_picker: None,
            version_picker_seq: 0,

            account,
            account_id,
            accounts,
            account_list_state: ListState::default(),
            showing_login_form,
            account_store,
            machine,
            data_dir,
            cache_dir,
            shared_amd,
            clients: HashMap::new(),
            account_snapshots: HashMap::new(),
            anonymous_client: Arc::new(Mutex::new(anonymous_client)),
            login_email: Input::default(),
            login_password: String::new(),
            login_auth_code: Input::default(),
            login_error: None,
            pending_revoke_account: None,
            alias_edit_input: Input::default(),
            alias_edit_target: None,

            ota_session: None,
            next_ota_session_id: 0,
            closing_ota: None,

            status_message: String::new(),
        };

        app.fix_account_selection();
        if let (Some(id), Some(acc)) = (app.account_id.clone(), app.account.clone()) {
            app.session_client_for(&id, &acc)?;
        }

        Ok(app)
    }

    pub fn build_isolated_client(&self, cookie_path: Option<&Path>) -> Result<AppleClient> {
        AppleClient::new(self.machine.clone(), cookie_path, &self.cache_dir)
            .map(|c| {
                c.with_adi_state_dir(self.data_dir.join("adi"))
                    .with_shared_amd_state(self.shared_amd.clone())
            })
            .context("failed to create isolated Apple client")
    }

    /// Returns the cached account-isolated [`AppleClient`] for `id`, or lazily constructs
    /// one bound to `account_store.cookie_path_for(id)` while sharing machine identity,
    /// `adi` directory, and [`SharedAmdState`].
    pub fn session_client_for(
        &mut self,
        id: &AccountId,
        account: &Account,
    ) -> Result<Arc<Mutex<AppleClient>>> {
        self.account_snapshots
            .entry(id.clone())
            .or_insert_with(|| account.clone());
        if let Some(existing) = self.clients.get(id) {
            return Ok(Arc::clone(existing));
        }
        let cookie_path = self.account_store.cookie_path_for(id);
        let mut client = self.build_isolated_client(Some(&cookie_path))?;
        client.set_account(account.clone());
        let arc = Arc::new(Mutex::new(client));
        self.clients.insert(id.clone(), Arc::clone(&arc));
        Ok(arc)
    }

    pub fn evict_cached_session(&mut self, id: &AccountId) {
        self.clients.remove(id);
        self.account_snapshots.remove(id);
    }

    /// Resolves the active session for `id`:
    /// 1. Verifies `id` is still registered in `accounts.json` (`account_store.list()`); if
    ///    revoked externally, evicts in-memory session state and refreshes `self.accounts`.
    /// 2. Checks the in-memory session cache first (`clients` via non-blocking `try_lock()`,
    ///    falling back to `account_snapshots` when a worker holds the client lock — never
    ///    calling `client.lock().await` on the UI loop).
    /// 3. Loads from `account_store.load_account(id)` only on cache miss, evicting stale cache
    ///    entries and refreshing `self.accounts` on error.
    pub fn session_for(
        &mut self,
        id: &AccountId,
    ) -> std::result::Result<ResolvedAccountSession, String> {
        let registered = self.account_store.list().iter().any(|m| m.id == *id);
        if !registered {
            self.evict_cached_session(id);
            self.refresh_accounts(None);
            return Err(format!("account '{id}' has been revoked; sign in again"));
        }

        let cookie_path = self.account_store.cookie_path_for(id);

        if let Some(client_arc) = self.clients.get(id).cloned() {
            let cached_acc = match client_arc.try_lock() {
                Ok(guard) => guard
                    .account()
                    .filter(|a| !a.password_token.is_empty())
                    .cloned()
                    .or_else(|| self.account_snapshots.get(id).cloned()),
                Err(_) => self.account_snapshots.get(id).cloned(),
            };
            if let Some(account) = cached_acc {
                self.account_snapshots.insert(id.clone(), account.clone());
                return Ok(ResolvedAccountSession {
                    account,
                    cookie_path,
                    client: client_arc,
                });
            }
        }

        let loaded = match self.account_store.load_account(id) {
            Ok(Some(acc)) => acc,
            Ok(None) => {
                self.evict_cached_session(id);
                self.refresh_accounts(None);
                return Err(format!(
                    "credentials missing for account '{id}'; press a/l to sign in again"
                ));
            }
            Err(e) => {
                self.evict_cached_session(id);
                self.refresh_accounts(None);
                return Err(format!(
                    "failed to load credentials for account '{id}': {e}"
                ));
            }
        };

        let client = match self.session_client_for(id, &loaded) {
            Ok(c) => c,
            Err(e) => {
                self.evict_cached_session(id);
                self.refresh_accounts(None);
                return Err(format!(
                    "failed to initialize session for account '{id}': {e}"
                ));
            }
        };
        self.account_snapshots.insert(id.clone(), loaded.clone());
        Ok(ResolvedAccountSession {
            account: loaded,
            cookie_path,
            client,
        })
    }

    /// Atomically flushes every unlocked active session client's cookie jar to its respective
    /// `<data_dir>/accounts/<id>/cookies.json` path upon TUI exit without blocking on busy workers.
    pub fn persist_all_session_cookies(&self) {
        let registered: HashSet<AccountId> = self
            .account_store
            .list()
            .into_iter()
            .map(|m| m.id)
            .collect();
        for (id, client_arc) in &self.clients {
            if !registered.contains(id) {
                continue;
            }
            if let Ok(client) = client_arc.try_lock() {
                let cookie_path = self.account_store.cookie_path_for(id);
                client.save_cookies(&cookie_path).ok();
            }
        }
    }

    pub fn effective_account_id(&self) -> Option<AccountId> {
        self.account_id.clone()
    }

    pub fn selected_account_summary(&self) -> Option<&AccountSummary> {
        let idx = self.account_list_state.selected()?;
        self.accounts.get(idx)
    }

    pub fn fix_account_selection(&mut self) {
        if self.accounts.is_empty() {
            self.account_list_state.select(None);
            return;
        }
        if let Some(sel) = self.account_list_state.selected()
            && sel < self.accounts.len()
        {
            return;
        }
        let default_idx = self
            .account_id
            .as_ref()
            .and_then(|cur| self.accounts.iter().position(|a| a.id == *cur))
            .or_else(|| self.accounts.iter().position(|a| a.active))
            .unwrap_or(0);
        self.account_list_state.select(Some(default_idx));
    }

    pub fn refresh_accounts(&mut self, select_id: Option<&AccountId>) {
        self.pending_revoke_account = None;
        let prev_idx = self.account_list_state.selected();
        let prev_id = self.selected_account_summary().map(|s| s.id.clone());

        self.accounts = self.account_store.summaries();
        if self.accounts.is_empty() {
            self.account_list_state.select(None);
            return;
        }

        let target_idx = select_id
            .and_then(|id| self.accounts.iter().position(|a| a.id == *id))
            .or_else(|| {
                prev_id
                    .as_ref()
                    .and_then(|id| self.accounts.iter().position(|a| a.id == *id))
            })
            .or_else(|| prev_idx.map(|idx| idx.min(self.accounts.len() - 1)))
            .or_else(|| {
                self.account_id
                    .as_ref()
                    .and_then(|id| self.accounts.iter().position(|a| a.id == *id))
            })
            .or_else(|| self.accounts.iter().position(|a| a.active))
            .unwrap_or(0);

        self.account_list_state.select(Some(target_idx));
    }

    pub fn cancel_inflight_search(&mut self) {
        self.search_seq = self.search_seq.wrapping_add(1);
        if let Some(prev) = self.search_task.take() {
            prev.abort();
        }
        self.is_loading = false;
    }

    pub fn account_label_for(&self, id: &AccountId, email: &str) -> String {
        let alias = self
            .accounts
            .iter()
            .find(|a| a.id == *id)
            .and_then(|a| a.alias.as_deref());
        short_account_label(alias, email, id)
    }

    pub fn header_account_label(&self) -> Option<String> {
        let account = self.account.as_ref()?;
        let alias = self
            .account_id
            .as_ref()
            .and_then(|id| self.accounts.iter().find(|a| a.id == *id))
            .and_then(|a| a.alias.as_deref());
        if let Some(a) = alias.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(a.to_string());
        }
        Some(truncate_email_for_badge(&account.email))
    }

    pub fn selected_app(&self) -> Option<&App> {
        let idx = self.search_table_state.selected()?;
        self.search_results.get(idx)
    }

    pub fn update_selected_detail(&mut self) {
        self.selected_detail = self.selected_app().cloned();
    }

    pub fn filtered_library_indices(&self) -> Vec<usize> {
        let query = self.library_filter_input.value().trim().to_lowercase();
        self.library_apps
            .iter()
            .enumerate()
            .filter_map(|(idx, app)| {
                if let Some(plat) = self.library_platform_filter
                    && !app.supports_platform(plat)
                {
                    return None;
                }
                if !query.is_empty()
                    && !app.name.to_lowercase().contains(&query)
                    && !app.bundle_id.to_lowercase().contains(&query)
                    && !app.id.to_string().contains(&query)
                {
                    return None;
                }
                Some(idx)
            })
            .collect()
    }

    pub fn clamp_library_selection(&mut self) {
        let len = self.filtered_library_indices().len();
        if len == 0 {
            self.library_table_state.select(None);
        } else {
            let next = self
                .library_table_state
                .selected()
                .map_or(0, |i| i.min(len - 1));
            self.library_table_state.select(Some(next));
        }
    }

    pub fn move_library_selection(&mut self, delta: isize, wrap: bool) {
        let len = self.filtered_library_indices().len();
        if len == 0 {
            self.library_table_state.select(None);
            return;
        }
        let current = self
            .library_table_state
            .selected()
            .unwrap_or(0)
            .min(len - 1);
        let next = if wrap {
            ((current as isize + delta).rem_euclid(len as isize)) as usize
        } else if delta >= 0 {
            current.saturating_add(delta as usize).min(len - 1)
        } else {
            current.saturating_sub(delta.unsigned_abs())
        };
        self.library_table_state.select(Some(next));
    }

    pub fn selected_library_app(&self) -> Option<&PurchasedApp> {
        let filtered = self.filtered_library_indices();
        let sel = self.library_table_state.selected()?;
        let orig_idx = *filtered.get(sel)?;
        self.library_apps.get(orig_idx)
    }

    pub fn effective_library_platform(&self, app: &PurchasedApp) -> Platform {
        self.library_target_platform
            .or(self.library_platform_filter)
            .unwrap_or_else(|| app.default_platform())
    }

    pub fn reset_library(&mut self) {
        if let Some(handle) = self.library_task.take() {
            handle.abort();
        }
        self.library_seq = self.library_seq.wrapping_add(1);
        self.library_apps.clear();
        self.library_table_state.select(None);
        self.library_is_loading = false;
        self.library_has_loaded = false;
        self.library_error = None;
        if self.input_mode == InputMode::LibraryFilterInput {
            self.input_mode = InputMode::Normal;
        }
    }

    /// Optimistically inserts a newly acquired app at the top of an already-loaded
    /// Library list if absent, leaving existing entries untouched.
    pub fn insert_purchased_app_if_loaded(&mut self, app: &App, platform: Platform) {
        if self.account.is_none() || !self.library_has_loaded {
            return;
        }
        if self
            .library_apps
            .iter()
            .any(|existing| existing.id == app.id)
        {
            return;
        }
        self.library_apps
            .insert(0, PurchasedApp::from_newly_purchased(app, platform));
        self.clamp_library_selection();
    }

    pub fn download_by_id_mut(&mut self, id: usize) -> Option<&mut DownloadTask> {
        self.downloads.iter_mut().find(|d| d.id == id)
    }

    pub fn fix_download_selection(&mut self) {
        if self.downloads.is_empty() {
            self.download_list_state.select(None);
        } else if let Some(sel) = self.download_list_state.selected()
            && sel >= self.downloads.len()
        {
            self.download_list_state
                .select(Some(self.downloads.len() - 1));
        }
    }

    /// Clears completed downloads while preserving failed/resumable downloads in the list
    /// so users can resume them with `r` (or remove an individual entry with `x`).
    pub fn clear_finished_downloads(&mut self) {
        self.downloads
            .retain(|d| d.stage != DownloadStage::Complete);
        self.fix_download_selection();
    }

    pub fn save_downloads(&self) {
        let Some(ref path) = self.downloads_path else {
            return;
        };
        save_downloads_to_disk(path, &self.downloads);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedDownload {
    account_id: AccountId,
    account_email: String,
    account_label: String,
    app_id: i64,
    bundle_id: String,
    app_name: String,
    platform: Platform,
    stage: DownloadStage,
    progress: u64,
    total: u64,
    output_path: Option<PathBuf>,
    partial_path: Option<PathBuf>,
    external_version_id: Option<String>,
    is_latest: bool,
    version_label: Option<String>,
    error: Option<String>,
}

fn absolutize_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

pub(crate) fn save_downloads_to_disk(path: &Path, downloads: &[DownloadTask]) {
    let entries: Vec<PersistedDownload> = downloads
        .iter()
        .map(|dl| {
            let stage = if dl.stage.is_active() {
                DownloadStage::Cancelled
            } else {
                dl.stage
            };
            PersistedDownload {
                account_id: dl.account_id.clone(),
                account_email: dl.account_email.clone(),
                account_label: dl.account_label.clone(),
                app_id: dl.app_id,
                bundle_id: dl.bundle_id.clone(),
                app_name: dl.app_name.clone(),
                platform: dl.platform,
                stage,
                progress: dl.progress,
                total: dl.total,
                output_path: dl.output_path.as_deref().map(absolutize_path),
                partial_path: dl.partial_path.as_deref().map(absolutize_path),
                external_version_id: dl.external_version_id.clone(),
                is_latest: dl.is_latest,
                version_label: dl.version_label.clone(),
                error: dl.error.clone(),
            }
        })
        .collect();

    let Ok(json) = serde_json::to_vec_pretty(&entries) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

pub(crate) fn load_downloads_from_disk(
    path: &Path,
    accounts: &[AccountSummary],
) -> Vec<DownloadTask> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let Ok(entries) = serde_json::from_slice::<Vec<PersistedDownload>>(&bytes) else {
        return Vec::new();
    };

    let mut tasks = Vec::new();
    for entry in entries {
        let stage = if entry.stage.is_active() {
            DownloadStage::Cancelled
        } else {
            entry.stage
        };
        if stage == DownloadStage::Complete
            && !entry.output_path.as_ref().is_some_and(|p| p.is_file())
        {
            continue;
        }
        let mut progress = entry.progress;
        if matches!(stage, DownloadStage::Failed | DownloadStage::Cancelled)
            && let Some(ref part) = entry.partial_path
            && let Ok(meta) = std::fs::metadata(part)
        {
            progress = meta.len();
        }
        let account_id = entry.account_id;
        let summary = accounts.iter().find(|a| a.id == account_id);
        let account_email = entry.account_email;
        let account_label = summary
            .map(|s| short_account_label(s.alias.as_deref(), &s.email, &s.id))
            .unwrap_or(entry.account_label);
        let id = tasks.len();
        tasks.push(DownloadTask {
            id,
            account_id,
            account_email,
            account_label,
            app_id: entry.app_id,
            bundle_id: entry.bundle_id,
            app_name: entry.app_name,
            platform: entry.platform,
            stage,
            progress,
            total: entry.total,
            decrypt_progress: 0,
            decrypt_total: 0,
            output_path: entry.output_path,
            partial_path: entry.partial_path,
            external_version_id: entry.external_version_id,
            is_latest: entry.is_latest,
            version_label: entry.version_label,
            auto_install: false,
            retry_status: None,
            error: entry.error,
            cancel_token: CancellationToken::new(),
        });
    }
    tasks
}

pub fn short_account_label(alias: Option<&str>, email: &str, fallback_id: &AccountId) -> String {
    if let Some(a) = alias.map(str::trim).filter(|s| !s.is_empty()) {
        return a.to_string();
    }
    let trimmed = email.trim();
    let base = trimmed
        .split_once('@')
        .map_or(trimmed, |(local, _)| local)
        .trim();
    if base.is_empty() {
        return fallback_id.as_str().to_string();
    }
    if base.chars().count() <= 16 {
        base.to_string()
    } else {
        format!("{}…", base.chars().take(15).collect::<String>())
    }
}

pub fn truncate_email_for_badge(email: &str) -> String {
    let trimmed = email.trim();
    if let Some((local, _domain)) = trimmed.split_once('@') {
        let short_local = if local.chars().count() <= 12 {
            local.to_string()
        } else {
            format!("{}…", local.chars().take(11).collect::<String>())
        };
        format!("{short_local}@…")
    } else if trimmed.chars().count() <= 14 {
        trimmed.to_string()
    } else {
        format!("{}…", trimmed.chars().take(13).collect::<String>())
    }
}
