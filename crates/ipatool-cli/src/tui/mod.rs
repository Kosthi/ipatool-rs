pub mod action;
pub mod app;
pub mod event;
pub mod handler;
pub mod ota;
pub mod tabs;
pub mod theme;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use tokio::sync::Mutex;
use tokio::sync::mpsc;

use ipatool_core::client::AppleClient;
use ipatool_core::credential::StoreLocation;

use tokio_util::sync::CancellationToken;

use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;

use crate::data_dir;

use self::action::Action;
use self::app::{ActiveTab, App_, DownloadStage, InputMode};
use self::event::{Event, EventHandler};

pub async fn run() -> Result<()> {
    let machine =
        ipatool_core::guid::generate_machine_identity().context("failed to generate GUID")?;
    let data_dir = data_dir();
    std::fs::create_dir_all(&data_dir).ok();
    let cookie_path = data_dir.join("cookies.json");

    let client = AppleClient::new(machine, Some(&cookie_path), crate::cache_dir())
        .context("failed to create client")?;

    let (action_tx, action_rx) = mpsc::unbounded_channel::<Action>();
    let mut app = App_::new(client, action_tx.clone());

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let result = run_loop(&mut terminal, &mut app, action_rx, &cookie_path).await;

    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;

    // Let the device finish receiving from a session that is still open or was just closed.
    if let Some((_, ota)) = app.ota_session.take() {
        app.closing_ota = Some(ota.server);
    }
    if let Some(server) = app.closing_ota.take().filter(|s| !s.is_stopped()) {
        crate::commands::install::stop_server(&server).await;
    }

    result
}

async fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App_,
    mut action_rx: mpsc::UnboundedReceiver<Action>,
    cookie_path: &std::path::Path,
) -> Result<()> {
    let mut events = EventHandler::new();
    let mut needs_redraw = true;

    loop {
        if app.should_quit {
            let client = app.client.lock().await;
            client.save_cookies(cookie_path).ok();
            break;
        }

        if needs_redraw {
            terminal.draw(|f| ui(f, app))?;
            needs_redraw = false;
        }

        tokio::select! {
            event = events.next() => {
                match event? {
                    Event::Key(key) => {
                        handler::handle_key(app, key);
                        needs_redraw = true;
                    }
                    Event::Tick => {}
                    Event::Render => {
                        needs_redraw = true;
                    }
                    Event::Resize(_, _) => {
                        needs_redraw = true;
                    }
                }
            }
            Some(action) = action_rx.recv() => {
                process_action(app, action).await;
                needs_redraw = true;
            }
        }
    }

    Ok(())
}

