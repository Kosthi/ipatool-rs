use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::Mutex;

use ipatool_core::api::purchases::PurchasedApp;
use ipatool_core::client::AppleClient;
use ipatool_core::credential::StoreLocation;
use ipatool_core::model::{Account, AccountId, App, Platform};
use ipatool_core::ota::OtaEvent;

use super::app::{ActiveTab, DownloadStage};
use super::ota::OtaUiState;
use super::versions::{ResolvedVersionMeta, VersionItem};

#[derive(Debug)]
#[allow(dead_code)]
pub enum Action {
    Quit,
    Tick,
    Render,

    SwitchTab(ActiveTab),
    CycleSearchPlatform,

    SubmitSearch,
    SearchResults {
        seq: u64,
        apps: Vec<App>,
    },
    SearchError {
        seq: u64,
        error: String,
    },

    RefreshLibrary,
    LibraryLoaded {
        seq: u64,
        apps: Vec<PurchasedApp>,
    },
    LibraryError {
        seq: u64,
        error: String,
    },
    CycleLibraryPlatformFilter,
    CycleLibraryTargetPlatform,
    InstallSelectedFromLibrary,

    StartDownload {
        bundle_id: String,
        app_name: String,
        app_id: i64,
        platform: Platform,
        external_version_id: Option<String>,
        is_latest: bool,
        version_label: Option<String>,
        auto_install: bool,
    },
    ResumeDownload(usize),
    /// The worker knows which build it downloads and where it stages it.
    DownloadResolved {
        id: usize,
        partial_path: PathBuf,
        external_version_id: Option<String>,
    },
    DownloadProgress {
        id: usize,
        stage: DownloadStage,
        progress: u64,
        total: u64,
    },
    DownloadRetrying {
        id: usize,
        attempt: u32,
        max_retries: u32,
        progress: u64,
        total: u64,
        reason: String,
    },
    DownloadComplete {
        id: usize,
        path: PathBuf,
    },
    DownloadError {
        id: usize,
        error: String,
    },
    CancelDownload(usize),
    DownloadCancelled(usize),
    ClearFinishedDownloads,

    OpenVersionPicker,
    ReloadVersionPicker,
    CloseVersionPicker,
    VersionPickerLoadingNote {
        seq: u64,
        note: String,
    },
    VersionsLoaded {
        seq: u64,
        versions: Vec<VersionItem>,
    },
    VersionsError {
        seq: u64,
        error: String,
    },
    ResolveSelectedVersionMetadata,
    VersionMetadataLoaded {
        seq: u64,
        external_version_id: String,
        metadata: ResolvedVersionMeta,
    },
    VersionMetadataError {
        seq: u64,
        external_version_id: String,
        error: String,
    },
    DownloadSelectedFromVersionPicker {
        auto_install: bool,
    },

    InstallSelectedFromSearch,
    InstallSelectedFromDownloads,
    OtaStarted {
        session_id: usize,
        state: Box<OtaUiState>,
    },
    OtaEvent {
        session_id: usize,
        event: OtaEvent,
    },
    OtaError(String),
    CycleOtaInterface,
    CloseOtaModal,

    SubmitLogin,
    LoginSuccess {
        account_id: AccountId,
        account: Account,
        location: StoreLocation,
        client: Arc<Mutex<AppleClient>>,
    },
    LoginError(String),
    SwitchAccount(AccountId),
    RevokeAccount(AccountId),
    SaveAccountAlias {
        account_id: AccountId,
        alias: String,
    },
    AccountRefreshed {
        account_id: AccountId,
        account: Account,
    },

    Purchase {
        app: App,
        platform: Platform,
    },
    LicenseAcquired {
        account_id: AccountId,
        app: App,
        platform: Platform,
        announce_purchase: bool,
    },
    PurchaseError(String),

    ShowPopup(String),
    ClosePopup,
    StatusMessage(String),
}
