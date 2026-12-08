use ipatool_core::credential::StoreLocation;
use ipatool_core::model::{Account, App};

use super::app::{ActiveTab, DownloadStage};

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
    },
    DownloadProgress {
        id: usize,
        stage: DownloadStage,
        progress: u64,
        total: u64,
    },
    DownloadComplete(usize),
    DownloadError {
        id: usize,
        error: String,
    },
    CancelDownload(usize),
    DownloadCancelled(usize),
    ClearFinishedDownloads,

    SubmitLogin,
    LoginSuccess {
        generation: u64,
        account: Account,
        location: StoreLocation,
    },
    LoginError {
        generation: u64,
        error: String,
    },
    Logout,
    LogoutComplete(LogoutOutcome),
    AccountRefreshed {
        generation: u64,
        account: Account,
        location: StoreLocation,
    },

    Purchase(i64, String),
    PurchaseSuccess(String),
    PurchaseError(String),

    ShowPopup(String),
    ClosePopup,
    StatusMessage(String),
}

#[derive(Debug)]
pub enum LogoutOutcome {
    /// No credentials remain stored. `warning` reports a partial failure that did
    /// not leave a usable credential behind.
    Done { warning: Option<String> },
    /// Credentials are still stored; the session stays signed in as `account`.
    Failed {
        error: String,
        account: Box<Account>,
    },
}