async fn process_action(app: &mut App_, action: Action) {
    match action {
        Action::Quit => {
            app.should_quit = true;
        }
        Action::Tick | Action::Render => {}
        Action::SwitchTab(tab) => {
            app.active_tab = tab;
        }
        Action::SubmitSearch => {
            let query = app.search_input.value().to_string();
            if query.is_empty() {
                return;
            }
            app.is_loading = true;
            app.search_results.clear();
            app.search_table_state.select(None);
            app.selected_detail = None;
            app.status_message = format!("Searching for \"{query}\"...");

            let client = Arc::clone(&app.client);
            let tx = app.action_tx.clone();
            let country = app.search_country.clone();
            let platform = app.search_platform;

            tokio::spawn(async move {
                let result = {
                    let c = client.lock().await;
                    ipatool_core::api::search::search(&c, &query, &country, platform, 25).await
                };
                match result {
                    Ok(apps) => {
                        tx.send(Action::SearchResults(apps)).ok();
                    }
                    Err(e) => {
                        tx.send(Action::SearchError(e.to_string())).ok();
                    }
                }
            });
        }
        Action::SearchResults(apps) => {
            app.is_loading = false;
            let count = apps.len();
            app.search_results = apps;
            if !app.search_results.is_empty() {
                app.search_table_state.select(Some(0));
                app.update_selected_detail();
            }
            app.status_message = format!("Found {count} results");
        }
        Action::SearchError(err) => {
            app.is_loading = false;
            app.status_message = format!("Search error: {err}");
        }
        Action::StartDownload {
            bundle_id,
            app_name,
            app_id,
            auto_install,
        } => {
            enqueue_download(app, bundle_id, app_name, app_id, auto_install);
        }
        Action::DownloadProgress {
            id,
            stage,
            progress,
            total,
        } => {
            if let Some(dl) = app.download_by_id_mut(id) {
                dl.stage = stage;
                dl.progress = progress;
                dl.total = total;
            }
        }
        Action::DownloadComplete { id, path } => {
            let mut should_install = false;
            if let Some(dl) = app.download_by_id_mut(id) {
                dl.stage = DownloadStage::Complete;
                dl.output_path = Some(path.clone());
                should_install = dl.auto_install;
            }
            // Auto-open only if that replaces no OTA session and steals no input focus; when it
            // doesn't open, the "press i on Downloads tab" status message sent next is the hint.
            if should_install && app.ota_session.is_none() && app.input_mode == InputMode::Normal {
                spawn_ota_install(app, path);
            }
        }
        Action::DownloadError { id, error } => {
            if let Some(dl) = app.download_by_id_mut(id) {
                if dl.cancel_token.is_cancelled() {
                    dl.stage = DownloadStage::Cancelled;
                    app.status_message = "Download cancelled".to_string();
                } else {
                    dl.stage = DownloadStage::Failed;
                    dl.error = Some(error.clone());
                    app.status_message = format!("Download failed: {error}");
                }
            }
        }
        Action::CancelDownload(id) => {
            if let Some(dl) = app.download_by_id(id)
                && !matches!(
                    dl.stage,
                    DownloadStage::Complete | DownloadStage::Failed | DownloadStage::Cancelled
                )
            {
                dl.cancel_token.cancel();
            }
        }
        Action::DownloadCancelled(id) => {
            if let Some(dl) = app.download_by_id_mut(id) {
                dl.stage = DownloadStage::Cancelled;
            }
            app.status_message = "Download cancelled".to_string();
        }
        Action::ClearFinishedDownloads => {
            app.clear_finished_downloads();
            app.status_message = "Cleared finished downloads".to_string();
        }
        Action::InstallSelectedFromSearch => {
            let Some(selected) = app.selected_app().cloned() else {
                return;
            };

            // 1. If an active download is already running for this app, mark it for auto-install.
            // This must precede steps 2 and 3: a re-download overwrites the same filename.
            if let Some(active_dl) = app.downloads.iter_mut().find(|d| {
                d.app_id == selected.id
                    && matches!(
                        d.stage,
                        DownloadStage::Queued
                            | DownloadStage::Purchasing
                            | DownloadStage::Downloading
                            | DownloadStage::Patching
                    )
            }) {
                active_dl.auto_install = true;
                app.status_message = format!(
                    "OTA QR code will open automatically once {} finishes downloading",
                    selected.name
                );
                return;
            }

            // 2. Reuse a completed download in this session if the IPA still exists on disk
            if let Some(existing_path) = app
                .downloads
                .iter()
                .rev()
                .find(|d| d.app_id == selected.id && d.stage == DownloadStage::Complete)
                .and_then(|d| d.output_path.clone())
                .filter(|p| p.is_file())
            {
                spawn_ota_install(app, existing_path);
                return;
            }

            // 3. Check if the default filename already exists on disk
            if let Some(ref ver) = selected.version {
                let candidate = PathBuf::from(format!(
                    "{}_{}_{}.ipa",
                    selected.bundle_id, selected.id, ver
                ));
                if candidate.is_file() {
                    spawn_ota_install(app, candidate);
                    return;
                }
            }

            // 4. Otherwise download and auto-open OTA QR code upon completion
            enqueue_download(app, selected.bundle_id, selected.name, selected.id, true);
        }
        Action::InstallSelectedFromDownloads => {
            let Some(idx) = app.download_list_state.selected() else {
                return;
            };
            let Some(dl) = app.downloads.get_mut(idx) else {
                return;
            };

            match dl.stage {
                DownloadStage::Complete => {
                    if let Some(path) = dl.output_path.clone()
                        && path.is_file()
                    {
                        spawn_ota_install(app, path);
                    } else {
                        app.status_message = "Downloaded IPA file no longer exists on disk".into();
                    }
                }
                DownloadStage::Queued
                | DownloadStage::Purchasing
                | DownloadStage::Downloading
                | DownloadStage::Patching => {
                    dl.auto_install = true;
                    app.status_message = format!(
                        "OTA QR code will open automatically once {} finishes",
                        dl.app_name
                    );
                }
                DownloadStage::Failed | DownloadStage::Cancelled => {
                    app.status_message = "Select a completed download to install".into();
                }
            }
        }
        Action::OtaStarted { session_id, state } => {
            let url = state.info().landing_url.clone();
            let name = state.info().metadata.display_name.clone();
            app.ota_session = Some((session_id, *state));
            app.input_mode = InputMode::OtaInstall;
            app.status_message = format!("OTA ready for {name}: {url}");
        }
        Action::OtaEvent { session_id, event } => {
            if let Some((active_id, ref mut state)) = app.ota_session
                && active_id == session_id
            {
                state.apply_event(event);
            }
        }
        Action::OtaError(err) => {
            app.status_message = format!("OTA error: {err}");
            app.input_mode =
                InputMode::Popup(format!("Failed to start wireless OTA server:\n{err}"));
        }
        Action::CycleOtaInterface => {
            if let Some((_, ref mut state)) = app.ota_session
                && state.cycle_interface()
            {
                let url = state.active_landing_url();
                let iface = state.active_interface_name().unwrap_or("lan").to_string();
                app.status_message = format!("Switched OTA interface to [{iface}]: {url}");
            }
        }
        Action::CloseOtaModal => {
            if let Some((_, state)) = app.ota_session.take() {
                state.server.shutdown();
                app.closing_ota = Some(state.server);
            }
            if app.input_mode == InputMode::OtaInstall {
                app.input_mode = InputMode::Normal;
            }
            app.status_message = "Closed wireless OTA server".to_string();
        }
        Action::SubmitLogin => {
            let email = app.login_email.value().to_string();
            let password = app.login_password.clone();
            if email.is_empty() || password.is_empty() {
                app.login_error = Some("Email and password required".to_string());
                return;
            }

            let auth_code = {
                let code = app.login_auth_code.value().trim().to_string();
                if code.is_empty() { None } else { Some(code) }
            };

            let auth_code_hint = if auth_code.is_some() {
                "login rejected; check your password and 2FA code"
            } else {
                "login rejected; check your password, or enter a 2FA code if Apple requested one"
            }
            .to_string();

            app.status_message = "Logging in...".to_string();
            app.login_error = None;

            let client = Arc::clone(&app.client);
            let tx = app.action_tx.clone();

            tokio::spawn(async move {
                let account = {
                    let c = client.lock().await;

                    match ipatool_core::api::bag::fetch_bag(&c).await {
                        Ok(bag) => {
                            match ipatool_core::sap::new_default_signer(
                                &c,
                                &bag.sap,
                                c.hardware_id(),
                            )
                            .await
                            {
                                Ok(signer) => {
                                    ipatool_core::api::auth::login(
                                        &c,
                                        &email,
                                        &password,
                                        auth_code.as_deref(),
                                        &bag.auth_endpoint,
                                        Some(&signer as &dyn ipatool_core::sap::ActionSigner),
                                    )
                                    .await
                                }
                                Err(e) => Err(e),
                            }
                        }
                        Err(e) => Err(e),
                    }
                };

                match account {
                    Ok(mut account) => {
                        account.password = Some(password);
                        let location = match ipatool_core::credential::store_account(&account) {
                            Ok(location) => location,
                            Err(e) => {
                                tx.send(Action::LoginError(format!("save failed: {e}")))
                                    .ok();
                                return;
                            }
                        };
                        {
                            let mut c = client.lock().await;
                            c.set_account(account.clone());
                        }
                        tx.send(Action::LoginSuccess { account, location }).ok();
                    }
                    Err(e)
                        if matches!(
                            &e,
                            ipatool_core::error::ClientError::Store(
                                ipatool_core::error::StoreError::AuthCodeRequired
                            )
                        ) =>
                    {
                        tx.send(Action::LoginError(auth_code_hint)).ok();
                    }
                    Err(e) => {
                        tx.send(Action::LoginError(e.to_string())).ok();
                    }
                }
            });
        }
        Action::LoginSuccess { account, location } => {
            if let Some(country) =
                ipatool_core::model::storefront::country_code_from_store_front(&account.store_front)
            {
                app.search_country = country.to_string();
            }
            app.account = Some(account);
            app.login_password.clear();
            app.login_auth_code = tui_input::Input::default();
            app.status_message = match location {
                StoreLocation::Native => "Logged in successfully".to_string(),
                StoreLocation::File(path) => {
                    format!("Logged in (saved in plain text to {})", path.display())
                }
            };
        }
        Action::LoginError(err) => {
            if app.login_auth_code.value().trim().is_empty() {
                app.input_mode = InputMode::LoginPassword;
            } else {
                app.input_mode = InputMode::LoginAuthCode;
            }
            app.login_error = Some(err.clone());
            app.status_message = format!("Login failed: {err}");
        }
        Action::AccountRefreshed(account) => {
            app.account = Some(account);
        }
        Action::Logout => {
            if let Err(e) = ipatool_core::credential::delete_account() {
                app.status_message = format!("Logout failed: {e}");
            } else {
                app.account = None;
                app.login_auth_code = tui_input::Input::default();
                app.status_message = "Logged out".to_string();
            }
        }
        Action::Purchase(app_id, name) => {
            if app.account.is_none() {
                app.status_message = "Login required to purchase".to_string();
                return;
            }
            app.status_message = format!("Purchasing {name}...");

            let client = Arc::clone(&app.client);
            let tx = app.action_tx.clone();
            let account = app.account.clone().unwrap();

            tokio::spawn(async move {
                let result = {
                    let c = client.lock().await;
                    ipatool_core::api::purchase::purchase(&c, app_id, &account).await
                };
                match result {
                    Ok(()) => {
                        tx.send(Action::PurchaseSuccess(name)).ok();
                    }
                    Err(e) if e.is_token_expired() => {
                        let reauth_result = {
                            let c = client.lock().await;
                            tui_reauth(&c, &account).await
                        };
                        match reauth_result {
                            Ok(new_acc) => {
                                tx.send(Action::AccountRefreshed(new_acc.clone())).ok();
                                let mut c = client.lock().await;
                                c.set_account(new_acc.clone());
                                match ipatool_core::api::purchase::purchase(&c, app_id, &new_acc)
                                    .await
                                {
                                    Ok(()) => {
                                        tx.send(Action::PurchaseSuccess(name)).ok();
                                    }
                                    Err(e) => {
                                        tx.send(Action::PurchaseError(e.to_string())).ok();
                                    }
                                }
                            }
                            Err(e) => {
                                tx.send(Action::PurchaseError(format!("re-auth failed: {e}")))
                                    .ok();
                            }
                        }
                    }
                    Err(e) => {
                        tx.send(Action::PurchaseError(e.to_string())).ok();
                    }
                }
            });
        }
        Action::PurchaseSuccess(name) => {
            app.status_message = format!("Purchased: {name}");
        }
        Action::PurchaseError(err) => {
            app.status_message = format!("Purchase failed: {err}");
        }
        Action::ShowPopup(msg) => {
            app.input_mode = InputMode::Popup(msg);
        }
        Action::ClosePopup => {
            app.input_mode = InputMode::Normal;
        }
        Action::StatusMessage(msg) => {
            app.status_message = msg;
        }
    }
}

