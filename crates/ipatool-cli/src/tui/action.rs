use std::path::PathBuf;

use ipatool_core::credential::StoreLocation;
use ipatool_core::model::{Account, App};
use ipatool_core::ota::OtaEvent;

use super::app::{ActiveTab, DownloadStage};
use super::ota::OtaUiState;

#[derive(Debug)]
#[allow(dead_code)]
pub enum Action {
    Quit,
    Tick,
    Render,

    SwitchTab(ActiveTab),

    SubmitSearch,
    SearchResults(Vec<App>),
    SearchError(String),

    StartDownload {
        bundle_id: String,
        app_name: String,
        app_id: i64,
        auto_install: bool,
    },
    DownloadProgress {
        id: usize,
        stage: DownloadStage,
        progress: u64,
        total: u64,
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
        account: Account,
        location: StoreLocation,
    },
    LoginError(String),
    Logout,
    AccountRefreshed(Account),

    Purchase(i64, String),
    PurchaseSuccess(String),
    PurchaseError(String),

    ShowPopup(String),
    ClosePopup,
    StatusMessage(String),
}
