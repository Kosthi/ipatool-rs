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

    if app.input_mode == InputMode::VersionPicker {
        handle_version_picker(app, key);
        return;
    }

    match &app.input_mode {
        InputMode::SearchInput => handle_search_input(app, key),
        InputMode::LibraryFilterInput => handle_library_filter_input(app, key),
        InputMode::LoginEmail => handle_login_email(app, key),
        InputMode::LoginPassword => handle_login_password(app, key),
        InputMode::LoginAuthCode => handle_login_auth_code(app, key),
        InputMode::Normal => handle_normal(app, key),
        InputMode::Popup(_) | InputMode::OtaInstall | InputMode::VersionPicker => unreachable!(),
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
            ActiveTab::Library => handle_library_normal(app, key),
            ActiveTab::Downloads => handle_downloads_normal(app, key),
            ActiveTab::Account => handle_account_normal(app, key),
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
                        external_version_id: None,
                        is_latest: true,
                        version_label: None,
                        auto_install: false,
                    })
                    .ok();
            }
        }
        KeyCode::Char('v') => {
            if app.selected_app().is_some() {
                app.action_tx.send(Action::OpenVersionPicker).ok();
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
                        app: selected.clone(),
                        platform: app.search_platform,
                    })
                    .ok();
            }
        }
        _ => {}
    }
}

fn handle_library_normal(app: &mut App_, key: KeyEvent) {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('d') => app.move_library_selection(10, false),
            KeyCode::Char('u') => app.move_library_selection(-10, false),
            _ => {}
        }
        return;
    }

    match key.code {
        KeyCode::Char('/') | KeyCode::Char('s') => {
            if app.account.is_some() {
                app.input_mode = InputMode::LibraryFilterInput;
            }
        }
        KeyCode::Char('r') => {
            app.action_tx.send(Action::RefreshLibrary).ok();
        }
        KeyCode::Char('f') => {
            app.action_tx.send(Action::CycleLibraryPlatformFilter).ok();
        }
        KeyCode::Char('p') => {
            app.action_tx.send(Action::CycleLibraryTargetPlatform).ok();
        }
        KeyCode::Down | KeyCode::Char('j') => {
            app.move_library_selection(1, true);
        }
        KeyCode::Up | KeyCode::Char('k') => {
            app.move_library_selection(-1, true);
        }
        KeyCode::PageDown => {
            app.move_library_selection(10, false);
        }
        KeyCode::PageUp => {
            app.move_library_selection(-10, false);
        }
        KeyCode::Home | KeyCode::Char('g') => {
            if !app.filtered_library_indices().is_empty() {
                app.library_table_state.select(Some(0));
            }
        }
        KeyCode::End | KeyCode::Char('G') => {
            let len = app.filtered_library_indices().len();
            if len > 0 {
                app.library_table_state.select(Some(len - 1));
            }
        }
        KeyCode::Char('d') => {
            if let Some(selected) = app.selected_library_app() {
                let platform = app.effective_library_platform(selected);
                app.action_tx
                    .send(Action::StartDownload {
                        bundle_id: selected.bundle_id.clone(),
                        app_name: selected.name.clone(),
                        app_id: selected.id,
                        platform,
                        external_version_id: None,
                        is_latest: true,
                        version_label: None,
                        auto_install: false,
                    })
                    .ok();
            }
        }
        KeyCode::Char('v') if app.selected_library_app().is_some() => {
            app.action_tx.send(Action::OpenVersionPicker).ok();
        }
        KeyCode::Char('i') if app.selected_library_app().is_some() => {
            app.action_tx.send(Action::InstallSelectedFromLibrary).ok();
        }
        _ => {}
    }
}