fn ui(f: &mut ratatui::Frame, app: &mut App_) {
    let bg = Block::default().style(theme::base());
    f.render_widget(bg, f.area());

    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .split(f.area());

    render_tabs(f, app, chunks[0]);
    tabs::render_tab(f, app, chunks[1]);
    render_status_bar(f, app, chunks[2]);

    if let InputMode::Popup(ref msg) = app.input_mode {
        render_popup(f, msg);
    } else if app.input_mode == InputMode::OtaInstall
        && let Some((_, ref state)) = app.ota_session
    {
        ota::render_ota_modal(f, state);
    }
}

fn render_tabs(f: &mut ratatui::Frame, app: &App_, area: Rect) {
    let mut spans = vec![Span::styled(" ", theme::tab_inactive())];

    for tab in &ActiveTab::ALL {
        let label = format!(" {} ", tab.title());
        if *tab == app.active_tab {
            spans.push(Span::styled(label, theme::tab_active()));
        } else {
            spans.push(Span::styled(label, theme::tab_inactive()));
        }
        spans.push(Span::styled(" ", theme::tab_inactive()));
    }

    let country = &app.search_country;
    let account_hint = if app.account.is_some() {
        format!("[{country}] ")
    } else {
        "not logged in ".to_string()
    };
    let remaining = area
        .width
        .saturating_sub(spans.iter().map(|s| s.width() as u16).sum::<u16>());
    if remaining > account_hint.len() as u16 {
        let pad = remaining - account_hint.len() as u16;
        spans.push(Span::styled(
            " ".repeat(pad as usize),
            theme::tab_inactive(),
        ));
        spans.push(Span::styled(account_hint, theme::label()));
    }

    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_status_bar(f: &mut ratatui::Frame, app: &App_, area: Rect) {
    let keys: &[(&str, &str)] = match app.input_mode {
        InputMode::Normal => match app.active_tab {
            ActiveTab::Search => &[
                ("q", "quit"),
                ("/", "search"),
                ("j/k", "nav"),
                ("d", "download"),
                ("i", "install"),
                ("p", "purchase"),
                ("Tab", "next"),
            ],
            ActiveTab::Library => &[("q", "quit"), ("Tab", "next")],
            ActiveTab::Downloads => &[
                ("q", "quit"),
                ("j/k", "nav"),
                ("i", "install"),
                ("x", "cancel"),
                ("c", "clear"),
                ("Tab", "next"),
            ],
            ActiveTab::Account if app.account.is_some() => {
                &[("q", "quit"), ("r", "revoke"), ("Tab", "next")]
            }
            ActiveTab::Account => &[("q", "quit"), ("l", "login"), ("Tab", "next")],
        },
        InputMode::SearchInput => &[("Enter", "search"), ("Esc", "cancel")],
        InputMode::LoginEmail => &[("Tab/Down", "next"), ("Esc", "cancel")],
        InputMode::LoginPassword => &[("Enter", "submit"), ("Up/Down", "field"), ("Esc", "cancel")],
        InputMode::LoginAuthCode => &[("Enter", "submit"), ("Up/Down", "field"), ("Esc", "cancel")],
        InputMode::Popup(_) => &[("Esc", "close")],
        InputMode::OtaInstall => {
            if app
                .ota_session
                .as_ref()
                .is_some_and(|(_, st)| st.can_switch_interface())
            {
                &[("n", "switch IP"), ("Esc/q/i", "close")]
            } else {
                &[("Esc/q/i", "close")]
            }
        }
    };

    let mut spans = vec![Span::styled(
        format!(" {} ", app.status_message),
        theme::status_bar(),
    )];

    let status_len: usize = spans.iter().map(|s| s.width()).sum();
    let keys_len: usize = keys.iter().map(|(k, d)| k.len() + d.len() + 3).sum();
    let pad = area.width.saturating_sub((status_len + keys_len) as u16) as usize;
    spans.push(Span::styled(" ".repeat(pad), theme::status_bar()));

    for (key, desc) in keys {
        spans.push(Span::styled(format!(" {key}"), theme::status_key()));
        spans.push(Span::styled(format!(" {desc}"), theme::status_desc()));
    }

    let bar = Paragraph::new(Line::from(spans));
    f.render_widget(bar, area);
}

fn render_popup(f: &mut ratatui::Frame, msg: &str) {
    let area = f.area();
    let popup_width = (area.width * 60 / 100).max(30).min(area.width - 4);
    let popup_height = 7u16.min(area.height - 2);
    let x = (area.width - popup_width) / 2;
    let y = (area.height - popup_height) / 2;
    let popup_area = Rect::new(x, y, popup_width, popup_height);

    let popup = Paragraph::new(msg)
        .style(theme::surface())
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(theme::border_active())
                .title(" Info "),
        )
        .wrap(Wrap { trim: true });

    f.render_widget(ratatui::widgets::Clear, popup_area);
    f.render_widget(popup, popup_area);
}

