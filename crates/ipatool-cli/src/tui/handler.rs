use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use tui_input::backend::crossterm::EventHandler;

use super::action::Action;
use super::app::{ActiveTab, App_, DownloadStage, InputMode};

pub fn handle_key(app: &mut App_, key: KeyEvent) {
    if key.kind == KeyEventKind::Release {
        return;
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.action_tx.send(Action::Quit).ok();
        return;
    }

    if let InputMode::Popup(_) = &app.input_mode {
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
                app.input_mode = InputMode::Normal;
            }
            _ => {}
        }
        return;
    }

    if app.input_mode == InputMode::OtaInstall {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('i') => {
                app.action_tx.send(Action::CloseOtaModal).ok();
            }
            KeyCode::Char('n') => {
                app.action_tx.send(Action::CycleOtaInterface).ok();
            }
            _ => {}
        }
        return;
    }

    match &app.input_mode {
        InputMode::SearchInput => handle_search_input(app, key),
        InputMode::LoginEmail => handle_login_email(app, key),
        InputMode::LoginPassword => handle_login_password(app, key),
        InputMode::LoginAuthCode => handle_login_auth_code(app, key),
        InputMode::Normal => handle_normal(app, key),
        InputMode::Popup(_) | InputMode::OtaInstall => unreachable!(),
    }
}

fn handle_normal(app: &mut App_, key: KeyEvent) {
    match key.code {
        KeyCode::Char('q') => {
            app.action_tx.send(Action::Quit).ok();
        }
        KeyCode::Tab => {
            let next = match app.active_tab {
                ActiveTab::Search => ActiveTab::Library,
                ActiveTab::Library => ActiveTab::Downloads,
                ActiveTab::Downloads => ActiveTab::Account,
                ActiveTab::Account => ActiveTab::Search,
            };
            app.action_tx.send(Action::SwitchTab(next)).ok();
        }
        KeyCode::BackTab => {
            let prev = match app.active_tab {
                ActiveTab::Search => ActiveTab::Account,
                ActiveTab::Library => ActiveTab::Search,
                ActiveTab::Downloads => ActiveTab::Library,
                ActiveTab::Account => ActiveTab::Downloads,
            };
            app.action_tx.send(Action::SwitchTab(prev)).ok();
        }
        KeyCode::Char('1') => {
            app.action_tx
                .send(Action::SwitchTab(ActiveTab::Search))
                .ok();
        }
        KeyCode::Char('2') => {
            app.action_tx
                .send(Action::SwitchTab(ActiveTab::Library))
                .ok();
        }
        KeyCode::Char('3') => {
            app.action_tx
                .send(Action::SwitchTab(ActiveTab::Downloads))
                .ok();
        }
        KeyCode::Char('4') => {
            app.action_tx
                .send(Action::SwitchTab(ActiveTab::Account))
                .ok();
        }
        _ => match app.active_tab {
            ActiveTab::Search => handle_search_normal(app, key),
            ActiveTab::Downloads => handle_downloads_normal(app, key),
            ActiveTab::Account => handle_account_normal(app, key),
            ActiveTab::Library => {}
        },
    }
}