fn handle_library_filter_input(app: &mut App_, key: KeyEvent) {
    match key.code {
        KeyCode::Enter => {
            app.input_mode = InputMode::Normal;
            app.clamp_library_selection();
        }
        KeyCode::Esc => {
            app.library_filter_input.reset();
            app.input_mode = InputMode::Normal;
            app.clamp_library_selection();
        }
        _ => {
            app.library_filter_input
                .handle_event(&crossterm::event::Event::Key(key));
            app.clamp_library_selection();
        }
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

fn handle_version_picker(app: &mut App_, key: KeyEvent) {
    let Some(ref mut picker) = app.version_picker else {
        app.action_tx.send(Action::CloseVersionPicker).ok();
        return;
    };

    if picker.is_filtering {
        match key.code {
            KeyCode::Enter | KeyCode::Down => {
                picker.is_filtering = false;
                picker.clamp_selection();
            }
            KeyCode::Esc => {
                picker.filter_input.reset();
                picker.is_filtering = false;
                picker.clamp_selection();
            }
            _ => {
                picker
                    .filter_input
                    .handle_event(&crossterm::event::Event::Key(key));
                picker.clamp_selection();
            }
        }
        return;
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('d') => picker.move_selection(10, false),
            KeyCode::Char('u') => picker.move_selection(-10, false),
            _ => {}
        }
        return;
    }

    match key.code {
        KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('v') => {
            app.action_tx.send(Action::CloseVersionPicker).ok();
        }
        KeyCode::Down | KeyCode::Char('j') => {
            picker.move_selection(1, true);
        }
        KeyCode::Up | KeyCode::Char('k') => {
            picker.move_selection(-1, true);
        }
        KeyCode::PageDown => {
            picker.move_selection(10, false);
        }
        KeyCode::PageUp => {
            picker.move_selection(-10, false);
        }
        KeyCode::Home | KeyCode::Char('g') => {
            picker.select_first();
        }
        KeyCode::End | KeyCode::Char('G') => {
            picker.select_last();
        }
        KeyCode::Char('/') => {
            if !picker.is_loading && !picker.versions.is_empty() {
                picker.is_filtering = true;
            }
        }
        KeyCode::Char('m') | KeyCode::Char(' ') => {
            app.action_tx
                .send(Action::ResolveSelectedVersionMetadata)
                .ok();
        }
        KeyCode::Char('r') => {
            app.action_tx.send(Action::ReloadVersionPicker).ok();
        }
        KeyCode::Enter | KeyCode::Char('d') => {
            app.action_tx
                .send(Action::DownloadSelectedFromVersionPicker {
                    auto_install: false,
                })
                .ok();
        }
        KeyCode::Char('i') => {
            app.action_tx
                .send(Action::DownloadSelectedFromVersionPicker { auto_install: true })
                .ok();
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
            downloads: Vec::new(),
            download_list_state: ListState::default(),
            download_semaphore: Arc::new(Semaphore::new(3)),
            next_download_id: 0,
            inflight_partials: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
            downloads_path: None,
            version_picker: None,
            version_picker_seq: 0,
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
            decrypt_progress: 0,
            decrypt_total: 0,
            output_path: None,
            partial_path: None,
            external_version_id: None,
            is_latest: true,
            version_label: None,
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
            decrypt_progress: 0,
            decrypt_total: 0,
            output_path: None,
            partial_path: None,
            external_version_id: None,
            is_latest: true,
            version_label: None,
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
            None,
            true,
            None,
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
            None,
            true,
            None,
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

    fn dummy_account() -> ipatool_core::model::Account {
        ipatool_core::model::Account {
            email: "user@example.com".into(),
            password_token: "token".into(),
            directory_services_id: "1".into(),
            name: "User".into(),
            store_front: "143441-1,29".into(),
            pod: None,
            password: None,
        }
    }

    fn demo_app() -> ipatool_core::model::App {
        ipatool_core::model::App {
            id: 100,
            bundle_id: "com.example.app".into(),
            name: "Demo".into(),
            version: Some("2.0".into()),
            price: 0.0,
            extra: std::collections::HashMap::new(),
        }
    }

    #[tokio::test]
    async fn v_key_opens_version_picker_and_requires_login_when_signed_out() {
        let (mut app, mut rx) = test_app_with_rx();
        app.search_results.push(demo_app());
        app.search_table_state.select(Some(0));

        handle_key(&mut app, key(KeyCode::Char('v'), KeyEventKind::Press));
        assert!(matches!(rx.try_recv(), Ok(Action::OpenVersionPicker)));

        // Without an account, OpenVersionPicker stays in Normal mode with a login prompt.
        crate::tui::process_action(&mut app, Action::OpenVersionPicker).await;
        assert_eq!(app.input_mode, InputMode::Normal);
        assert!(app.version_picker.is_none());
        assert_eq!(app.status_message, "Login required to list versions");
    }

    #[tokio::test]
    async fn version_picker_keys_navigate_filter_resolve_download_and_close() {
        use crate::tui::versions::{ResolvedVersionMeta, VersionItem, VersionPickerState};

        let (mut app, mut rx) = test_app_with_rx();
        app.account = Some(dummy_account());

        let mut picker = VersionPickerState::new(1, demo_app(), Platform::IPhone, true);
        picker.is_loading = false;
        picker.versions = vec![
            VersionItem {
                rank: 1,
                external_version_id: "830003".into(),
                initial_version_string: None,
                is_latest: true,
            },
            VersionItem {
                rank: 2,
                external_version_id: "820002".into(),
                initial_version_string: None,
                is_latest: false,
            },
            VersionItem {
                rank: 3,
                external_version_id: "810001".into(),
                initial_version_string: None,
                is_latest: false,
            },
        ];
        picker.clamp_selection();
        app.version_picker = Some(picker);
        app.version_picker_seq = 1;
        app.input_mode = InputMode::VersionPicker;

        // Navigate down with `j`, jump to end with `G`, back to top with `g`.
        handle_key(&mut app, key(KeyCode::Char('j'), KeyEventKind::Press));
        assert_eq!(
            app.version_picker
                .as_ref()
                .unwrap()
                .selected_item()
                .unwrap()
                .external_version_id,
            "820002"
        );
        handle_key(&mut app, key(KeyCode::Char('G'), KeyEventKind::Press));
        assert_eq!(
            app.version_picker
                .as_ref()
                .unwrap()
                .selected_item()
                .unwrap()
                .external_version_id,
            "810001"
        );
        handle_key(&mut app, key(KeyCode::Char('g'), KeyEventKind::Press));
        assert_eq!(
            app.version_picker
                .as_ref()
                .unwrap()
                .selected_item()
                .unwrap()
                .external_version_id,
            "830003"
        );

        // `/` enters filter mode; typing "820" narrows to 820002; Enter applies.
        handle_key(&mut app, key(KeyCode::Char('/'), KeyEventKind::Press));
        assert!(app.version_picker.as_ref().unwrap().is_filtering);
        for ch in ['8', '2', '0'] {
            handle_key(&mut app, key(KeyCode::Char(ch), KeyEventKind::Press));
        }
        handle_key(&mut app, key(KeyCode::Enter, KeyEventKind::Press));
        assert!(!app.version_picker.as_ref().unwrap().is_filtering);
        assert_eq!(
            app.version_picker
                .as_ref()
                .unwrap()
                .selected_item()
                .unwrap()
                .external_version_id,
            "820002"
        );

        // `m` dispatches metadata resolution, `r` reloads, `Enter` downloads, `i` installs, `Esc` closes.
        handle_key(&mut app, key(KeyCode::Char('m'), KeyEventKind::Press));
        assert!(matches!(
            rx.try_recv(),
            Ok(Action::ResolveSelectedVersionMetadata)
        ));

        // Simulate metadata arriving for seq 1 (and verify stale seq 99 is ignored).
        crate::tui::process_action(
            &mut app,
            Action::VersionMetadataLoaded {
                seq: 99,
                external_version_id: "820002".into(),
                metadata: ResolvedVersionMeta {
                    bundle_short_version: Some("9.9.9".into()),
                    bundle_version: None,
                    release_date: None,
                },
            },
        )
        .await;
        assert!(
            !app.version_picker
                .as_ref()
                .unwrap()
                .resolved_meta
                .contains_key("820002")
        );

        crate::tui::process_action(
            &mut app,
            Action::VersionMetadataLoaded {
                seq: 1,
                external_version_id: "820002".into(),
                metadata: ResolvedVersionMeta {
                    bundle_short_version: Some("1.5.0".into()),
                    bundle_version: Some("150".into()),
                    release_date: Some("2024-05-01T00:00:00Z".into()),
                },
            },
        )
        .await;
        assert_eq!(
            app.version_picker
                .as_ref()
                .unwrap()
                .resolved_meta
                .get("820002")
                .and_then(|m| m.bundle_short_version.as_deref()),
            Some("1.5.0")
        );

        handle_key(&mut app, key(KeyCode::Char('r'), KeyEventKind::Press));
        assert!(matches!(rx.try_recv(), Ok(Action::ReloadVersionPicker)));

        handle_key(&mut app, key(KeyCode::Enter, KeyEventKind::Press));
        assert!(matches!(
            rx.try_recv(),
            Ok(Action::DownloadSelectedFromVersionPicker {
                auto_install: false
            })
        ));

        handle_key(&mut app, key(KeyCode::Char('i'), KeyEventKind::Press));
        assert!(matches!(
            rx.try_recv(),
            Ok(Action::DownloadSelectedFromVersionPicker { auto_install: true })
        ));

        handle_key(&mut app, key(KeyCode::Esc, KeyEventKind::Press));
        assert!(matches!(rx.try_recv(), Ok(Action::CloseVersionPicker)));

        // Closing aborts any background tasks and returns to Normal mode.
        let dummy_list = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        let dummy_meta = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        let list_abort = dummy_list.abort_handle();
        let meta_abort = dummy_meta.abort_handle();
        if let Some(ref mut p) = app.version_picker {
            p.list_task = Some(dummy_list);
            p.meta_tasks.insert("810001".into(), dummy_meta);
        }

        crate::tui::process_action(&mut app, Action::CloseVersionPicker).await;
        tokio::task::yield_now().await;
        assert_eq!(app.input_mode, InputMode::Normal);
        assert!(app.version_picker.is_none());
        assert!(list_abort.is_finished());
        assert!(meta_abort.is_finished());
    }

    #[tokio::test]
    async fn older_version_downloads_coexist_with_latest_and_deduplicate_per_build() {
        use crate::tui::versions::{VersionItem, VersionPickerState};

        let (mut app, _rx) = test_app_with_rx();
        app.account = Some(dummy_account());

        // Hold all semaphore permits so spawned workers stay cleanly in `Queued` without network I/O.
        let _permits = Arc::clone(&app.download_semaphore)
            .acquire_many_owned(3)
            .await
            .unwrap();

        // 1. Start downloading Latest from Search.
        crate::tui::enqueue_download(
            &mut app,
            "com.example.app".into(),
            "Demo".into(),
            100,
            Platform::IPhone,
            None,
            true,
            None,
            false,
        );
        assert_eq!(app.downloads.len(), 1);
        assert!(app.downloads[0].is_latest);
        assert_eq!(app.downloads[0].external_version_id, None);

        // 2. Picking an older version (#810001) enqueues a separate task instead of joining Latest.
        let mut picker = VersionPickerState::new(1, demo_app(), Platform::IPhone, true);
        picker.is_loading = false;
        picker.versions = vec![
            VersionItem {
                rank: 1,
                external_version_id: "830003".into(),
                initial_version_string: None,
                is_latest: true,
            },
            VersionItem {
                rank: 2,
                external_version_id: "810001".into(),
                initial_version_string: Some("1.0".into()),
                is_latest: false,
            },
        ];
        picker.table_state.select(Some(1));
        app.version_picker = Some(picker);
        app.input_mode = InputMode::VersionPicker;

        crate::tui::process_action(
            &mut app,
            Action::DownloadSelectedFromVersionPicker {
                auto_install: false,
            },
        )
        .await;
        assert_eq!(app.input_mode, InputMode::Normal);
        assert!(app.version_picker.is_none());
        assert_eq!(app.downloads.len(), 2);
        assert!(!app.downloads[1].is_latest);
        assert_eq!(
            app.downloads[1].external_version_id.as_deref(),
            Some("810001")
        );
        assert_eq!(
            app.downloads[1].version_label.as_deref(),
            Some("v1.0 (#810001)")
        );

        // 3. Enqueuing the same older version again joins it (promoting auto_install) without adding #3.
        crate::tui::enqueue_download(
            &mut app,
            "com.example.app".into(),
            "Demo".into(),
            100,
            Platform::IPhone,
            Some("810001".into()),
            false,
            Some("v1.0 (#810001)".into()),
            true,
        );
        assert_eq!(app.downloads.len(), 2);
        assert!(app.downloads[1].auto_install);

        // 4. Enqueuing `[latest]` (#830003, is_latest = true) from Version Picker joins task #0.
        crate::tui::enqueue_download(
            &mut app,
            "com.example.app".into(),
            "Demo".into(),
            100,
            Platform::IPhone,
            Some("830003".into()),
            true,
            Some("#830003 (latest)".into()),
            true,
        );
        assert_eq!(app.downloads.len(), 2);
        assert!(app.downloads[0].auto_install);
        assert_eq!(
            app.downloads[0].version_label.as_deref(),
            Some("#830003 (latest)")
        );

        // Clean up queued workers.
        for id in [0, 1] {
            crate::tui::process_action(&mut app, Action::CancelDownload(id)).await;
        }
    }

    #[tokio::test]
    async fn macos_ota_in_version_picker_keeps_modal_open_with_hint() {
        use crate::tui::versions::{VersionItem, VersionPickerState};

        let (mut app, _rx) = test_app_with_rx();
        app.account = Some(dummy_account());

        let mut picker = VersionPickerState::new(1, demo_app(), Platform::MacOS, true);
        picker.is_loading = false;
        picker.versions = vec![VersionItem {
            rank: 1,
            external_version_id: "850001".into(),
            initial_version_string: None,
            is_latest: true,
        }];
        picker.clamp_selection();
        app.version_picker = Some(picker);
        app.input_mode = InputMode::VersionPicker;

        crate::tui::process_action(
            &mut app,
            Action::DownloadSelectedFromVersionPicker { auto_install: true },
        )
        .await;
        assert_eq!(app.input_mode, InputMode::VersionPicker);
        assert!(app.version_picker.is_some());
        assert!(app.downloads.is_empty());
        assert!(app.status_message.contains("download .pkg"));
    }

    #[test]
    fn saved_packages_are_found_by_exact_external_version_id_and_platform() {
        let dir = temp_dir("saved-vid");
        for name in [
            "com.example.app_810001_1.0.ipa",
            "com.example.app_820002_1.0.ipa.partial",
            "com.example.app_ipad_810001_1.0.ipa",
        ] {
            std::fs::write(dir.join(name), b"").unwrap();
        }

        assert_eq!(
            crate::tui::find_saved_ipa_by_version_id(
                &dir,
                "com.example.app",
                "810001",
                Platform::IPhone
            ),
            Some(dir.join("com.example.app_810001_1.0.ipa"))
        );
        assert_eq!(
            crate::tui::find_saved_ipa_by_version_id(
                &dir,
                "com.example.app",
                "810001",
                Platform::IPad
            ),
            Some(dir.join("com.example.app_ipad_810001_1.0.ipa"))
        );
        assert_eq!(
            crate::tui::find_saved_ipa_by_version_id(
                &dir,
                "com.example.app",
                "820002",
                Platform::IPhone
            ),
            None
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn library_tab_auto_loads_filters_switches_platforms_and_downloads_delisted_apps() {
        use ipatool_core::api::purchases::PurchasedApp;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let (mut app, mut rx) = test_app_with_rx();
        app.account = Some(dummy_account());

        // Switching to Library tab when logged in auto-requests RefreshLibrary once.
        crate::tui::process_action(&mut app, Action::SwitchTab(ActiveTab::Library)).await;
        assert_eq!(app.active_tab, ActiveTab::Library);
        assert!(matches!(rx.try_recv(), Ok(Action::RefreshLibrary)));

        app.library_seq = 1;
        app.library_is_loading = true;

        // Stale seq is ignored.
        crate::tui::process_action(
            &mut app,
            Action::LibraryLoaded {
                seq: 99,
                apps: Vec::new(),
            },
        )
        .await;
        assert!(app.library_is_loading);

        // Populate Library with a delisted iPhone app and a standalone Mac app.
        let owned = vec![
            PurchasedApp {
                id: 777001,
                bundle_id: "com.dotgears.flap".into(),
                name: "Flappy Bird".into(),
                version: Some("1.2".into()),
                artwork_url: None,
                purchase_date: Some("2014-01-25T00:00:00Z".into()),
                purchase_date_unix: Some(1_390_608_000),
                platforms: vec![Platform::IPhone, Platform::IPad],
            },
            PurchasedApp {
                id: 497799835,
                bundle_id: "com.apple.dt.Xcode".into(),
                name: "Xcode".into(),
                version: Some("16.2".into()),
                artwork_url: None,
                purchase_date: Some("2024-12-10T00:00:00Z".into()),
                purchase_date_unix: Some(1_733_788_800),
                platforms: vec![Platform::MacOS],
            },
        ];
        crate::tui::process_action(
            &mut app,
            Action::LibraryLoaded {
                seq: 1,
                apps: owned,
            },
        )
        .await;
        assert!(!app.library_is_loading);
        assert!(app.library_has_loaded);
        assert_eq!(app.library_apps.len(), 2);

        // Move selection to Xcode (Mac-only) and press `d`: Auto target picks Platform::MacOS!
        handle_key(&mut app, key(KeyCode::Char('j'), KeyEventKind::Press));
        handle_key(&mut app, key(KeyCode::Char('d'), KeyEventKind::Press));
        match rx.try_recv() {
            Ok(Action::StartDownload {
                app_id,
                bundle_id,
                platform,
                is_latest,
                ..
            }) => {
                assert_eq!(app_id, 497799835);
                assert_eq!(bundle_id, "com.apple.dt.Xcode");
                assert_eq!(platform, Platform::MacOS);
                assert!(is_latest);
            }
            other => panic!("expected StartDownload for Mac app, got {other:?}"),
        }

        // Filter by numeric App ID ("777001") via `/` and open VersionPicker (`v`) for delisted app.
        handle_key(&mut app, key(KeyCode::Char('/'), KeyEventKind::Press));
        assert_eq!(app.input_mode, InputMode::LibraryFilterInput);
        for ch in "777001".chars() {
            handle_key(&mut app, key(KeyCode::Char(ch), KeyEventKind::Press));
        }
        handle_key(&mut app, key(KeyCode::Enter, KeyEventKind::Press));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(
            app.selected_library_app().map(|a| a.bundle_id.as_str()),
            Some("com.dotgears.flap")
        );

        // Cycle target platform to iPad (`Auto` -> `iPhone` -> `iPad`) and press `v`.
        crate::tui::process_action(&mut app, Action::CycleLibraryTargetPlatform).await;
        crate::tui::process_action(&mut app, Action::CycleLibraryTargetPlatform).await;
        assert_eq!(app.library_target_platform, Some(Platform::IPad));

        handle_key(&mut app, key(KeyCode::Char('v'), KeyEventKind::Press));
        assert!(matches!(rx.try_recv(), Ok(Action::OpenVersionPicker)));

        // Render Library tab via TestBackend to verify layout & detail pane.
        let mut term = Terminal::new(TestBackend::new(110, 30)).unwrap();
        term.draw(|f| crate::tui::tabs::library::render(f, &mut app, f.area()))
            .unwrap();
        let screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("Flappy Bird"));
        assert!(screen.contains("777001"));
        assert!(screen.contains("iPad (.ipa) [Manual]"));
    }

    #[tokio::test]
    async fn newly_purchased_app_in_search_inserts_into_loaded_library_without_spurious_refresh() {
        use ipatool_core::api::purchases::PurchasedApp;

        let (mut app, mut rx) = test_app_with_rx();
        app.account = Some(dummy_account());

        // Pre-populate Library as already loaded.
        app.library_seq = 1;
        let initial_app = PurchasedApp {
            id: 1001,
            bundle_id: "com.existing.one".into(),
            name: "Existing App".into(),
            version: Some("1.0".into()),
            artwork_url: None,
            purchase_date: Some("2024-01-01T00:00:00Z".into()),
            purchase_date_unix: Some(1_704_067_200),
            platforms: vec![Platform::IPhone],
        };
        crate::tui::process_action(
            &mut app,
            Action::LibraryLoaded {
                seq: 1,
                apps: vec![initial_app.clone()],
            },
        )
        .await;
        assert!(app.library_has_loaded);

        // 1. User purchases a brand-new app on the Search tab -> inserted at index 0 immediately.
        let fresh_app = ipatool_core::model::App {
            id: 2002,
            bundle_id: "com.fresh.newapp".into(),
            name: "Fresh App".into(),
            version: Some("3.2.1".into()),
            price: 0.0,
            extra: std::collections::HashMap::new(),
        };
        crate::tui::process_action(
            &mut app,
            Action::LicenseAcquired {
                app: fresh_app.clone(),
                platform: Platform::IPhone,
                announce_purchase: true,
            },
        )
        .await;

        assert_eq!(app.status_message, "Purchased: Fresh App");
        assert_eq!(app.library_apps.len(), 2);
        assert_eq!(app.library_apps[0].id, 2002);
        assert_eq!(app.library_apps[0].name, "Fresh App");

        // 2. Switching back to Library does NOT trigger an automatic full DAAP refresh.
        crate::tui::process_action(&mut app, Action::SwitchTab(ActiveTab::Library)).await;
        assert!(rx.try_recv().is_err());

        // 3. Re-acquiring an already-listed app does not duplicate or mutate its platforms.
        crate::tui::process_action(
            &mut app,
            Action::LicenseAcquired {
                app: fresh_app,
                platform: Platform::AppleTV,
                announce_purchase: false,
            },
        )
        .await;
        assert_eq!(app.library_apps.len(), 2);
        assert_eq!(app.library_apps[0].platforms, vec![Platform::IPhone]);

        // 4. Manual refresh replaces the list with authoritative server data.
        app.library_seq = 2;
        let server_caught_up = PurchasedApp {
            id: 2002,
            bundle_id: "com.fresh.newapp".into(),
            name: "Fresh App".into(),
            version: Some("3.2.1".into()),
            artwork_url: None,
            purchase_date: Some("2026-12-15T14:10:00Z".into()),
            purchase_date_unix: Some(1_797_343_800),
            platforms: vec![Platform::IPhone, Platform::IPad],
        };
        crate::tui::process_action(
            &mut app,
            Action::LibraryLoaded {
                seq: 2,
                apps: vec![server_caught_up, initial_app],
            },
        )
        .await;
        assert_eq!(app.library_apps.len(), 2);
        assert_eq!(
            app.library_apps[0].platforms,
            vec![Platform::IPhone, Platform::IPad]
        );
    }

    #[test]
    fn download_history_persists_across_restarts_and_prunes_deleted_files() {
        use crate::tui::app::{DownloadStage, load_downloads_from_disk, save_downloads_to_disk};

        let dir =
            std::env::temp_dir().join(format!("ipatool-tui-dl-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let existing_ipa = dir.join("com.keep.app_100_1.0.ipa");
        std::fs::write(&existing_ipa, b"ipa-bytes").unwrap();
        let deleted_ipa = dir.join("com.gone.app_200_1.0.ipa");
        let partial_file = dir.join("com.resume.app_300_2.0.ipa.partial");
        std::fs::write(&partial_file, b"1234567890").unwrap();

        let history_path = dir.join("tui_downloads.json");
        let tasks = vec![
            DownloadTask {
                id: 0,
                app_id: 1,
                bundle_id: "com.keep.app".into(),
                app_name: "Keep App".into(),
                platform: Platform::IPhone,
                stage: DownloadStage::Complete,
                progress: 9,
                total: 9,
                decrypt_progress: 0,
                decrypt_total: 0,
                output_path: Some(existing_ipa.clone()),
                partial_path: None,
                external_version_id: Some("100".into()),
                is_latest: true,
                version_label: Some("v1.0".into()),
                auto_install: false,
                retry_status: None,
                error: None,
                cancel_token: CancellationToken::new(),
            },
            DownloadTask {
                id: 1,
                app_id: 2,
                bundle_id: "com.gone.app".into(),
                app_name: "Deleted App".into(),
                platform: Platform::IPhone,
                stage: DownloadStage::Complete,
                progress: 5,
                total: 5,
                decrypt_progress: 0,
                decrypt_total: 0,
                output_path: Some(deleted_ipa),
                partial_path: None,
                external_version_id: Some("200".into()),
                is_latest: true,
                version_label: None,
                auto_install: false,
                retry_status: None,
                error: None,
                cancel_token: CancellationToken::new(),
            },
            DownloadTask {
                id: 2,
                app_id: 3,
                bundle_id: "com.resume.app".into(),
                app_name: "Resume App".into(),
                platform: Platform::IPad,
                stage: DownloadStage::Downloading,
                progress: 4,
                total: 100,
                decrypt_progress: 0,
                decrypt_total: 0,
                output_path: None,
                partial_path: Some(partial_file.clone()),
                external_version_id: Some("300".into()),
                is_latest: false,
                version_label: Some("#300".into()),
                auto_install: true,
                retry_status: None,
                error: None,
                cancel_token: CancellationToken::new(),
            },
        ];

        save_downloads_to_disk(&history_path, &tasks);
        let reloaded = load_downloads_from_disk(&history_path);

        assert_eq!(reloaded.len(), 2);
        assert_eq!(reloaded[0].app_name, "Keep App");
        assert_eq!(reloaded[0].stage, DownloadStage::Complete);
        assert_eq!(
            reloaded[0].output_path.as_deref(),
            Some(existing_ipa.as_path())
        );

        // Active download at exit is normalized to Cancelled with refreshed partial file size.
        assert_eq!(reloaded[1].app_name, "Resume App");
        assert_eq!(reloaded[1].stage, DownloadStage::Cancelled);
        assert_eq!(reloaded[1].progress, 10);
        assert_eq!(
            reloaded[1].partial_path.as_deref(),
            Some(partial_file.as_path())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn decrypting_progress_preserves_saved_download_progress_and_cancel_cleans_decrypted() {
        let dir = temp_dir("decrypt-progress");
        let partial = dir.join("com.example.mac_macos_10_1.0.pkg.partial");
        let decrypted = ipatool_core::ipa::patch::decrypted_stage_path(&partial);
        std::fs::write(&partial, vec![0u8; 1024]).unwrap();
        std::fs::write(&decrypted, vec![0u8; 256]).unwrap();

        let mut app = test_app();
        app.downloads.push(DownloadTask {
            id: 42,
            app_id: 99,
            bundle_id: "com.example.mac".into(),
            app_name: "Mac App".into(),
            platform: Platform::MacOS,
            stage: DownloadStage::Downloading,
            progress: 1024,
            total: 1024,
            decrypt_progress: 0,
            decrypt_total: 0,
            output_path: None,
            partial_path: Some(partial.clone()),
            external_version_id: Some("10".into()),
            is_latest: true,
            version_label: None,
            auto_install: false,
            retry_status: None,
            error: None,
            cancel_token: CancellationToken::new(),
        });

        crate::tui::process_action(
            &mut app,
            Action::DownloadProgress {
                id: 42,
                stage: DownloadStage::Decrypting,
                progress: 256,
                total: 1024,
            },
        )
        .await;

        assert_eq!(app.downloads[0].stage, DownloadStage::Decrypting);
        assert_eq!(app.downloads[0].decrypt_progress, 256);
        assert_eq!(app.downloads[0].decrypt_total, 1024);
        assert_eq!(
            app.downloads[0].progress, 1024,
            "decrypt progress must not overwrite saved .partial progress"
        );
        assert_eq!(app.downloads[0].total, 1024);

        // Cancelling during decryption preserves 100% downloaded `.partial` progress.
        crate::tui::process_action(&mut app, Action::DownloadCancelled(42)).await;
        assert_eq!(app.downloads[0].stage, DownloadStage::Cancelled);
        assert_eq!(app.downloads[0].progress, 1024);
        assert_eq!(app.downloads[0].decrypt_progress, 0);

        // Removing the cancelled task deletes both `.partial` and `.partial.decrypted`.
        crate::tui::process_action(&mut app, Action::CancelDownload(42)).await;
        assert!(app.downloads.is_empty());
        assert!(!partial.exists());
        assert!(!decrypted.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