pub(super) fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

async fn tui_reauth(
    client: &AppleClient,
    account: &ipatool_core::model::Account,
) -> Result<ipatool_core::model::Account> {
    let new_account = ipatool_core::api::reauth::reauthenticate(client, account)
        .await
        .context("re-authentication failed")?;
    ipatool_core::credential::store_account(&new_account)
        .context("failed to store refreshed credentials")?;
    Ok(new_account)
}

#[allow(clippy::too_many_arguments)]
async fn run_download_task(
    client: Arc<Mutex<AppleClient>>,
    app_id: i64,
    bundle_id: String,
    app_name: String,
    account: ipatool_core::model::Account,
    tx: mpsc::UnboundedSender<Action>,
    id: usize,
    cancel_token: CancellationToken,
) {
    let mut account = account;

    let item = match acquire_download_item(&client, app_id, &mut account, &tx, id).await {
        Ok(item) => item,
        Err(e) => {
            tx.send(Action::DownloadError { id, error: e }).ok();
            return;
        }
    };

    let version = item
        .metadata
        .get("bundleShortVersionString")
        .and_then(|v| v.as_string())
        .unwrap_or("unknown");

    let filename = format!("{bundle_id}_{app_id}_{version}.ipa");
    let dest = PathBuf::from(&filename);
    let tmp_path = dest.with_extension("ipa.tmp");

    tx.send(Action::StatusMessage(format!(
        "Downloading {app_name} — see Downloads tab"
    )))
    .ok();

    if let Err(e) = stream_download(&client, &item.url, &tmp_path, &tx, id, &cancel_token).await {
        std::fs::remove_file(&tmp_path).ok();
        if cancel_token.is_cancelled() {
            tx.send(Action::DownloadCancelled(id)).ok();
        } else {
            tx.send(Action::DownloadError { id, error: e }).ok();
        }
        return;
    }

    tx.send(Action::DownloadProgress {
        id,
        stage: DownloadStage::Patching,
        progress: 0,
        total: 0,
    })
    .ok();

    if let Err(e) = ipatool_core::ipa::patch::patch_ipa(&tmp_path, &dest, &item, &account.email) {
        std::fs::remove_file(&tmp_path).ok();
        tx.send(Action::DownloadError {
            id,
            error: e.to_string(),
        })
        .ok();
        return;
    }

    std::fs::remove_file(&tmp_path).ok();
    tx.send(Action::DownloadComplete { id, path: dest }).ok();
    tx.send(Action::StatusMessage(format!(
        "Download complete: {filename} (press i on Downloads tab to wireless install)"
    )))
    .ok();
}

