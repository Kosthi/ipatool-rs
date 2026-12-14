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
    match key.code {
        KeyCode::Char('l') => {
            if app.account.is_none() {
                app.input_mode = InputMode::LoginEmail;
                app.login_error = None;
                app.login_auth_code = tui_input::Input::default();
            }
        }
        KeyCode::Char('r') if app.account.is_some() => {
            app.action_tx.send(Action::Logout).ok();
        }
        _ => {}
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
            app.input_mode = InputMode::Normal;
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
            app.input_mode = InputMode::Normal;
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
            app.input_mode = InputMode::Normal;
        }
        _ => {
            app.login_auth_code
                .handle_event(&crossterm::event::Event::Key(key));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use ratatui::widgets::{ListState, TableState};
    use tokio::sync::mpsc::{self, UnboundedReceiver};
    use tokio::sync::{Mutex, Semaphore};
    use tokio_util::sync::CancellationToken;
    use tui_input::Input;

    use ipatool_core::client::AppleClient;
    use ipatool_core::model::Platform;

    use super::*;
    use crate::tui::app::{ActiveTab, App_, DownloadTask, InputMode};

    fn test_app_with_rx() -> (App_, UnboundedReceiver<Action>) {
        let (action_tx, action_rx) = mpsc::unbounded_channel();
        let client = AppleClient::new(
            ipatool_core::guid::MachineIdentity {
                guid: "AABBCCDDEEFF".to_string(),
                hardware_id: vec![0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF],
            },
            None,
            std::env::temp_dir().join("ipatool-rs-test-cache"),
        )
        .unwrap();

        let app = App_ {
            active_tab: ActiveTab::Search,
            input_mode: InputMode::Normal,
            should_quit: false,
            action_tx,
            search_input: Input::default(),
            search_results: Vec::new(),
            search_table_state: TableState::default(),
            search_platform: Platform::IPhone,
            search_country: "US".to_string(),
            is_loading: false,
            selected_detail: None,
            search_seq: 0,
            search_task: None,
            downloads: Vec::new(),
            download_list_state: ListState::default(),
            download_semaphore: Arc::new(Semaphore::new(3)),
            next_download_id: 0,
            account: None,
            login_email: Input::default(),
            login_password: String::new(),
            login_auth_code: Input::default(),
            login_error: None,
            client: Arc::new(Mutex::new(client)),
            ota_session: None,
            next_ota_session_id: 0,
            closing_ota: None,
            status_message: String::new(),
        };

        (app, action_rx)
    }

    fn test_app() -> App_ {
        test_app_with_rx().0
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
        let dir = std::env::temp_dir().join(format!("ipatool-tui-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn downloading_an_app_again_joins_its_running_download() {
        let mut app = test_app();
        app.account = Some(ipatool_core::model::Account {
            email: "user@example.com".into(),
            password_token: "token".into(),
            directory_services_id: "1".into(),
            name: "User".into(),
            store_front: "143441-1,29".into(),
            pod: None,
            password: None,
        });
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
    }

    #[tokio::test]
    async fn removing_a_stopped_download_deletes_its_resolved_partial_file() {
        let dir = temp_dir("partial");
        let partial = dir.join("com.example.app_appletv_42_1.0.ipa.partial");
        std::fs::write(&partial, b"bytes").unwrap();
        let mut app = test_app();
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
        let find = |platform| crate::tui::find_saved_ipa(&dir, "com.example.app", "1.0", platform);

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
    }

    #[tokio::test]
    async fn cancelling_queued_download_unblocks_immediately_while_semaphore_is_saturated() {
        let (mut app, mut rx) = test_app_with_rx();
        app.account = Some(ipatool_core::model::Account {
            email: "user@example.com".into(),
            password_token: "token".into(),
            directory_services_id: "1".into(),
            name: "User".into(),
            store_front: "143441-1,29".into(),
            pod: None,
            password: None,
        });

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
    }
}
