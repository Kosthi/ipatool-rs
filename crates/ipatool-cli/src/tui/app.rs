use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use ratatui::widgets::{ListState, TableState};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{Mutex, Semaphore};
use tokio_util::sync::CancellationToken;
use tui_input::Input;

use ipatool_core::account_store::AccountStore;
use ipatool_core::client::{AppleClient, SharedAmdState};
use ipatool_core::guid::MachineIdentity;
use ipatool_core::model::storefront::country_code_from_store_front;
use ipatool_core::model::{Account, AccountId, AccountSummary, App, Platform};
use ipatool_core::ota::OtaServer;

use super::action::Action;
use super::ota::OtaUiState;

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
    LoginEmail,
    LoginPassword,
    LoginAuthCode,
    Popup(String),
    OtaInstall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStage {
    Queued,
    Purchasing,
    Downloading,
    Retrying,
    Patching,
    Complete,
    Failed,
    Cancelled,
}

impl DownloadStage {
    /// Whether a worker is (or is about to be) running for the download.
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Purchasing | Self::Downloading | Self::Retrying | Self::Patching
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
    pub output_path: Option<PathBuf>,
    pub partial_path: Option<PathBuf>,
    /// The build being downloaded, so a resume continues the same one.
    pub external_version_id: Option<String>,
    pub auto_install: bool,
    pub retry_status: Option<String>,
    pub error: Option<String>,
    pub cancel_token: CancellationToken,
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

    pub downloads: Vec<DownloadTask>,
    pub download_list_state: ListState,
    pub download_semaphore: Arc<Semaphore>,
    pub next_download_id: usize,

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
    pub anonymous_client: Arc<Mutex<AppleClient>>,
    pub login_email: Input,
    pub login_password: String,
    pub login_auth_code: Input,
    pub login_error: Option<String>,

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

            downloads: Vec::new(),
            download_list_state: ListState::default(),
            download_semaphore: Arc::new(Semaphore::new(3)),
            next_download_id: 0,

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
            anonymous_client: Arc::new(Mutex::new(anonymous_client)),
            login_email: Input::default(),
            login_password: String::new(),
            login_auth_code: Input::default(),
            login_error: None,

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

    /// Atomically flushes every active session client's cookie jar to its respective
    /// `<data_dir>/accounts/<id>/cookies.json` path upon TUI exit.
    pub async fn persist_all_session_cookies(&self) {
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
            let cookie_path = self.account_store.cookie_path_for(id);
            let client = client_arc.lock().await;
            client.save_cookies_to(&cookie_path).ok();
        }
    }

    pub fn effective_account_id(&self) -> Option<AccountId> {
        self.account_id.clone().or_else(|| {
            self.account
                .as_ref()
                .and_then(|a| AccountId::from_account(a).ok())
        })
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