fn enqueue_download(
    app: &mut App_,
    bundle_id: String,
    app_name: String,
    app_id: i64,
    auto_install: bool,
) {
    if app.account.is_none() {
        app.status_message = if auto_install {
            "Login required to download & install".to_string()
        } else {
            "Login required to download".to_string()
        };
        return;
    }

    let cancel_token = CancellationToken::new();
    let id = app.next_download_id;
    app.next_download_id += 1;
    app.downloads.push(app::DownloadTask {
        id,
        app_id,
        app_name: app_name.clone(),
        stage: DownloadStage::Queued,
        progress: 0,
        total: 0,
        output_path: None,
        auto_install,
        error: None,
        cancel_token: cancel_token.clone(),
    });
    app.download_list_state
        .select(Some(app.downloads.len() - 1));
    app.status_message = if auto_install {
        format!("Downloading {app_name} — OTA QR code will open when ready")
    } else {
        format!("Queued {app_name} — see Downloads tab")
    };

    let client = Arc::clone(&app.client);
    let tx = app.action_tx.clone();
    let account = app.account.clone().unwrap();
    let semaphore = Arc::clone(&app.download_semaphore);

    tokio::spawn(async move {
        let _permit = match semaphore.acquire().await {
            Ok(p) => p,
            Err(_) => return,
        };
        if cancel_token.is_cancelled() {
            tx.send(Action::DownloadCancelled(id)).ok();
            return;
        }
        run_download_task(
            client,
            app_id,
            bundle_id,
            app_name,
            account,
            tx,
            id,
            cancel_token,
        )
        .await;
    });
}