fn handle_search_normal(app: &mut App_, key: KeyEvent) {
    match key.code {
        KeyCode::Char('/') | KeyCode::Char('s') => {
            app.input_mode = InputMode::SearchInput;
        }
        KeyCode::Char('p') => {
            app.action_tx.send(Action::CycleSearchPlatform).ok();
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if !app.search_results.is_empty() {
                let i = app.search_table_state.selected().map_or(0, |i| {
                    if i >= app.search_results.len() - 1 {
                        0
                    } else {
                        i + 1
                    }
                });
                app.search_table_state.select(Some(i));
                app.update_selected_detail();
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if !app.search_results.is_empty() {
                let i = app.search_table_state.selected().map_or(0, |i| {
                    if i == 0 {
                        app.search_results.len() - 1
                    } else {
                        i - 1
                    }
                });
                app.search_table_state.select(Some(i));
                app.update_selected_detail();
            }
        }
        KeyCode::Char('d') => {
            if let Some(selected) = app.selected_app() {
                app.action_tx
                    .send(Action::StartDownload {
                        bundle_id: selected.bundle_id.clone(),
                        app_name: selected.name.clone(),
                        app_id: selected.id,
                        platform: app.search_platform,
                        auto_install: false,
                    })
                    .ok();
            }
        }
        KeyCode::Char('i') => {
            if app.selected_app().is_some() {
                app.action_tx.send(Action::InstallSelectedFromSearch).ok();
            }
        }
        KeyCode::Char('b') | KeyCode::Char('P') => {
            if let Some(selected) = app.selected_app() {
                app.action_tx
                    .send(Action::Purchase {
                        app_id: selected.id,
                        app_name: selected.name.clone(),
                        platform: app.search_platform,
                    })
                    .ok();
            }
        }
        _ => {}
    }
}

fn handle_downloads_normal(app: &mut App_, key: KeyEvent) {
    match key.code {
        KeyCode::Down | KeyCode::Char('j') => {
            if !app.downloads.is_empty() {
                let i = app.download_list_state.selected().map_or(0, |i| {
                    if i >= app.downloads.len() - 1 {
                        0
                    } else {
                        i + 1
                    }
                });
                app.download_list_state.select(Some(i));
            }
        }
        KeyCode::Up | KeyCode::Char('k') if !app.downloads.is_empty() => {
            let i = app.download_list_state.selected().map_or(0, |i| {
                if i == 0 {
                    app.downloads.len() - 1
                } else {
                    i - 1
                }
            });
            app.download_list_state.select(Some(i));
        }
        KeyCode::Char('r') => {
            if let Some(idx) = app.download_list_state.selected()
                && let Some(dl) = app.downloads.get(idx)
                && matches!(dl.stage, DownloadStage::Failed | DownloadStage::Cancelled)
            {
                app.action_tx.send(Action::ResumeDownload(dl.id)).ok();
            }
        }
        KeyCode::Char('i') => {
            if app.download_list_state.selected().is_some() {
                app.action_tx
                    .send(Action::InstallSelectedFromDownloads)
                    .ok();
            }
        }
        KeyCode::Char('x') => {
            if let Some(idx) = app.download_list_state.selected()
                && let Some(dl) = app.downloads.get(idx)
            {
                app.action_tx.send(Action::CancelDownload(dl.id)).ok();
            }
        }
        KeyCode::Char('c') => {
            app.action_tx.send(Action::ClearFinishedDownloads).ok();
        }
        _ => {}
    }
}

fn handle_account_normal(app: &mut App_, key: KeyEvent) {
    if app.accounts.is_empty() || app.showing_login_form {
        match key.code {
            KeyCode::Char('l') | KeyCode::Char('a') => {
                app.input_mode = InputMode::LoginEmail;
                app.login_error = None;
                app.login_auth_code = tui_input::Input::default();
            }
            KeyCode::Esc if !app.accounts.is_empty() => {
                cancel_login_form(app);
            }
            _ => {}
        }
        return;
    }

    match key.code {
        KeyCode::Down | KeyCode::Char('j') => {
            let i = app.account_list_state.selected().map_or(0, |i| {
                if i >= app.accounts.len() - 1 {
                    0
                } else {
                    i + 1
                }
            });
            app.account_list_state.select(Some(i));
        }
        KeyCode::Up | KeyCode::Char('k') => {
            let i = app.account_list_state.selected().map_or(0, |i| {
                if i == 0 {
                    app.accounts.len() - 1
                } else {
                    i - 1
                }
            });
            app.account_list_state.select(Some(i));
        }
        KeyCode::Enter => {
            app.fix_account_selection();
            if let Some(selected) = app.selected_account_summary() {
                app.action_tx
                    .send(Action::SwitchAccount(selected.id.clone()))
                    .ok();
            }
        }
        KeyCode::Char('a') | KeyCode::Char('l') => {
            app.showing_login_form = true;
            app.login_email = tui_input::Input::default();
            app.login_password.clear();
            app.login_auth_code = tui_input::Input::default();
            app.login_error = None;
            app.input_mode = InputMode::LoginEmail;
        }
        KeyCode::Char('r') | KeyCode::Char('x') => {
            app.fix_account_selection();
            if let Some(selected) = app.selected_account_summary() {
                app.action_tx
                    .send(Action::RevokeAccount(selected.id.clone()))
                    .ok();
            }
        }
        _ => {}
    }
}

fn cancel_login_form(app: &mut App_) {
    app.input_mode = InputMode::Normal;
    if !app.accounts.is_empty() {
        app.showing_login_form = false;
        app.login_password.clear();
        app.login_auth_code = tui_input::Input::default();
        app.login_error = None;
    }
}

fn handle_search_input(app: &mut App_, key: KeyEvent) {
    match key.code {
        KeyCode::Enter => {
            app.input_mode = InputMode::Normal;
            app.action_tx.send(Action::SubmitSearch).ok();
        }
        KeyCode::Esc => {
            app.input_mode = InputMode::Normal;
        }
        _ => {
            app.search_input
                .handle_event(&crossterm::event::Event::Key(key));
        }
    }
}

fn handle_login_email(app: &mut App_, key: KeyEvent) {
    match key.code {
        KeyCode::Enter | KeyCode::Tab | KeyCode::Down => {
            app.input_mode = InputMode::LoginPassword;
        }
        KeyCode::BackTab | KeyCode::Up => {
            app.input_mode = InputMode::LoginAuthCode;
        }
        KeyCode::Esc => {
            cancel_login_form(app);
        }
        _ => {
            app.login_email
                .handle_event(&crossterm::event::Event::Key(key));
        }
    }
}

fn handle_login_password(app: &mut App_, key: KeyEvent) {
    match key.code {
        KeyCode::Enter => {
            app.input_mode = InputMode::Normal;
            app.action_tx.send(Action::SubmitLogin).ok();
        }
        KeyCode::Tab | KeyCode::Down => {
            app.input_mode = InputMode::LoginAuthCode;
        }
        KeyCode::BackTab | KeyCode::Up => {
            app.input_mode = InputMode::LoginEmail;
        }
        KeyCode::Esc => {
            cancel_login_form(app);
        }
        KeyCode::Backspace => {
            app.login_password.pop();
        }
        KeyCode::Char(c) => {
            app.login_password.push(c);
        }
        _ => {}
    }
}

fn handle_login_auth_code(app: &mut App_, key: KeyEvent) {
    match key.code {
        KeyCode::Enter => {
            app.input_mode = InputMode::Normal;
            app.action_tx.send(Action::SubmitLogin).ok();
        }
        KeyCode::Tab | KeyCode::Down => {
            app.input_mode = InputMode::LoginEmail;
        }
        KeyCode::BackTab | KeyCode::Up => {
            app.input_mode = InputMode::LoginPassword;
        }
        KeyCode::Esc => {
            cancel_login_form(app);
        }
        _ => {
            app.login_auth_code
                .handle_event(&crossterm::event::Event::Key(key));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use tokio::sync::mpsc::{self, UnboundedReceiver};
    use tokio_util::sync::CancellationToken;

    use ipatool_core::account_store::AccountStore;
    use ipatool_core::credential::StoreMode;
    use ipatool_core::model::{Account, AccountId, Platform, ProfileAlias};

    use super::*;
    use crate::tui::app::{ActiveTab, App_, DownloadTask, InputMode};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("ipatool-tui-{tag}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_app_with_rx() -> (App_, UnboundedReceiver<Action>) {
        let test_data_dir = unique_temp_dir("app-data");
        test_app_in_dir(&test_data_dir)
    }

    fn test_app_in_dir(test_data_dir: &Path) -> (App_, UnboundedReceiver<Action>) {
        let (action_tx, action_rx) = mpsc::unbounded_channel();
        let machine = ipatool_core::guid::MachineIdentity {
            guid: "AABBCCDDEEFF".to_string(),
            hardware_id: vec![0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF],
        };
        let cache_dir = std::env::temp_dir().join("ipatool-rs-test-cache");
        let account_store =
            Arc::new(AccountStore::open_in_with_mode(test_data_dir, StoreMode::File).unwrap());

        let (account_id, account) = match account_store.resolve(None) {
            Ok(meta) => {
                let acc = account_store.load_account(&meta.id).unwrap();
                let id = acc.as_ref().map(|_| meta.id);
                (id, acc)
            }
            Err(_) => (None, None),
        };

        let app = App_::new(
            account_store,
            machine,
            test_data_dir.to_path_buf(),
            cache_dir,
            account_id,
            account,
            action_tx,
        )
        .unwrap();

        (app, action_rx)
    }

    fn test_app() -> App_ {
        test_app_with_rx().0
    }

    fn sample_account(dsid: &str, email: &str, store_front: &str, token: &str) -> Account {
        Account {
            email: email.to_string(),
            password_token: token.to_string(),
            directory_services_id: dsid.to_string(),
            name: format!("User {dsid}"),
            store_front: store_front.to_string(),
            pod: Some("42".to_string()),
            password: Some(format!("pw-{dsid}")),
        }
    }

    fn write_ipa_with_apple_id(path: &Path, apple_id: Option<&str>) {
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let mut meta = plist::Dictionary::new();
            meta.insert("itemName".into(), plist::Value::String("Demo".into()));
            if let Some(email) = apple_id {
                meta.insert("apple-id".into(), plist::Value::String(email.into()));
            }
            let mut plist_bytes = Vec::new();
            plist::to_writer_binary(&mut plist_bytes, &meta).unwrap();
            zip.start_file("iTunesMetadata.plist", opts).unwrap();
            zip.write_all(&plist_bytes).unwrap();
            zip.finish().unwrap();
        }
        std::fs::write(path, buf.into_inner()).unwrap();
    }

    fn key(code: KeyCode, kind: KeyEventKind) -> KeyEvent {
        KeyEvent::new_with_kind(code, KeyModifiers::NONE, kind)
    }

    #[test]
    fn ignores_key_release_events() {
        let mut app = test_app();
        app.input_mode = InputMode::LoginPassword;

        handle_key(&mut app, key(KeyCode::Char('p'), KeyEventKind::Press));
        handle_key(&mut app, key(KeyCode::Char('p'), KeyEventKind::Release));

        assert_eq!(app.login_password, "p");
    }

    #[test]
    fn preserves_key_repeat_events() {
        let mut app = test_app();
        app.input_mode = InputMode::LoginPassword;

        handle_key(&mut app, key(KeyCode::Char('p'), KeyEventKind::Press));
        handle_key(&mut app, key(KeyCode::Char('p'), KeyEventKind::Repeat));

        assert_eq!(app.login_password, "pp");
    }

    #[test]
    fn ignores_key_release_events_for_navigation() {
        let (mut app, mut action_rx) = test_app_with_rx();

        handle_key(&mut app, key(KeyCode::Tab, KeyEventKind::Press));
        handle_key(&mut app, key(KeyCode::Tab, KeyEventKind::Release));

        match action_rx.try_recv() {
            Ok(Action::SwitchTab(ActiveTab::Library)) => {}
            other => panic!("expected one switch-tab action, got {other:?}"),
        }
        assert!(action_rx.try_recv().is_err());
    }

    #[test]
    fn arrow_keys_move_login_field_focus() {
        let mut app = test_app();
        app.input_mode = InputMode::LoginEmail;

        handle_key(&mut app, key(KeyCode::Down, KeyEventKind::Press));
        assert_eq!(app.input_mode, InputMode::LoginPassword);

        handle_key(&mut app, key(KeyCode::Down, KeyEventKind::Press));
        assert_eq!(app.input_mode, InputMode::LoginAuthCode);

        handle_key(&mut app, key(KeyCode::Up, KeyEventKind::Press));
        assert_eq!(app.input_mode, InputMode::LoginPassword);

        handle_key(&mut app, key(KeyCode::Up, KeyEventKind::Press));
        assert_eq!(app.input_mode, InputMode::LoginEmail);
    }

    #[test]
    fn i_key_triggers_ota_install_and_closes_ota_modal() {
        let (mut app, mut action_rx) = test_app_with_rx();
        app.search_results.push(ipatool_core::model::App {
            id: 42,
            bundle_id: "com.example.demo".into(),
            name: "Demo".into(),
            version: Some("1.0".into()),
            price: 0.0,
            extra: std::collections::HashMap::new(),
        });
        app.search_table_state.select(Some(0));

        handle_key(&mut app, key(KeyCode::Char('i'), KeyEventKind::Press));
        assert!(matches!(
            action_rx.try_recv(),
            Ok(Action::InstallSelectedFromSearch)
        ));

        app.input_mode = InputMode::OtaInstall;
        handle_key(&mut app, key(KeyCode::Char('i'), KeyEventKind::Press));
        assert!(matches!(action_rx.try_recv(), Ok(Action::CloseOtaModal)));
    }

    #[test]
    fn p_key_on_search_cycles_platform_and_r_key_on_downloads_resumes_failed_task() {
        let (mut app, mut action_rx) = test_app_with_rx();

        handle_key(&mut app, key(KeyCode::Char('p'), KeyEventKind::Press));
        assert!(matches!(
            action_rx.try_recv(),
            Ok(Action::CycleSearchPlatform)
        ));

        app.active_tab = ActiveTab::Downloads;
        app.downloads.push(DownloadTask {
            id: 7,
            account_id: AccountId::new("1").unwrap(),
            account_email: "user@example.com".into(),
            account_label: "user".into(),
            app_id: 100,
            bundle_id: "com.example.app".into(),
            app_name: "Demo".into(),
            platform: Platform::AppleTV,
            stage: DownloadStage::Failed,
            progress: 4096,
            total: 8192,
            output_path: None,
            partial_path: None,
            external_version_id: None,
            auto_install: false,
            retry_status: None,
            error: Some("connection reset".into()),
            cancel_token: CancellationToken::new(),
        });
        app.download_list_state.select(Some(0));

        handle_key(&mut app, key(KeyCode::Char('r'), KeyEventKind::Press));
        assert!(matches!(
            action_rx.try_recv(),
            Ok(Action::ResumeDownload(7))
        ));
    }

    fn tv_download(stage: DownloadStage) -> DownloadTask {
        DownloadTask {
            id: 7,
            account_id: AccountId::new("1").unwrap(),
            account_email: "user@example.com".into(),
            account_label: "user".into(),
            app_id: 100,
            bundle_id: "com.example.app".into(),
            app_name: "Demo".into(),
            platform: Platform::AppleTV,
            stage,
            progress: 0,
            total: 0,
            output_path: None,
            partial_path: None,
            external_version_id: None,
            auto_install: false,
            retry_status: None,
            error: None,
            cancel_token: CancellationToken::new(),
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        unique_temp_dir(tag)
    }

    #[test]
    fn downloading_an_app_again_joins_its_running_download() {
        let mut app = test_app();
        let data_dir = app.data_dir.clone();
        app.account = Some(ipatool_core::model::Account {
            email: "user@example.com".into(),
            password_token: "token".into(),
            directory_services_id: "1".into(),
            name: "User".into(),
            store_front: "143441-1,29".into(),
            pod: None,
            password: None,
        });
        app.account_id = Some(AccountId::new("1").unwrap());
        app.downloads.push(tv_download(DownloadStage::Downloading));

        crate::tui::enqueue_download(
            &mut app,
            "com.example.app".into(),
            "Demo".into(),
            100,
            Platform::AppleTV,
            true,
        );

        assert_eq!(app.downloads.len(), 1);
        assert_eq!(app.next_download_id, 0);
        assert!(app.downloads[0].auto_install);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn removing_a_stopped_download_deletes_its_resolved_partial_file() {
        let dir = temp_dir("partial");
        let partial = dir.join("com.example.app_appletv_42_1.0.ipa.partial");
        std::fs::write(&partial, b"bytes").unwrap();
        let mut app = test_app();
        let data_dir = app.data_dir.clone();
        app.downloads.push(tv_download(DownloadStage::Failed));

        crate::tui::process_action(
            &mut app,
            Action::DownloadResolved {
                id: 7,
                partial_path: partial.clone(),
                external_version_id: Some("42".into()),
            },
        )
        .await;
        assert_eq!(app.downloads[0].external_version_id.as_deref(), Some("42"));

        crate::tui::process_action(&mut app, Action::CancelDownload(7)).await;
        assert!(app.downloads.is_empty());
        assert!(!partial.exists());

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn saved_packages_are_found_by_bundle_id_platform_and_version() {
        let dir = temp_dir("saved");
        for name in [
            "com.example.app_ipad_42_1.0.ipa",
            "com.example.app_42_1.0.ipa.partial",
            "com.example.app_42_2.0.ipa",
        ] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        let find =
            |platform| crate::tui::find_saved_ipa(&dir, "com.example.app", "1.0", platform, None);

        assert_eq!(find(Platform::IPhone), None);
        assert_eq!(
            find(Platform::IPad),
            Some(dir.join("com.example.app_ipad_42_1.0.ipa"))
        );

        std::fs::write(dir.join("com.example.app_latest_1.0.ipa"), b"").unwrap();
        assert_eq!(
            find(Platform::IPhone),
            Some(dir.join("com.example.app_latest_1.0.ipa"))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stale_search_results_and_errors_are_ignored_across_platform_switches() {
        let (mut app, _rx) = test_app_with_rx();
        let data_dir = app.data_dir.clone();
        app.search_seq = 2;
        app.is_loading = true;
        app.search_platform = Platform::MacOS;
        app.status_message = "Searching macOS App Store for \"xcode\"...".into();

        // Stale result from seq 1 must be ignored.
        crate::tui::process_action(
            &mut app,
            Action::SearchResults {
                seq: 1,
                apps: vec![ipatool_core::model::App {
                    id: 1,
                    bundle_id: "com.stale.ios".into(),
                    name: "Stale iOS App".into(),
                    version: Some("1.0".into()),
                    price: 0.0,
                    extra: std::collections::HashMap::new(),
                }],
            },
        )
        .await;
        assert!(app.is_loading);
        assert!(app.search_results.is_empty());

        // Stale error from seq 1 must also be ignored.
        crate::tui::process_action(
            &mut app,
            Action::SearchError {
                seq: 1,
                error: "stale network error".into(),
            },
        )
        .await;
        assert!(app.is_loading);
        assert_eq!(
            app.status_message,
            "Searching macOS App Store for \"xcode\"..."
        );

        // Current seq 2 result applies cleanly.
        crate::tui::process_action(
            &mut app,
            Action::SearchResults {
                seq: 2,
                apps: vec![ipatool_core::model::App {
                    id: 497799835,
                    bundle_id: "com.apple.dt.Xcode".into(),
                    name: "Xcode".into(),
                    version: Some("16.2".into()),
                    price: 0.0,
                    extra: std::collections::HashMap::new(),
                }],
            },
        )
        .await;
        assert!(!app.is_loading);
        assert_eq!(app.search_results.len(), 1);
        assert_eq!(app.search_results[0].bundle_id, "com.apple.dt.Xcode");

        // Cycling platform when input is empty aborts any in-flight search and resets `is_loading`.
        let dummy_handle = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        let abort_check = dummy_handle.abort_handle();
        app.search_task = Some(dummy_handle);
        app.is_loading = true;
        let prev_seq = app.search_seq;

        crate::tui::process_action(&mut app, Action::CycleSearchPlatform).await;
        tokio::task::yield_now().await;

        assert_eq!(app.search_seq, prev_seq + 1);
        assert!(!app.is_loading);
        assert!(app.search_task.is_none());
        assert!(abort_check.is_finished());
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn cancelling_queued_download_unblocks_immediately_while_semaphore_is_saturated() {
        let (mut app, mut rx) = test_app_with_rx();
        let data_dir = app.data_dir.clone();
        let acc = sample_account("1", "user@example.com", "143441-1,29", "token");
        let outcome = app.account_store.upsert_login(&acc, None, true).unwrap();
        app.account_id = Some(outcome.metadata.id);
        app.account = Some(acc);
        app.refresh_accounts(None);

        // Hold all 3 download permits so the newly enqueued task waits on `semaphore.acquire()`.
        let _permits = Arc::clone(&app.download_semaphore)
            .acquire_many_owned(3)
            .await
            .unwrap();

        crate::tui::enqueue_download(
            &mut app,
            "com.example.queued".into(),
            "Queued App".into(),
            999,
            Platform::IPhone,
            false,
        );
        assert_eq!(app.downloads.len(), 1);
        let task_id = app.downloads[0].id;
        assert_eq!(app.downloads[0].stage, DownloadStage::Queued);

        // Cancel the queued download while permits are still held.
        crate::tui::process_action(&mut app, Action::CancelDownload(task_id)).await;

        let action = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .expect("queued download must cancel promptly without waiting for semaphore")
            .expect("action channel open");
        assert!(matches!(action, Action::DownloadCancelled(id) if id == task_id));
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn account_list_keyboard_navigation_and_login_form_escape_preserves_active_account() {
        let dir = temp_dir("acc-nav");
        let store = AccountStore::open_in_with_mode(&dir, StoreMode::File).unwrap();
        let us = sample_account("111", "alice@example.com", "143441-1,29", "tok-us");
        let jp = sample_account("222", "bob@example.jp", "143462-9,29", "tok-jp");
        let uk = sample_account("333", "carol@example.co.uk", "143444-2,29", "tok-uk");
        store
            .upsert_login(&us, Some(ProfileAlias::new("us").unwrap()), true)
            .unwrap();
        store
            .upsert_login(&jp, Some(ProfileAlias::new("jp").unwrap()), false)
            .unwrap();
        store
            .upsert_login(&uk, Some(ProfileAlias::new("uk").unwrap()), false)
            .unwrap();

        let (mut app, mut rx) = test_app_in_dir(&dir);
        app.active_tab = ActiveTab::Account;
        assert!(!app.showing_login_form);
        assert_eq!(app.accounts.len(), 3);
        assert_eq!(app.account_list_state.selected(), Some(0));

        // j / Down wrap-around navigation
        handle_key(&mut app, key(KeyCode::Char('j'), KeyEventKind::Press));
        assert_eq!(app.account_list_state.selected(), Some(1));
        handle_key(&mut app, key(KeyCode::Down, KeyEventKind::Press));
        assert_eq!(app.account_list_state.selected(), Some(2));
        handle_key(&mut app, key(KeyCode::Char('j'), KeyEventKind::Press));
        assert_eq!(app.account_list_state.selected(), Some(0));

        // k / Up wrap-around navigation
        handle_key(&mut app, key(KeyCode::Char('k'), KeyEventKind::Press));
        assert_eq!(app.account_list_state.selected(), Some(2));
        handle_key(&mut app, key(KeyCode::Up, KeyEventKind::Press));
        assert_eq!(app.account_list_state.selected(), Some(1));

        // Enter emits SwitchAccount for highlighted item ("222")
        handle_key(&mut app, key(KeyCode::Enter, KeyEventKind::Press));
        match rx.try_recv() {
            Ok(Action::SwitchAccount(id)) => assert_eq!(id.as_str(), "222"),
            other => panic!("expected SwitchAccount(222), got {other:?}"),
        }

        // r and x emit RevokeAccount for highlighted item ("222")
        handle_key(&mut app, key(KeyCode::Char('r'), KeyEventKind::Press));
        match rx.try_recv() {
            Ok(Action::RevokeAccount(id)) => assert_eq!(id.as_str(), "222"),
            other => panic!("expected RevokeAccount(222) on r, got {other:?}"),
        }
        handle_key(&mut app, key(KeyCode::Char('x'), KeyEventKind::Press));
        match rx.try_recv() {
            Ok(Action::RevokeAccount(id)) => assert_eq!(id.as_str(), "222"),
            other => panic!("expected RevokeAccount(222) on x, got {other:?}"),
        }

        // Pressing `a` opens login form without losing current active account ("111").
        handle_key(&mut app, key(KeyCode::Char('a'), KeyEventKind::Press));
        assert!(app.showing_login_form);
        assert_eq!(app.input_mode, InputMode::LoginEmail);
        handle_key(&mut app, key(KeyCode::Char('n'), KeyEventKind::Press));
        handle_key(&mut app, key(KeyCode::Tab, KeyEventKind::Press));
        assert_eq!(app.input_mode, InputMode::LoginPassword);
        handle_key(&mut app, key(KeyCode::Char('s'), KeyEventKind::Press));
        assert_eq!(app.login_password, "s");

        // Pressing `Esc` cancels login form, clears partial password, and preserves active account.
        handle_key(&mut app, key(KeyCode::Esc, KeyEventKind::Press));
        assert!(!app.showing_login_form);
        assert_eq!(app.input_mode, InputMode::Normal);
        assert!(app.login_password.is_empty());
        assert_eq!(app.account_id.as_ref().map(AccountId::as_str), Some("111"));
        assert_eq!(
            app.account.as_ref().map(|a| a.email.as_str()),
            Some("alice@example.com")
        );

        // Pressing `l` also opens login form and `Esc` from Email returns to list cleanly.
        handle_key(&mut app, key(KeyCode::Char('l'), KeyEventKind::Press));
        assert!(app.showing_login_form);
        assert_eq!(app.input_mode, InputMode::LoginEmail);
        handle_key(&mut app, key(KeyCode::Esc, KeyEventKind::Press));
        assert!(!app.showing_login_form);
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.account_id.as_ref().map(AccountId::as_str), Some("111"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn switch_account_persists_active_isolates_session_pool_updates_country_and_cancels_stale_search()
     {
        let dir = temp_dir("switch-acc");
        let store = AccountStore::open_in_with_mode(&dir, StoreMode::File).unwrap();
        let us = sample_account("111", "alice@example.com", "143441-1,29", "tok-us");
        let jp = sample_account("222", "bob@example.jp", "143462-9,29", "tok-jp");
        let id_us = store
            .upsert_login(&us, Some(ProfileAlias::new("us").unwrap()), true)
            .unwrap()
            .metadata
            .id;
        let id_jp = store
            .upsert_login(&jp, Some(ProfileAlias::new("jp").unwrap()), false)
            .unwrap()
            .metadata
            .id;

        let (mut app, _rx) = test_app_in_dir(&dir);
        assert_eq!(app.account_id.as_ref(), Some(&id_us));
        assert_eq!(app.search_country, "US");
        assert!(app.clients.contains_key(&id_us));

        // Simulate an in-flight US search task with `seq = 10`.
        let inflight = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        let abort_handle = inflight.abort_handle();
        app.search_seq = 10;
        app.search_task = Some(inflight);
        app.is_loading = true;

        // Switch active account to JP (`222`).
        crate::tui::process_action(&mut app, Action::SwitchAccount(id_jp.clone())).await;
        tokio::task::yield_now().await;

        assert_eq!(app.account_store.active_account_id(), Some(id_jp.clone()));
        assert_eq!(app.account_id.as_ref(), Some(&id_jp));
        assert_eq!(
            app.account.as_ref().map(|a| a.email.as_str()),
            Some("bob@example.jp")
        );
        assert_eq!(app.search_country, "JP");

        // Stale search task must be cancelled and stale `seq = 10` results dropped.
        assert!(abort_handle.is_finished());
        assert!(!app.is_loading);
        assert_eq!(app.search_seq, 11);
        crate::tui::process_action(
            &mut app,
            Action::SearchResults {
                seq: 10,
                apps: vec![ipatool_core::model::App {
                    id: 1,
                    bundle_id: "com.us.only".into(),
                    name: "US Stale Result".into(),
                    version: Some("1.0".into()),
                    price: 0.0,
                    extra: std::collections::HashMap::new(),
                }],
            },
        )
        .await;
        assert!(app.search_results.is_empty());

        // Session pool holds isolated AppleClients per AccountId sharing machine/ADI/SharedAmdState.
        let c_us = Arc::clone(app.clients.get(&id_us).expect("US client cached"));
        let c_jp = Arc::clone(app.clients.get(&id_jp).expect("JP client cached"));
        assert!(!Arc::ptr_eq(&c_us, &c_jp));
        {
            let g_us = c_us.lock().await;
            let g_jp = c_jp.lock().await;
            assert_eq!(
                g_us.account().map(|a| a.email.as_str()),
                Some("alice@example.com")
            );
            assert_eq!(
                g_jp.account().map(|a| a.email.as_str()),
                Some("bob@example.jp")
            );
            assert!(!g_us.has_custom_amd());
            assert!(!g_jp.has_custom_amd());
        }

        // Flushing cookies on exit writes isolated per-account `cookies.json` files.
        app.persist_all_session_cookies();
        assert!(app.account_store.cookie_path_for(&id_us).is_file());
        assert!(app.account_store.cookie_path_for(&id_jp).is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cross_account_background_refresh_updates_only_owning_session_client() {
        let dir = temp_dir("bg-refresh");
        let store = AccountStore::open_in_with_mode(&dir, StoreMode::File).unwrap();
        let us = sample_account("111", "alice@example.com", "143441-1,29", "old-token-us");
        let jp = sample_account("222", "bob@example.jp", "143462-9,29", "token-jp");
        let id_us = store
            .upsert_login(&us, Some(ProfileAlias::new("us").unwrap()), true)
            .unwrap()
            .metadata
            .id;
        let id_jp = store
            .upsert_login(&jp, Some(ProfileAlias::new("jp").unwrap()), false)
            .unwrap()
            .metadata
            .id;

        let (mut app, _rx) = test_app_in_dir(&dir);

        // User switches from Account 1 (US) to Account 2 (JP) while Account 1 is downloading.
        crate::tui::process_action(&mut app, Action::SwitchAccount(id_jp.clone())).await;
        assert_eq!(app.account_id.as_ref(), Some(&id_jp));

        // Account 1 re-authenticates in the background and dispatches `AccountRefreshed`.
        let refreshed_us = sample_account(
            "111",
            "alice@example.com",
            "143441-1,29",
            "renewed-token-us",
        );
        crate::tui::process_action(
            &mut app,
            Action::AccountRefreshed {
                account_id: id_us.clone(),
                account: refreshed_us,
            },
        )
        .await;

        // Active account MUST remain Account 2 (JP) untouched!
        assert_eq!(app.account_id.as_ref(), Some(&id_jp));
        assert_eq!(app.search_country, "JP");
        assert_eq!(
            app.account.as_ref().map(|a| a.email.as_str()),
            Some("bob@example.jp")
        );
        assert_eq!(
            app.account.as_ref().map(|a| a.password_token.as_str()),
            Some("token-jp")
        );

        // Meanwhile Account 1's cached session client in `app.clients` holds the renewed token.
        let us_client = app.clients.get(&id_us).unwrap().lock().await;
        assert_eq!(
            us_client.account().map(|a| a.password_token.as_str()),
            Some("renewed-token-us")
        );
        drop(us_client);

        // Refreshing the currently active account (JP) updates `app.account` as expected.
        let refreshed_jp =
            sample_account("222", "bob@example.jp", "143462-9,29", "renewed-token-jp");
        crate::tui::process_action(
            &mut app,
            Action::AccountRefreshed {
                account_id: id_jp.clone(),
                account: refreshed_jp,
            },
        )
        .await;
        assert_eq!(
            app.account.as_ref().map(|a| a.password_token.as_str()),
            Some("renewed-token-jp")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn resume_download_uses_task_original_account_and_errors_if_revoked() {
        let dir = temp_dir("resume-isolation");
        let store = AccountStore::open_in_with_mode(&dir, StoreMode::File).unwrap();
        let us = sample_account("111", "alice@example.com", "143441-1,29", "tok-us");
        let jp = sample_account("222", "bob@example.jp", "143462-9,29", "tok-jp");
        let id_us = store
            .upsert_login(&us, Some(ProfileAlias::new("us").unwrap()), true)
            .unwrap()
            .metadata
            .id;
        let id_jp = store
            .upsert_login(&jp, Some(ProfileAlias::new("jp").unwrap()), false)
            .unwrap()
            .metadata
            .id;

        let (mut app, mut rx) = test_app_in_dir(&dir);

        // Saturate semaphore so queued/resumed tasks never perform network I/O.
        let _permits = Arc::clone(&app.download_semaphore)
            .acquire_many_owned(3)
            .await
            .unwrap();

        // Start a download under Account 1 (US), then mark it Failed.
        crate::tui::enqueue_download(
            &mut app,
            "com.example.usapp".into(),
            "US App".into(),
            500,
            Platform::IPhone,
            false,
        );
        assert_eq!(app.downloads.len(), 1);
        let task_id = app.downloads[0].id;
        assert_eq!(app.downloads[0].account_id, id_us);
        assert_eq!(app.downloads[0].account_label, "us");

        crate::tui::process_action(&mut app, Action::CancelDownload(task_id)).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv()).await;
        app.downloads[0].stage = DownloadStage::Failed;

        // Switch active account to Account 2 (JP) and drop Account 1's cached client to prove
        // `ResumeDownload` reloads Account 1 from `AccountStore` instead of using Account 2.
        crate::tui::process_action(&mut app, Action::SwitchAccount(id_jp.clone())).await;
        app.clients.remove(&id_us);
        assert_eq!(app.account_id.as_ref(), Some(&id_jp));
        assert!(!app.clients.contains_key(&id_us));

        let (resolved_acc, resolved_cookie, resolved_client) =
            crate::tui::resolve_download_account_session(&mut app, &id_us)
                .expect("resolve original task account");
        assert_eq!(resolved_acc.email, "alice@example.com");
        assert_eq!(resolved_cookie, app.account_store.cookie_path_for(&id_us));
        assert!(!Arc::ptr_eq(
            &resolved_client,
            app.clients.get(&id_jp).unwrap()
        ));

        // Remove cached `id_us` again and dispatch `Action::ResumeDownload(task_id)`.
        app.clients.remove(&id_us);
        crate::tui::process_action(&mut app, Action::ResumeDownload(task_id)).await;
        assert_eq!(app.downloads[0].stage, DownloadStage::Queued);
        assert_eq!(app.downloads[0].account_id, id_us);
        assert!(
            app.clients.contains_key(&id_us),
            "ResumeDownload must reconstruct client for dl.account_id (US), keeping active account on JP"
        );
        assert_eq!(app.account_id.as_ref(), Some(&id_jp));

        // Cancel the resumed task so Account 1 has no active downloads, then revoke Account 1.
        crate::tui::process_action(&mut app, Action::CancelDownload(task_id)).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv()).await;
        app.downloads[0].stage = DownloadStage::Cancelled;

        crate::tui::process_action(&mut app, Action::RevokeAccount(id_us.clone())).await;
        assert!(!app.clients.contains_key(&id_us));

        // Attempting to resume a task whose owning account was revoked fails safely with reason.
        crate::tui::process_action(&mut app, Action::ResumeDownload(task_id)).await;
        assert_eq!(app.downloads[0].stage, DownloadStage::Failed);
        assert!(
            app.downloads[0]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("revoked"))
        );
        assert!(app.status_message.contains("revoked"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn revoke_account_blocks_active_downloads_falls_back_to_new_active_and_enters_login_when_empty()
     {
        let dir = temp_dir("revoke-acc");
        let store = AccountStore::open_in_with_mode(&dir, StoreMode::File).unwrap();
        let us = sample_account("111", "alice@example.com", "143441-1,29", "tok-us");
        let jp = sample_account("222", "bob@example.jp", "143462-9,29", "tok-jp");
        let id_us = store
            .upsert_login(&us, Some(ProfileAlias::new("us").unwrap()), true)
            .unwrap()
            .metadata
            .id;
        let id_jp = store
            .upsert_login(&jp, Some(ProfileAlias::new("jp").unwrap()), true)
            .unwrap()
            .metadata
            .id;

        let (mut app, _rx) = test_app_in_dir(&dir);
        assert_eq!(app.account_id.as_ref(), Some(&id_jp));
        assert_eq!(app.search_country, "JP");

        // Active download under JP blocks revoking JP.
        app.downloads.push(DownloadTask {
            id: 1,
            account_id: id_jp.clone(),
            account_email: "bob@example.jp".into(),
            account_label: "jp".into(),
            app_id: 88,
            bundle_id: "com.jp.game".into(),
            app_name: "JP Game".into(),
            platform: Platform::IPhone,
            stage: DownloadStage::Downloading,
            progress: 100,
            total: 1000,
            output_path: None,
            partial_path: None,
            external_version_id: None,
            auto_install: false,
            retry_status: None,
            error: None,
            cancel_token: CancellationToken::new(),
        });

        crate::tui::process_action(&mut app, Action::RevokeAccount(id_jp.clone())).await;
        assert_eq!(app.accounts.len(), 2);
        assert_eq!(app.account_id.as_ref(), Some(&id_jp));
        assert!(app.clients.contains_key(&id_jp));
        assert!(app.status_message.contains("Cannot revoke"));

        // Once the download is no longer active, revoking JP succeeds and falls back to US (`new_active`).
        app.downloads[0].stage = DownloadStage::Cancelled;
        let inflight = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        let abort_handle = inflight.abort_handle();
        app.search_task = Some(inflight);
        app.is_loading = true;

        crate::tui::process_action(&mut app, Action::RevokeAccount(id_jp.clone())).await;
        tokio::task::yield_now().await;

        assert!(!app.clients.contains_key(&id_jp));
        assert_eq!(app.accounts.len(), 1);
        assert_eq!(app.account_id.as_ref(), Some(&id_us));
        assert_eq!(app.search_country, "US");
        assert!(!app.showing_login_form);
        assert!(abort_handle.is_finished());
        assert!(!app.is_loading);

        // Revoking the last remaining account clears session state and displays the login form.
        crate::tui::process_action(&mut app, Action::RevokeAccount(id_us.clone())).await;
        assert!(app.accounts.is_empty());
        assert!(app.account.is_none());
        assert!(app.account_id.is_none());
        assert!(app.clients.is_empty());
        assert!(app.showing_login_form);
        assert_eq!(app.account_list_state.selected(), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn find_saved_ipa_and_install_verify_fairplay_account_ownership() {
        let dir = temp_dir("ipa-owner");
        let alice_ipa = dir.join("com.example.demo_42_1.0.ipa");
        write_ipa_with_apple_id(&alice_ipa, Some("  Alice@Example.com "));

        // Matching account (case-insensitive) reuses the saved IPA.
        assert_eq!(
            crate::tui::find_saved_ipa(
                &dir,
                "com.example.demo",
                "1.0",
                Platform::IPhone,
                Some("alice@example.com"),
            ),
            Some(alice_ipa.clone())
        );

        // Different account refuses to reuse Account A's FairPlay-signed IPA.
        assert_eq!(
            crate::tui::find_saved_ipa(
                &dir,
                "com.example.demo",
                "1.0",
                Platform::IPhone,
                Some("bob@example.jp"),
            ),
            None
        );

        // Unverifiable IPA (missing `apple-id`) is rejected when signed in, allowed only for guest (`None`).
        let unsigned_ipa = dir.join("com.example.unsigned_42_1.0.ipa");
        write_ipa_with_apple_id(&unsigned_ipa, None);
        assert_eq!(
            crate::tui::find_saved_ipa(
                &dir,
                "com.example.unsigned",
                "1.0",
                Platform::IPhone,
                Some("alice@example.com"),
            ),
            None
        );
        assert_eq!(
            crate::tui::find_saved_ipa(&dir, "com.example.unsigned", "1.0", Platform::IPhone, None,),
            Some(unsigned_ipa)
        );

        // `InstallSelectedFromSearch` Step 1 must NOT attach `auto_install` to Account A's active
        // download when currently signed into Account B.
        let (mut app, _rx) = test_app_with_rx();
        let data_dir = app.data_dir.clone();
        let bob = sample_account("222", "bob@example.jp", "143462-9,29", "tok-jp");
        let id_jp = app
            .account_store
            .upsert_login(&bob, Some(ProfileAlias::new("jp").unwrap()), true)
            .unwrap()
            .metadata
            .id;
        app.account_id = Some(id_jp);
        app.account = Some(bob);
        app.refresh_accounts(None);

        app.downloads.push(DownloadTask {
            id: 1,
            account_id: AccountId::new("111").unwrap(),
            account_email: "alice@example.com".into(),
            account_label: "us".into(),
            app_id: 777,
            bundle_id: "com.example.shared".into(),
            app_name: "Shared App".into(),
            platform: Platform::IPhone,
            stage: DownloadStage::Downloading,
            progress: 50,
            total: 100,
            output_path: None,
            partial_path: None,
            external_version_id: None,
            auto_install: false,
            retry_status: None,
            error: None,
            cancel_token: CancellationToken::new(),
        });
        app.search_results.push(ipatool_core::model::App {
            id: 777,
            bundle_id: "com.example.shared".into(),
            name: "Shared App".into(),
            version: Some("9.9".into()),
            price: 0.0,
            extra: std::collections::HashMap::new(),
        });
        app.search_table_state.select(Some(0));

        crate::tui::process_action(&mut app, Action::InstallSelectedFromSearch).await;
        assert!(
            !app.downloads[0].auto_install,
            "Account B must never hijack Account A's in-flight download for OTA auto-install"
        );

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn renders_multi_account_ui_badges_split_panes_and_download_labels() {
        let dir = temp_dir("ui-render");
        let store = AccountStore::open_in_with_mode(&dir, StoreMode::File).unwrap();
        let us = sample_account("111", "alice@example.com", "143441-1,29", "tok-us");
        let jp = sample_account("222", "bob@example.jp", "143462-9,29", "tok-jp");
        let id_us = store
            .upsert_login(&us, Some(ProfileAlias::new("us").unwrap()), true)
            .unwrap()
            .metadata
            .id;
        let id_jp = store.upsert_login(&jp, None, false).unwrap().metadata.id;

        let (mut app, _rx) = test_app_in_dir(&dir);
        app.active_tab = ActiveTab::Account;

        let render_to_string = |app: &mut App_, w: u16, h: u16| -> String {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| crate::tui::ui(f, app)).unwrap();
            let buf = terminal.backend().buffer();
            (0..h)
                .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        };

        // 1. Wide layout Account tab + top bar `[iPhone] [us · US]`
        let wide_account = render_to_string(&mut app, 100, 24);
        assert!(wide_account.contains("[iPhone] [us · US]"));
        assert!(wide_account.contains("* [US] us  alice@example.com"));
        assert!(wide_account.contains("[JP] bob@example.jp"));

        // 2. Narrow layout Account tab adapts without overflowing or panicking
        let narrow_account = render_to_string(&mut app, 52, 22);
        assert!(narrow_account.contains("Accounts (2)"));
        assert!(narrow_account.contains("alice@example.com"));

        // 3. Login form when accounts exist shows `Esc` back hint
        app.showing_login_form = true;
        let login_overlay = render_to_string(&mut app, 100, 24);
        assert!(login_overlay.contains("Esc"));
        app.showing_login_form = false;

        // 4. Downloads tab renders per-account short labels (`[us]`, `[bob]`)
        app.active_tab = ActiveTab::Downloads;
        app.downloads.push(DownloadTask {
            id: 1,
            account_id: id_us,
            account_email: "alice@example.com".into(),
            account_label: "us".into(),
            app_id: 10,
            bundle_id: "com.us.app".into(),
            app_name: "US App".into(),
            platform: Platform::IPhone,
            stage: DownloadStage::Downloading,
            progress: 512,
            total: 1024,
            output_path: None,
            partial_path: None,
            external_version_id: None,
            auto_install: false,
            retry_status: None,
            error: None,
            cancel_token: CancellationToken::new(),
        });
        app.downloads.push(DownloadTask {
            id: 2,
            account_id: id_jp,
            account_email: "bob@example.jp".into(),
            account_label: "bob".into(),
            app_id: 20,
            bundle_id: "com.jp.app".into(),
            app_name: "JP App".into(),
            platform: Platform::IPad,
            stage: DownloadStage::Complete,
            progress: 1024,
            total: 1024,
            output_path: None,
            partial_path: None,
            external_version_id: None,
            auto_install: false,
            retry_status: None,
            error: None,
            cancel_token: CancellationToken::new(),
        });
        let downloads_view = render_to_string(&mut app, 100, 24);
        assert!(downloads_view.contains("[us]"));
        assert!(downloads_view.contains("[bob]"));

        // 5. Guest top bar when signed out
        app.account = None;
        app.account_id = None;
        let guest_view = render_to_string(&mut app, 100, 24);
        assert!(guest_view.contains("[iPhone] [US] [Guest]"));

        // 6. Account tab when credentials failed to load (`app.account_id == None`, even though
        //    `summary.active == true` in `accounts.json`) MUST NOT claim `* Active Session`.
        app.active_tab = ActiveTab::Account;
        let unloaded_account_view = render_to_string(&mut app, 100, 24);
        assert!(!unloaded_account_view.contains("* Active Session"));
        assert!(!unloaded_account_view.contains("* [US]"));
        assert!(unloaded_account_view.contains("Saved Account (press Enter to switch)"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_saved_ipa_recognizes_account_isolated_and_legacy_names_without_cross_platform_false_matches()
     {
        let dir = temp_dir("saved-account-isolated");

        // Account-isolated iPad IPA must NOT match an iPhone lookup (`middle = "ipad_111_42"`).
        let ipad_isolated = dir.join("com.example.app_ipad_111_42_1.0.ipa");
        write_ipa_with_apple_id(&ipad_isolated, Some("alice@example.com"));
        assert_eq!(
            crate::tui::find_saved_ipa(
                &dir,
                "com.example.app",
                "1.0",
                Platform::IPhone,
                Some("alice@example.com"),
            ),
            None
        );
        assert_eq!(
            crate::tui::find_saved_ipa(
                &dir,
                "com.example.app",
                "1.0",
                Platform::IPad,
                Some("alice@example.com"),
            ),
            Some(ipad_isolated)
        );

        // Sibling bundle IDs sharing an underscore prefix (e.g. `com.example.app_lite`) must NOT
        // falsely match `com.example.app`, even when licensed to the same Apple ID.
        let sibling_isolated = dir.join("com.example.app_lite_111_850000_1.0.ipa");
        let sibling_legacy = dir.join("com.example.app_lite_850000_1.0.ipa");
        write_ipa_with_apple_id(&sibling_isolated, Some("carol@example.com"));
        write_ipa_with_apple_id(&sibling_legacy, Some("carol@example.com"));
        assert_eq!(
            crate::tui::find_saved_ipa(
                &dir,
                "com.example.app",
                "1.0",
                Platform::IPhone,
                Some("carol@example.com"),
            ),
            None
        );

        // Two different accounts saving the same app + version in the same directory:
        // `find_saved_ipa` skips Account A's file and finds Account B's FairPlay-matching file
        // (including deterministic `email_<hash>` AccountIds).
        let alice_iphone = dir.join("com.example.app_111_850000_1.0.ipa");
        let bob_iphone = dir.join("com.example.app_email_a1b2c3d4e5f60708_850000_1.0.ipa");
        write_ipa_with_apple_id(&alice_iphone, Some("alice@example.com"));
        write_ipa_with_apple_id(&bob_iphone, Some("bob@example.jp"));

        assert_eq!(
            crate::tui::find_saved_ipa(
                &dir,
                "com.example.app",
                "1.0",
                Platform::IPhone,
                Some("alice@example.com"),
            ),
            Some(alice_iphone)
        );
        assert_eq!(
            crate::tui::find_saved_ipa(
                &dir,
                "com.example.app",
                "1.0",
                Platform::IPhone,
                Some("bob@example.jp"),
            ),
            Some(bob_iphone)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn tui_download_guards_allow_cross_account_concurrency_block_same_account_resume_race_protect_shared_partial_and_evict_overwritten_complete()
     {
        let dir = temp_dir("dl-guards");
        let store = AccountStore::open_in_with_mode(&dir, StoreMode::File).unwrap();
        let us = sample_account("111", "alice@example.com", "143441-1,29", "tok-us");
        let jp = sample_account("222", "bob@example.jp", "143462-9,29", "tok-jp");
        let id_us = store
            .upsert_login(&us, Some(ProfileAlias::new("us").unwrap()), true)
            .unwrap()
            .metadata
            .id;
        let id_jp = store
            .upsert_login(&jp, Some(ProfileAlias::new("jp").unwrap()), false)
            .unwrap()
            .metadata
            .id;

        let (mut app, _rx) = test_app_in_dir(&dir);
        // Saturate semaphore so workers stay cleanly in `Queued` without network calls.
        let _permits = Arc::clone(&app.download_semaphore)
            .acquire_many_owned(3)
            .await
            .unwrap();

        // 1. Account A (`111`) enqueues app 900; switching to Account B (`222`) allows Account B
        //    to enqueue app 900 concurrently because `default_download_dest` isolates paths by AccountId.
        crate::tui::enqueue_download(
            &mut app,
            "com.example.dual".into(),
            "Dual App".into(),
            900,
            Platform::IPhone,
            false,
        );
        assert_eq!(app.downloads.len(), 1);
        crate::tui::process_action(&mut app, Action::SwitchAccount(id_jp.clone())).await;
        crate::tui::enqueue_download(
            &mut app,
            "com.example.dual".into(),
            "Dual App".into(),
            900,
            Platform::IPhone,
            false,
        );
        assert_eq!(app.downloads.len(), 2);
        assert_eq!(app.downloads[0].account_id, id_us);
        assert_eq!(app.downloads[1].account_id, id_jp);

        // 2. If a Failed task exists for the SAME `(app_id, platform, account_id)` while an active
        //    task for that account is already running, `ResumeDownload` must reject the duplicate!
        let shared_part = dir.join("com.example.dual_111_42_1.0.ipa.partial");
        std::fs::write(&shared_part, b"partial-bytes").unwrap();
        app.downloads.push(DownloadTask {
            id: 99,
            account_id: id_us.clone(),
            account_email: "alice@example.com".into(),
            account_label: "us".into(),
            app_id: 900,
            bundle_id: "com.example.dual".into(),
            app_name: "Dual App".into(),
            platform: Platform::IPhone,
            stage: DownloadStage::Failed,
            progress: 13,
            total: 100,
            output_path: None,
            partial_path: Some(shared_part.clone()),
            external_version_id: Some("42".into()),
            auto_install: false,
            retry_status: None,
            error: Some("network drop".into()),
            cancel_token: CancellationToken::new(),
        });

        crate::tui::process_action(&mut app, Action::ResumeDownload(99)).await;
        assert_eq!(
            app.download_by_id_mut(99).unwrap().stage,
            DownloadStage::Failed,
            "ResumeDownload must not start a second concurrent writer for the same account+app"
        );
        assert!(app.status_message.contains("already downloading"));

        // 3. `CancelDownload(99)` while task 0 (same `(app_id, platform, account_id)`, `partial_path == None`)
        //    is still active removes list entry 99 WITHOUT deleting `shared_part` on disk!
        crate::tui::process_action(&mut app, Action::CancelDownload(99)).await;
        assert!(app.download_by_id_mut(99).is_none());
        assert!(
            shared_part.is_file(),
            "CancelDownload must preserve .partial when a sibling active task for the same account+app is queued"
        );

        // 4. `DownloadComplete` evicts older `Complete` entries sharing the exact same `output_path`
        //    while keeping Account B's distinct `output_path` intact.
        let out_us = dir.join("com.example.dual_111_42_1.0.ipa");
        let out_jp = dir.join("com.example.dual_222_42_1.0.ipa");
        app.downloads.insert(
            0,
            DownloadTask {
                id: 50,
                account_id: id_us.clone(),
                account_email: "alice@example.com".into(),
                account_label: "us".into(),
                app_id: 900,
                bundle_id: "com.example.dual".into(),
                app_name: "Dual App (old)".into(),
                platform: Platform::IPhone,
                stage: DownloadStage::Complete,
                progress: 100,
                total: 100,
                output_path: Some(out_us.clone()),
                partial_path: None,
                external_version_id: Some("42".into()),
                auto_install: false,
                retry_status: None,
                error: None,
                cancel_token: CancellationToken::new(),
            },
        );
        let us_active_id = app
            .downloads
            .iter()
            .find(|d| d.id != 50 && d.account_id == id_us)
            .unwrap()
            .id;
        let jp_active_id = app
            .downloads
            .iter()
            .find(|d| d.account_id == id_jp)
            .unwrap()
            .id;

        crate::tui::process_action(
            &mut app,
            Action::DownloadComplete {
                id: jp_active_id,
                path: out_jp.clone(),
            },
        )
        .await;
        assert!(app.download_by_id_mut(50).is_some());

        crate::tui::process_action(
            &mut app,
            Action::DownloadComplete {
                id: us_active_id,
                path: out_us.clone(),
            },
        )
        .await;
        assert!(
            app.download_by_id_mut(50).is_none(),
            "stale Complete entry pointing to overwritten output_path must be evicted"
        );
        assert!(app.download_by_id_mut(us_active_id).is_some());
        assert!(app.download_by_id_mut(jp_active_id).is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn main_loop_actions_and_exit_cookie_flush_never_block_when_client_mutex_is_held() {
        let dir = temp_dir("nonblocking-loop");
        let store = AccountStore::open_in_with_mode(&dir, StoreMode::File).unwrap();
        let us = sample_account("111", "alice@example.com", "143441-1,29", "tok-us");
        let jp = sample_account("222", "bob@example.jp", "143462-9,29", "tok-jp");
        let id_us = store
            .upsert_login(&us, Some(ProfileAlias::new("us").unwrap()), true)
            .unwrap()
            .metadata
            .id;
        let id_jp = store
            .upsert_login(&jp, Some(ProfileAlias::new("jp").unwrap()), false)
            .unwrap()
            .metadata
            .id;

        let (mut app, _rx) = test_app_in_dir(&dir);
        let c_us = app.session_client_for(&id_us, &us).unwrap();
        let c_jp = app.session_client_for(&id_jp, &jp).unwrap();

        // Hold BOTH session client locks to simulate long-running background network/SAP operations.
        let _guard_us = c_us.lock().await;
        let _guard_jp = c_jp.lock().await;

        let fast = std::time::Duration::from_millis(200);

        tokio::time::timeout(
            fast,
            crate::tui::process_action(
                &mut app,
                Action::AccountRefreshed {
                    account_id: id_us.clone(),
                    account: sample_account("111", "alice@example.com", "143441-1,29", "tok-us-2"),
                },
            ),
        )
        .await
        .expect("AccountRefreshed must not block on held client lock");
        assert_eq!(
            app.account.as_ref().map(|a| a.password_token.as_str()),
            Some("tok-us-2")
        );

        tokio::time::timeout(
            fast,
            crate::tui::process_action(&mut app, Action::SwitchAccount(id_jp.clone())),
        )
        .await
        .expect("SwitchAccount must not block on held client lock");
        assert_eq!(app.account_id.as_ref(), Some(&id_jp));

        tokio::time::timeout(
            fast,
            crate::tui::process_action(&mut app, Action::RevokeAccount(id_jp.clone())),
        )
        .await
        .expect("RevokeAccount fallback must not block on held client lock");
        assert_eq!(app.account_id.as_ref(), Some(&id_us));

        // Synchronous `persist_all_session_cookies()` returns immediately via `try_lock()`.
        app.persist_all_session_cookies();

        drop(_guard_us);
        drop(_guard_jp);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
