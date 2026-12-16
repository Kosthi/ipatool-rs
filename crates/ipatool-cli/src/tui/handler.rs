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
        InputMode::EditAccountAlias => handle_edit_account_alias(app, key),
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

    if key.code != KeyCode::Char('r') {
        let had_pending = app.pending_revoke_account.take().is_some();
        if key.code == KeyCode::Esc {
            if had_pending {
                app.status_message = "Revoke cancelled".to_string();
            }
            return;
        }
        if had_pending {
            app.status_message.clear();
        }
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
        KeyCode::Char('e') => {
            app.fix_account_selection();
            if let Some(selected) = app.selected_account_summary() {
                let id = selected.id.clone();
                let email = selected.email.clone();
                let current_alias = selected.alias.clone().unwrap_or_default();
                app.alias_edit_target = Some(id);
                app.alias_edit_input = tui_input::Input::new(current_alias);
                app.input_mode = InputMode::EditAccountAlias;
                app.status_message = format!(
                    "Editing alias for {email} (Enter to save, empty to clear, Esc to cancel)"
                );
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
        KeyCode::Char('r') => {
            app.fix_account_selection();
            if let Some(selected) = app.selected_account_summary() {
                let id = selected.id.clone();
                let email = selected.email.clone();
                if app.pending_revoke_account.as_ref() == Some(&id) {
                    app.pending_revoke_account = None;
                    app.action_tx.send(Action::RevokeAccount(id)).ok();
                } else {
                    app.pending_revoke_account = Some(id);
                    app.status_message = format!("Press r again to revoke {email} (Esc to cancel)");
                }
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

fn handle_edit_account_alias(app: &mut App_, key: KeyEvent) {
    match key.code {
        KeyCode::Enter => {
            let alias = app.alias_edit_input.value().trim().to_string();
            let target = app.alias_edit_target.take();
            app.alias_edit_input.reset();
            app.input_mode = InputMode::Normal;
            if let Some(account_id) = target {
                app.action_tx
                    .send(Action::SaveAccountAlias { account_id, alias })
                    .ok();
            }
        }
        KeyCode::Esc => {
            app.alias_edit_target = None;
            app.alias_edit_input.reset();
            app.input_mode = InputMode::Normal;
            app.status_message = "Alias edit cancelled".to_string();
        }
        _ => {
            app.alias_edit_input
                .handle_event(&crossterm::event::Event::Key(key));
        }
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
            None,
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
            None,
            true,
            None,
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

        // `x` is NOT bound to revoke on the Account tab; `r` requires two-step confirmation.
        handle_key(&mut app, key(KeyCode::Char('x'), KeyEventKind::Press));
        assert!(rx.try_recv().is_err());
        assert!(app.pending_revoke_account.is_none());

        handle_key(&mut app, key(KeyCode::Char('r'), KeyEventKind::Press));
        assert!(rx.try_recv().is_err(), "first r must only arm confirmation");
        assert_eq!(
            app.pending_revoke_account.as_ref().map(AccountId::as_str),
            Some("222")
        );
        assert_eq!(
            app.status_message,
            "Press r again to revoke bob@example.jp (Esc to cancel)"
        );

        // Moving cursor cancels pending revoke confirmation.
        handle_key(&mut app, key(KeyCode::Char('j'), KeyEventKind::Press));
        assert!(app.pending_revoke_account.is_none());
        handle_key(&mut app, key(KeyCode::Char('k'), KeyEventKind::Press));
        assert_eq!(app.account_list_state.selected(), Some(1));

        // Esc also cancels pending revoke confirmation.
        handle_key(&mut app, key(KeyCode::Char('r'), KeyEventKind::Press));
        assert_eq!(
            app.pending_revoke_account.as_ref().map(AccountId::as_str),
            Some("222")
        );
        handle_key(&mut app, key(KeyCode::Esc, KeyEventKind::Press));
        assert!(app.pending_revoke_account.is_none());
        assert!(rx.try_recv().is_err());

        // Pressing `r` twice consecutively on the same account emits RevokeAccount.
        handle_key(&mut app, key(KeyCode::Char('r'), KeyEventKind::Press));
        assert!(rx.try_recv().is_err());
        handle_key(&mut app, key(KeyCode::Char('r'), KeyEventKind::Press));
        match rx.try_recv() {
            Ok(Action::RevokeAccount(id)) => assert_eq!(id.as_str(), "222"),
            other => panic!("expected RevokeAccount(222) on second r, got {other:?}"),
        }
        assert!(app.pending_revoke_account.is_none());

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

        // Account 1 re-authenticates in the background: the worker updates its own client under lock
        // and dispatches `AccountRefreshed`.
        let refreshed_us = sample_account(
            "111",
            "alice@example.com",
            "143441-1,29",
            "renewed-token-us",
        );
        {
            let mut us_client = app.clients.get(&id_us).unwrap().lock().await;
            us_client.set_account(refreshed_us.clone());
        }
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

        // Meanwhile Account 1's snapshot and cached session client hold the renewed token.
        assert_eq!(
            app.account_snapshots
                .get(&id_us)
                .map(|a| a.password_token.as_str()),
            Some("renewed-token-us")
        );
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
            None,
            true,
            None,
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

        let resolved = app
            .session_for(&id_us)
            .expect("resolve original task account");
        assert_eq!(resolved.account.email, "alice@example.com");
        assert_eq!(
            resolved.cookie_path,
            app.account_store.cookie_path_for(&id_us)
        );
        assert!(!Arc::ptr_eq(
            &resolved.client,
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

        // `InstallSelectedFromSearch` Step 2 must also verify FairPlay `apple-id` on completed
        // download paths (refusing to start OTA when the file on disk belongs to another Apple ID).
        let wrong_owner_ipa = dir.join("com.example.shared_222_850000_9.9.ipa");
        write_ipa_with_apple_id(&wrong_owner_ipa, Some("alice@example.com"));
        app.downloads.push(DownloadTask {
            id: 2,
            account_id: AccountId::new("222").unwrap(),
            account_email: "bob@example.jp".into(),
            account_label: "jp".into(),
            app_id: 777,
            bundle_id: "com.example.shared".into(),
            app_name: "Shared App".into(),
            platform: Platform::IPhone,
            stage: DownloadStage::Complete,
            progress: 100,
            total: 100,
            decrypt_progress: 0,
            decrypt_total: 0,
            output_path: Some(wrong_owner_ipa),
            partial_path: None,
            external_version_id: Some("850000".into()),
            is_latest: true,
            version_label: None,
            auto_install: false,
            retry_status: None,
            error: None,
            cancel_token: CancellationToken::new(),
        });
        let _permits = Arc::clone(&app.download_semaphore)
            .acquire_many_owned(3)
            .await
            .unwrap();
        let before_ota_id = app.next_ota_session_id;
        crate::tui::process_action(&mut app, Action::InstallSelectedFromSearch).await;
        assert_eq!(
            app.next_ota_session_id, before_ota_id,
            "Step 2 must not reuse a completed IPA whose FairPlay apple-id does not match current account"
        );
        for dl in &app.downloads {
            dl.cancel_token.cancel();
        }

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
        // `find_saved_ipa` skips Account A's file and finds Account B's FairPlay-matching file.
        let alice_iphone = dir.join("com.example.app_111_850000_1.0.ipa");
        let bob_iphone = dir.join("com.example.app_222_850000_1.0.ipa");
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
        //    to enqueue app 900 concurrently because `default_output_filename` isolates paths by AccountId.
        crate::tui::enqueue_download(
            &mut app,
            "com.example.dual".into(),
            "Dual App".into(),
            900,
            Platform::IPhone,
            None,
            true,
            None,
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
            None,
            true,
            None,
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
            decrypt_progress: 0,
            decrypt_total: 0,
            output_path: None,
            partial_path: Some(shared_part.clone()),
            external_version_id: Some("42".into()),
            is_latest: true,
            version_label: None,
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
                decrypt_progress: 0,
                decrypt_total: 0,
                output_path: Some(out_us.clone()),
                partial_path: None,
                external_version_id: Some("42".into()),
                is_latest: true,
                version_label: None,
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
        app.account_id = Some(AccountId::new("123").unwrap());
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
        app.account_id = Some(AccountId::new("123").unwrap());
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
        app.account_id = Some(AccountId::new("123").unwrap());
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
                Platform::IPhone,
                None,
            ),
            Some(dir.join("com.example.app_810001_1.0.ipa"))
        );
        assert_eq!(
            crate::tui::find_saved_ipa_by_version_id(
                &dir,
                "com.example.app",
                "810001",
                Platform::IPad,
                None,
            ),
            Some(dir.join("com.example.app_ipad_810001_1.0.ipa"))
        );
        assert_eq!(
            crate::tui::find_saved_ipa_by_version_id(
                &dir,
                "com.example.app",
                "820002",
                Platform::IPhone,
                None,
            ),
            None
        );

        // Account-isolated version filenames verify FairPlay `apple-id` ownership.
        let alice_isolated = dir.join("com.example.owned_111_810001_1.0.ipa");
        let bob_isolated = dir.join("com.example.owned_222_810001_1.0.ipa");
        write_ipa_with_apple_id(&alice_isolated, Some("alice@example.com"));
        write_ipa_with_apple_id(&bob_isolated, Some("bob@example.jp"));
        assert_eq!(
            crate::tui::find_saved_ipa_by_version_id(
                &dir,
                "com.example.owned",
                "810001",
                Platform::IPhone,
                Some("bob@example.jp"),
            ),
            Some(bob_isolated)
        );
        assert_eq!(
            crate::tui::find_saved_ipa_by_version_id(
                &dir,
                "com.example.owned",
                "810001",
                Platform::IPhone,
                Some("carol@example.org"),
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
        app.account_id = Some(AccountId::new("123").unwrap());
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
        let active_id = AccountId::new("123").unwrap();
        let other_id = AccountId::new("999").unwrap();
        app.account_id = Some(active_id.clone());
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
                account_id: active_id.clone(),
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

        // 1b. A background license acquired under ANOTHER account does NOT pollute active Library.
        let other_app = ipatool_core::model::App {
            id: 3003,
            bundle_id: "com.other.accountapp".into(),
            name: "Other Account App".into(),
            version: Some("1.0".into()),
            price: 0.0,
            extra: std::collections::HashMap::new(),
        };
        crate::tui::process_action(
            &mut app,
            Action::LicenseAcquired {
                account_id: other_id,
                app: other_app,
                platform: Platform::IPhone,
                announce_purchase: false,
            },
        )
        .await;
        assert_eq!(app.library_apps.len(), 2);

        // 2. Switching back to Library does NOT trigger an automatic full DAAP refresh.
        crate::tui::process_action(&mut app, Action::SwitchTab(ActiveTab::Library)).await;
        assert!(rx.try_recv().is_err());

        // 3. Re-acquiring an already-listed app does not duplicate or mutate its platforms.
        crate::tui::process_action(
            &mut app,
            Action::LicenseAcquired {
                account_id: active_id,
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
        let acc_us = AccountId::new("1001").unwrap();
        let acc_jp = AccountId::new("2002").unwrap();
        let tasks = vec![
            DownloadTask {
                id: 0,
                account_id: acc_us.clone(),
                account_email: "alice@example.com".into(),
                account_label: "us".into(),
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
                account_id: acc_us.clone(),
                account_email: "alice@example.com".into(),
                account_label: "us".into(),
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
                account_id: acc_jp.clone(),
                account_email: "bob@example.jp".into(),
                account_label: "jp".into(),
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
        let reloaded = load_downloads_from_disk(&history_path, &[]);

        assert_eq!(reloaded.len(), 2);
        assert_eq!(reloaded[0].app_name, "Keep App");
        assert_eq!(reloaded[0].account_id, acc_us);
        assert_eq!(reloaded[0].account_label, "us");
        assert_eq!(reloaded[0].stage, DownloadStage::Complete);
        assert_eq!(
            reloaded[0].output_path.as_deref(),
            Some(existing_ipa.as_path())
        );

        // Active download at exit is normalized to Cancelled with refreshed partial file size
        // and keeps its original account binding.
        assert_eq!(reloaded[1].app_name, "Resume App");
        assert_eq!(reloaded[1].account_id, acc_jp);
        assert_eq!(reloaded[1].account_label, "jp");
        assert_eq!(reloaded[1].stage, DownloadStage::Cancelled);
        assert_eq!(reloaded[1].progress, 10);
        assert_eq!(
            reloaded[1].partial_path.as_deref(),
            Some(partial_file.as_path())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn inline_alias_edit_updates_accounts_and_download_labels_clears_on_empty_and_reports_conflicts()
     {
        let dir = temp_dir("alias-edit");
        let store = AccountStore::open_in_with_mode(&dir, StoreMode::File).unwrap();
        let us = sample_account("111", "alice@example.com", "143441-1,29", "tok-us");
        let jp = sample_account("222", "bob@example.jp", "143462-9,29", "tok-jp");
        let id_us = store
            .upsert_login(&us, Some(ProfileAlias::new("us").unwrap()), true)
            .unwrap()
            .metadata
            .id;
        let id_jp = store.upsert_login(&jp, None, false).unwrap().metadata.id;

        let (mut app, mut rx) = test_app_in_dir(&dir);
        app.active_tab = ActiveTab::Account;
        app.downloads.push(DownloadTask {
            id: 0,
            account_id: id_jp.clone(),
            account_email: "bob@example.jp".into(),
            account_label: "bob".into(),
            app_id: 42,
            bundle_id: "com.jp.app".into(),
            app_name: "JP App".into(),
            platform: Platform::IPhone,
            stage: DownloadStage::Cancelled,
            progress: 0,
            total: 100,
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
        });

        // Select JP account (`222`), press `e`, type `"japan"`, press `Enter`.
        handle_key(&mut app, key(KeyCode::Char('j'), KeyEventKind::Press));
        assert_eq!(app.selected_account_summary().map(|s| &s.id), Some(&id_jp));
        handle_key(&mut app, key(KeyCode::Char('e'), KeyEventKind::Press));
        assert_eq!(app.input_mode, InputMode::EditAccountAlias);
        for ch in "japan".chars() {
            handle_key(&mut app, key(KeyCode::Char(ch), KeyEventKind::Press));
        }

        // Verify terminal cursor aligns exactly with `]` at end and `'j'` after Home
        // (and tracks the wrapped row on narrow terminals).
        for (width, height) in [(100, 24), (56, 24)] {
            let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
            term.draw(|f| crate::tui::ui(f, &mut app)).unwrap();
            let pos = term.get_cursor_position().unwrap();
            assert_eq!(
                term.backend()
                    .buffer()
                    .cell((pos.x, pos.y))
                    .unwrap()
                    .symbol(),
                "]",
                "end cursor must sit directly on closing ']' at width {width}"
            );
        }
        handle_key(&mut app, key(KeyCode::Home, KeyEventKind::Press));
        {
            let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
            term.draw(|f| crate::tui::ui(f, &mut app)).unwrap();
            let pos = term.get_cursor_position().unwrap();
            assert_eq!(
                term.backend()
                    .buffer()
                    .cell((pos.x, pos.y))
                    .unwrap()
                    .symbol(),
                "j",
                "Home cursor must sit directly on first character 'j'"
            );
        }
        handle_key(&mut app, key(KeyCode::End, KeyEventKind::Press));

        handle_key(&mut app, key(KeyCode::Enter, KeyEventKind::Press));
        assert_eq!(app.input_mode, InputMode::Normal);
        let action = rx.try_recv().expect("expected SaveAccountAlias");
        crate::tui::process_action(&mut app, action).await;

        assert_eq!(
            app.accounts
                .iter()
                .find(|a| a.id == id_jp)
                .and_then(|a| a.alias.as_deref()),
            Some("japan")
        );
        assert_eq!(app.downloads[0].account_label, "japan");

        // Conflicting alias `"us"` leaves `"japan"` intact and reports error in status bar.
        crate::tui::process_action(
            &mut app,
            Action::SaveAccountAlias {
                account_id: id_jp.clone(),
                alias: "US".into(),
            },
        )
        .await;
        assert!(app.status_message.contains("already in use"));
        assert_eq!(app.downloads[0].account_label, "japan");

        // Empty alias clears it and reverts download label back to email short label `"bob"`.
        crate::tui::process_action(
            &mut app,
            Action::SaveAccountAlias {
                account_id: id_jp.clone(),
                alias: "   ".into(),
            },
        )
        .await;
        assert!(
            app.accounts
                .iter()
                .find(|a| a.id == id_jp)
                .and_then(|a| a.alias.as_deref())
                .is_none()
        );
        assert_eq!(app.downloads[0].account_label, "bob");
        assert_eq!(id_us.as_str(), "111");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn switching_storefront_clears_search_and_retriggers_query_and_guards_input_modes() {
        use crate::tui::versions::VersionPickerState;

        let dir = temp_dir("country-resync");
        let store = AccountStore::open_in_with_mode(&dir, StoreMode::File).unwrap();
        let us = sample_account("111", "alice@example.com", "143441-1,29", "tok-us");
        let jp = sample_account("222", "bob@example.jp", "143462-9,29", "tok-jp");
        let _id_us = store.upsert_login(&us, None, true).unwrap().metadata.id;
        let id_jp = store.upsert_login(&jp, None, false).unwrap().metadata.id;

        let (mut app, mut rx) = test_app_in_dir(&dir);
        app.search_input = tui_input::Input::new("Monster".into());
        app.search_results.push(demo_app());
        app.search_table_state.select(Some(0));
        app.selected_detail = Some(demo_app());
        app.version_picker = Some(VersionPickerState::new(
            1,
            demo_app(),
            Platform::IPhone,
            true,
        ));
        app.input_mode = InputMode::VersionPicker;

        // Switching US -> JP while on Account tab clears old US results/detail, resets VersionPicker
        // input mode to Normal, queues SubmitSearch for the non-empty query, and preserves the
        // account switch status message when background search results arrive off-tab.
        app.active_tab = ActiveTab::Account;
        crate::tui::process_action(&mut app, Action::SwitchAccount(id_jp.clone())).await;
        assert_eq!(app.search_country, "JP");
        assert!(app.search_results.is_empty());
        assert!(app.search_table_state.selected().is_none());
        assert!(app.selected_detail.is_none());
        assert_eq!(app.input_mode, InputMode::Normal);
        assert!(matches!(rx.try_recv(), Ok(Action::SubmitSearch)));
        assert!(app.status_message.contains("Switched to account"));
        let switch_msg = app.status_message.clone();
        let search_seq = app.search_seq;
        crate::tui::process_action(
            &mut app,
            Action::SearchResults {
                seq: search_seq,
                apps: vec![demo_app()],
            },
        )
        .await;
        assert_eq!(app.status_message, switch_msg);
        assert_eq!(app.search_results.len(), 1);

        // C-3: Delayed LoginError after user switched away to SearchInput must NOT hijack input_mode.
        app.active_tab = ActiveTab::Search;
        app.showing_login_form = false;
        app.input_mode = InputMode::SearchInput;
        crate::tui::process_action(&mut app, Action::LoginError("late error".into())).await;
        assert_eq!(app.input_mode, InputMode::SearchInput);

        // O-8: External revocation of `id_jp` by another process evicts cached client and refreshes list.
        store.revoke(&id_jp).unwrap();
        assert!(app.clients.contains_key(&id_jp));
        let Err(err) = app.session_for(&id_jp) else {
            panic!("expected session_for to fail after external revoke");
        };
        assert!(err.contains("revoked"));
        assert!(!app.clients.contains_key(&id_jp));
        assert!(!app.accounts.iter().any(|a| a.id == id_jp));

        // C-13: UTF-8 password mask counts chars (not bytes) and clamps cursor within narrow width.
        app.active_tab = ActiveTab::Account;
        app.showing_login_form = true;
        app.input_mode = InputMode::LoginPassword;
        app.login_password = "密码123".to_string(); // 5 chars, 9 UTF-8 bytes
        let backend = TestBackend::new(40, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| crate::tui::ui(f, &mut app)).unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("  ***** "));
        assert!(!screen.contains("  ******"));

        app.login_password = "a".repeat(80);
        let mut narrow_term = Terminal::new(TestBackend::new(24, 20)).unwrap();
        narrow_term.draw(|f| crate::tui::ui(f, &mut app)).unwrap();
        let pos = narrow_term.get_cursor_position().unwrap();
        assert!(
            pos.x < 24,
            "cursor x ({}) must stay within frame width 24",
            pos.x
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn decrypting_progress_preserves_saved_download_progress_and_cancel_cleans_decrypted() {
        let dir = temp_dir("decrypt-progress");
        let partial = dir.join("com.example.mac_macos_111_10_1.0.pkg.partial");
        let decrypted = ipatool_core::ipa::patch::decrypted_stage_path(&partial);
        std::fs::write(&partial, vec![0u8; 1024]).unwrap();
        std::fs::write(&decrypted, vec![0u8; 256]).unwrap();

        let mut app = test_app();
        app.downloads.push(DownloadTask {
            id: 42,
            account_id: AccountId::new("111").unwrap(),
            account_email: "alice@example.com".into(),
            account_label: "alice".into(),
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