fn spawn_ota_install(app: &mut App_, ipa_path: PathBuf) {
    if let Some((_, prev)) = app.ota_session.take() {
        prev.server.shutdown();
        app.closing_ota = Some(prev.server);
    }

    let session_id = app.next_ota_session_id;
    app.next_ota_session_id += 1;
    app.status_message = format!("Starting wireless OTA server for {}...", ipa_path.display());

    let ca_dir = data_dir().join("ota");
    let tx = app.action_tx.clone();

    tokio::spawn(async move {
        let cfg = ipatool_core::ota::OtaServerConfig::new(ipa_path, ca_dir);
        match ipatool_core::ota::OtaServer::start(cfg).await {
            Ok((server, mut event_rx)) => match ota::OtaUiState::new(server) {
                Ok(state) => {
                    tx.send(Action::OtaStarted {
                        session_id,
                        state: Box::new(state),
                    })
                    .ok();
                    while let Some(event) = event_rx.recv().await {
                        if tx.send(Action::OtaEvent { session_id, event }).is_err() {
                            break;
                        }
                    }
                }
                Err(e) => {
                    tx.send(Action::OtaError(e)).ok();
                }
            },
            Err(e) => {
                tx.send(Action::OtaError(e.to_string())).ok();
            }
        }
    });
}

async fn acquire_download_item(
    client: &Arc<Mutex<AppleClient>>,
    app_id: i64,
    account: &mut ipatool_core::model::Account,
    tx: &mpsc::UnboundedSender<Action>,
    id: usize,
) -> Result<ipatool_core::api::download::DownloadItem, String> {
    let max_attempts = 3;
    let mut purchase_attempted = false;
    let mut last_error = None;

    for attempt in 0..max_attempts {
        let result = {
            let c = client.lock().await;
            ipatool_core::api::download::get_download_info(&c, app_id, account, None).await
        };

        match result {
            Ok(item) => return Ok(item),
            Err(e) if e.is_license_not_found() && !purchase_attempted => {
                last_error = Some(e.to_string());
                tx.send(Action::DownloadProgress {
                    id,
                    stage: DownloadStage::Purchasing,
                    progress: 0,
                    total: 0,
                })
                .ok();
                purchase_for_download(client, app_id, account, tx).await?;
                purchase_attempted = true;
                tx.send(Action::StatusMessage(
                    "Purchase successful, fetching download info...".into(),
                ))
                .ok();
            }
            Err(e) if e.is_license_not_found() => {
                return Err("license not found after purchase".into());
            }
            Err(e) if e.is_token_expired() && attempt + 1 < max_attempts => {
                last_error = Some(e.to_string());
                tx.send(Action::StatusMessage(
                    "Token expired, re-authenticating...".into(),
                ))
                .ok();
                let new_acc = {
                    let c = client.lock().await;
                    tui_reauth(&c, account)
                        .await
                        .map_err(|e| format!("re-auth failed: {e}"))?
                };
                *account = new_acc.clone();
                tx.send(Action::AccountRefreshed(new_acc.clone())).ok();
                client.lock().await.set_account(new_acc);
            }
            Err(e) => return Err(e.to_string()),
        }
    }

    Err(last_error.map_or_else(
        || "failed to get download info after retries".into(),
        |e| format!("failed to get download info after retries: {e}"),
    ))
}

async fn purchase_for_download(
    client: &Arc<Mutex<AppleClient>>,
    app_id: i64,
    account: &mut ipatool_core::model::Account,
    tx: &mpsc::UnboundedSender<Action>,
) -> Result<(), String> {
    let result = {
        let c = client.lock().await;
        ipatool_core::api::purchase::purchase(&c, app_id, account).await
    };
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.is_token_expired() => {
            tx.send(Action::StatusMessage(
                "Token expired, re-authenticating...".into(),
            ))
            .ok();
            let new_acc = {
                let c = client.lock().await;
                tui_reauth(&c, account)
                    .await
                    .map_err(|e| format!("re-auth failed: {e}"))?
            };
            *account = new_acc.clone();
            tx.send(Action::AccountRefreshed(new_acc)).ok();
            let mut c = client.lock().await;
            c.set_account(account.clone());
            match ipatool_core::api::purchase::purchase(&c, app_id, account).await {
                Ok(()) => Ok(()),
                Err(e) if e.is_license_already_exists() => Ok(()),
                Err(e) => Err(format!("purchase failed after re-auth: {e}")),
            }
        }
        Err(e) if e.is_license_already_exists() => Ok(()),
        Err(e) => Err(format!("purchase failed: {e}")),
    }
}

async fn stream_download(
    client: &Arc<Mutex<AppleClient>>,
    url: &str,
    tmp_path: &std::path::Path,
    tx: &mpsc::UnboundedSender<Action>,
    id: usize,
    cancel_token: &CancellationToken,
) -> Result<(), String> {
    let http = {
        let c = client.lock().await;
        c.http().clone()
    };

    let resp = http.get(url).send().await.map_err(|e| e.to_string())?;
    let total_size = resp.content_length().unwrap_or(0);

    tx.send(Action::DownloadProgress {
        id,
        stage: DownloadStage::Downloading,
        progress: 0,
        total: total_size,
    })
    .ok();

    let mut file = tokio::fs::File::create(tmp_path)
        .await
        .map_err(|e| e.to_string())?;

    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_progress = tokio::time::Instant::now();
    let progress_interval = std::time::Duration::from_millis(100);

    loop {
        tokio::select! {
            chunk = stream.next() => {
                match chunk {
                    Some(Ok(bytes)) => {
                        file.write_all(&bytes).await.map_err(|_| "write error".to_string())?;
                        downloaded += bytes.len() as u64;
                        let now = tokio::time::Instant::now();
                        if now.duration_since(last_progress) >= progress_interval {
                            last_progress = now;
                            tx.send(Action::DownloadProgress {
                                id,
                                stage: DownloadStage::Downloading,
                                progress: downloaded,
                                total: total_size,
                            })
                            .ok();
                        }
                    }
                    Some(Err(e)) => return Err(e.to_string()),
                    None => break,
                }
            }
            _ = cancel_token.cancelled() => {
                return Err("cancelled".into());
            }
        }
    }

    tx.send(Action::DownloadProgress {
        id,
        stage: DownloadStage::Downloading,
        progress: downloaded,
        total: total_size,
    })
    .ok();

    file.flush().await.map_err(|_| "flush error".to_string())?;
    Ok(())
}
