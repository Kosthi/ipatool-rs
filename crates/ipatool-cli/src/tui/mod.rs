pub mod action;
pub mod app;
pub mod event;
pub mod handler;
pub mod tabs;
pub mod theme;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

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

use tokio_util::sync::CancellationToken;

use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;

use crate::data_dir;

use self::action::{Action, LogoutOutcome};
use self::app::{ActiveTab, App_, AuthOp, DownloadStage, InputMode};
use self::event::{Event, EventHandler};

pub async fn run() -> Result<()> {
    ipatool_core::credential::validate_store_config()
        .context("invalid credential store configuration")?;

    let machine =
        ipatool_core::guid::generate_machine_identity().context("failed to generate GUID")?;
    let data_dir = data_dir()?;
    let cookie_path = data_dir.join("cookies.json");
    let cache_dir = data_dir.join("cache");

    let client = AppleClient::new(machine, Some(&cookie_path), cache_dir)
        .context("failed to create client")?;

    let (action_tx, action_rx) = mpsc::unbounded_channel::<Action>();
    // Reading Secret Service can wait up to a minute for a keyring unlock prompt;
    // say so before the screen goes blank.
    #[cfg(target_os = "linux")]
    eprintln!("Loading saved credentials...");
    let mut app = App_::new(client, action_tx.clone());
    // Ask for the credentials-file passphrase while the terminal is still free;
    // without one, saving falls back to an error shown inside the TUI.
    if let Err(err) = ipatool_core::credential::unlock_file_store() {
        tracing::debug!("credentials file stays locked: {err}");
    }
    crate::passphrase::disable_prompts();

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
        } => {
            if app.account.is_none() {
                app.status_message = "Login required to download".to_string();
                return;
            }

            let cancel_token = CancellationToken::new();
            let id = app.next_download_id;
            app.next_download_id += 1;
            app.downloads.push(app::DownloadTask {
                id,
                app_name: app_name.clone(),
                stage: DownloadStage::Queued,
                progress: 0,
                total: 0,
                error: None,
                cancel_token: cancel_token.clone(),
            });
            app.download_list_state
                .select(Some(app.downloads.len() - 1));
            app.status_message = format!("Queued {app_name} — see Downloads tab");

            let client = Arc::clone(&app.client);
            let tx = app.action_tx.clone();
            let account = app.account.clone().unwrap();
            let semaphore = Arc::clone(&app.download_semaphore);
            let auth_gen = Arc::clone(&app.auth_generation);
            let auth_lock = Arc::clone(&app.auth_store_lock);
            let generation = auth_gen.load(Ordering::SeqCst);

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
                    generation,
                    auth_gen,
                    auth_lock,
                )
                .await;
            });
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
        Action::DownloadComplete(id) => {
            if let Some(dl) = app.download_by_id_mut(id) {
                dl.stage = DownloadStage::Complete;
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
        Action::SubmitLogin => {
            if app.auth_op.is_some() {
                app.status_message = "Another sign-in or sign-out is still in progress".to_string();
                return;
            }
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
            app.auth_op = Some(AuthOp::LoggingIn);

            let generation = app.auth_generation.fetch_add(1, Ordering::SeqCst) + 1;
            let auth_gen = Arc::clone(&app.auth_generation);
            let auth_lock = Arc::clone(&app.auth_store_lock);
            let client = Arc::clone(&app.client);
            let tx = app.action_tx.clone();
            let watcher_tx = tx.clone();

            let login = tokio::spawn(async move {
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
                        let _store_guard = auth_lock.lock().await;
                        if auth_gen.load(Ordering::SeqCst) != generation {
                            tx.send(Action::LoginError {
                                generation,
                                error: "sign-in was superseded".to_string(),
                            })
                            .ok();
                            return;
                        }
                        let account_to_store = account.clone();
                        let store_res = tokio::task::spawn_blocking(move || {
                            ipatool_core::credential::store_account(&account_to_store)
                        })
                        .await;
                        let location = match store_res {
                            Ok(Ok(loc)) => loc,
                            Ok(Err(e)) => {
                                tx.send(Action::LoginError {
                                    generation,
                                    error: format!("save failed: {e}"),
                                })
                                .ok();
                                return;
                            }
                            Err(e) => {
                                tx.send(Action::LoginError {
                                    generation,
                                    error: format!("save failed: {e}"),
                                })
                                .ok();
                                return;
                            }
                        };
                        {
                            let mut c = client.lock().await;
                            c.set_account(account.clone());
                        }
                        tx.send(Action::LoginSuccess {
                            generation,
                            account,
                            location,
                        })
                        .ok();
                    }
                    Err(e)
                        if matches!(
                            &e,
                            ipatool_core::error::ClientError::Store(
                                ipatool_core::error::StoreError::AuthCodeRequired
                            )
                        ) =>
                    {
                        tx.send(Action::LoginError {
                            generation,
                            error: auth_code_hint,
                        })
                        .ok();
                    }
                    Err(e) => {
                        tx.send(Action::LoginError {
                            generation,
                            error: e.to_string(),
                        })
                        .ok();
                    }
                }
            });
            // A sign-in task that panics never reports back; without this the TUI
            // would stay "Logging in..." and refuse every later sign-in or sign-out.
            tokio::spawn(async move {
                if let Err(err) = login.await {
                    watcher_tx
                        .send(Action::LoginError {
                            generation,
                            error: format!("sign-in task failed: {err}"),
                        })
                        .ok();
                }
            });
        }
        Action::LoginSuccess {
            generation,
            account,
            location,
        } => {
            if app.auth_op == Some(AuthOp::LoggingIn) {
                app.auth_op = None;
            }
            if generation != app.auth_generation.load(Ordering::SeqCst) {
                return;
            }
            if let Some(country) =
                ipatool_core::model::storefront::country_code_from_store_front(&account.store_front)
            {
                app.search_country = country.to_string();
            }
            app.account = Some(account);
            app.login_password.clear();
            app.login_auth_code = tui_input::Input::default();
            app.status_message = match location {
                ipatool_core::credential::StoreLocation::Native => {
                    "Logged in successfully".to_string()
                }
                ipatool_core::credential::StoreLocation::File(path) => {
                    format!("Logged in (saved to encrypted file {})", path.display())
                }
            };
        }
        Action::LoginError { generation, error } => {
            if app.auth_op == Some(AuthOp::LoggingIn) {
                app.auth_op = None;
            }
            if generation != app.auth_generation.load(Ordering::SeqCst) {
                return;
            }
            if app.login_auth_code.value().trim().is_empty() {
                app.input_mode = InputMode::LoginPassword;
            } else {
                app.input_mode = InputMode::LoginAuthCode;
            }
            app.login_error = Some(error.clone());
            app.status_message = format!("Login failed: {error}");
        }
        Action::AccountRefreshed {
            generation,
            account,
            location,
        } => {
            // During a logout the UI already shows the session as gone; a failed
            // logout reloads whatever is still stored.
            if generation != app.auth_generation.load(Ordering::SeqCst)
                || app.auth_op == Some(AuthOp::LoggingOut)
            {
                return;
            }
            app.account = Some(account);
            if let ipatool_core::credential::StoreLocation::File(path) = location {
                app.status_message = format!(
                    "Refreshed credentials saved to encrypted file {}",
                    path.display()
                );
            }
        }
        Action::Logout => {
            if app.auth_op.is_some() {
                return;
            }
            // Clear the session right away so no new download or purchase starts
            // for it while the credentials are being deleted.
            let Some(previous) = app.account.take() else {
                return;
            };
            app.auth_op = Some(AuthOp::LoggingOut);
            app.status_message = "Logging out...".to_string();
            let tx = app.action_tx.clone();
            let auth_gen = Arc::clone(&app.auth_generation);
            let auth_lock = Arc::clone(&app.auth_store_lock);
            let client = Arc::clone(&app.client);
            tokio::spawn(async move {
                // Lock order everywhere: the store lock, then the client.
                let _store_guard = auth_lock.lock().await;
                let fallback = previous.clone();
                let outcome =
                    tokio::task::spawn_blocking(move || logout_and_probe_remaining(previous))
                        .await
                        .unwrap_or_else(|e| LogoutOutcome::Failed {
                            error: e.to_string(),
                            account: Box::new(fallback),
                        });

                let mut c = client.lock().await;
                match &outcome {
                    LogoutOutcome::Done { .. } => {
                        // Bumped under the store lock and only once the credentials are
                        // gone: a refresh still running for the old session cannot write
                        // them back, and a failed logout leaves running tasks alone.
                        auth_gen.fetch_add(1, Ordering::SeqCst);
                        c.clear_account();
                    }
                    LogoutOutcome::Failed { account, .. } => c.set_account((**account).clone()),
                }
                drop(c);
                tx.send(Action::LogoutComplete(outcome)).ok();
            });
        }
        Action::LogoutComplete(outcome) => {
            app.auth_op = None;
            match outcome {
                LogoutOutcome::Done { warning } => {
                    app.account = None;
                    app.login_error = None;
                    app.login_auth_code = tui_input::Input::default();
                    app.status_message = match warning {
                        None => "Logged out".to_string(),
                        Some(w) => format!("Logged out (warning: {w})"),
                    };
                }
                LogoutOutcome::Failed { error, account } => {
                    app.account = Some(*account);
                    let msg = format!("Logout failed: {error}");
                    app.login_error = Some(msg.clone());
                    app.status_message = msg;
                }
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
            let auth_gen = Arc::clone(&app.auth_generation);
            let auth_lock = Arc::clone(&app.auth_store_lock);
            let generation = auth_gen.load(Ordering::SeqCst);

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
                        match tui_reauth(&client, &account, generation, &auth_gen, &auth_lock).await
                        {
                            Ok((new_acc, location)) => {
                                tx.send(Action::AccountRefreshed {
                                    generation,
                                    account: new_acc.clone(),
                                    location,
                                })
                                .ok();
                                let c = client.lock().await;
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
                ("p", "purchase"),
                ("Tab", "next"),
            ],
            ActiveTab::Library => &[("q", "quit"), ("Tab", "next")],
            ActiveTab::Downloads => &[
                ("q", "quit"),
                ("j/k", "nav"),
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

fn logout_and_probe_remaining(previous: ipatool_core::model::Account) -> LogoutOutcome {
    let Err(err) = ipatool_core::credential::delete_account() else {
        return LogoutOutcome::Done { warning: None };
    };
    match ipatool_core::credential::load_account() {
        Ok(None) => LogoutOutcome::Done {
            warning: Some(err.to_string()),
        },
        Ok(Some(account)) => LogoutOutcome::Failed {
            error: err.to_string(),
            account: Box::new(account),
        },
        // Cannot tell what is still stored: keep the session rather than claim a
        // logout that may not have happened.
        Err(probe_err) => LogoutOutcome::Failed {
            error: format!("{err} (could not check the remaining credentials: {probe_err})"),
            account: Box::new(previous),
        },
    }
}

/// The part of the client a committed refresh updates; lets tests stand in for
/// [`AppleClient`].
trait SessionClient {
    fn set_session_account(&mut self, account: ipatool_core::model::Account);
}

impl SessionClient for AppleClient {
    fn set_session_account(&mut self, account: ipatool_core::model::Account) {
        self.set_account(account);
    }
}

/// Saves a refreshed account and hands it to the client, unless the session it
/// belongs to was logged out or replaced meanwhile.
///
/// Takes the store lock and then the client lock, the order every auth task uses;
/// callers must not hold the client lock.
async fn commit_refreshed_account<C, F>(
    new_account: ipatool_core::model::Account,
    expected_gen: u64,
    auth_gen: &AtomicU64,
    auth_lock: &Mutex<()>,
    client: &Mutex<C>,
    store_fn: F,
) -> Result<(
    ipatool_core::model::Account,
    ipatool_core::credential::StoreLocation,
)>
where
    C: SessionClient,
    F: FnOnce(
            &ipatool_core::model::Account,
        )
            -> Result<ipatool_core::credential::StoreLocation, ipatool_core::error::IpaError>
        + Send
        + 'static,
{
    let _guard = auth_lock.lock().await;
    if auth_gen.load(Ordering::SeqCst) != expected_gen {
        anyhow::bail!("session logged out or changed during re-authentication");
    }
    let to_store = new_account.clone();
    let location = tokio::task::spawn_blocking(move || store_fn(&to_store))
        .await
        .context("credential storage task failed")?
        .context("failed to store refreshed credentials")?;
    client.lock().await.set_session_account(new_account.clone());
    Ok((new_account, location))
}

async fn tui_reauth(
    client: &Mutex<AppleClient>,
    account: &ipatool_core::model::Account,
    expected_gen: u64,
    auth_gen: &AtomicU64,
    auth_lock: &Mutex<()>,
) -> Result<(
    ipatool_core::model::Account,
    ipatool_core::credential::StoreLocation,
)> {
    // Release the client before committing: holding it while waiting for the store
    // lock would deadlock against a logout that holds the store lock.
    let new_account = {
        let c = client.lock().await;
        ipatool_core::api::reauth::reauthenticate(&c, account)
            .await
            .context("re-authentication failed")?
    };
    commit_refreshed_account(
        new_account,
        expected_gen,
        auth_gen,
        auth_lock,
        client,
        ipatool_core::credential::store_account,
    )
    .await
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
    generation: u64,
    auth_gen: Arc<AtomicU64>,
    auth_lock: Arc<Mutex<()>>,
) {
    let mut account = account;

    let item = match acquire_download_item(
        &client,
        app_id,
        &mut account,
        &tx,
        id,
        generation,
        &auth_gen,
        &auth_lock,
    )
    .await
    {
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
    tx.send(Action::DownloadComplete(id)).ok();
    tx.send(Action::StatusMessage(format!(
        "Download complete: {filename}"
    )))
    .ok();
}

#[allow(clippy::too_many_arguments)]
async fn acquire_download_item(
    client: &Arc<Mutex<AppleClient>>,
    app_id: i64,
    account: &mut ipatool_core::model::Account,
    tx: &mpsc::UnboundedSender<Action>,
    id: usize,
    generation: u64,
    auth_gen: &AtomicU64,
    auth_lock: &Mutex<()>,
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
                purchase_for_download(client, app_id, account, tx, generation, auth_gen, auth_lock)
                    .await?;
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
                let (new_acc, location) =
                    tui_reauth(client, account, generation, auth_gen, auth_lock)
                        .await
                        .map_err(|e| format!("re-auth failed: {e}"))?;
                *account = new_acc.clone();
                tx.send(Action::AccountRefreshed {
                    generation,
                    account: new_acc,
                    location,
                })
                .ok();
            }
            Err(e) => return Err(e.to_string()),
        }
    }

    Err(last_error.map_or_else(
        || "failed to get download info after retries".into(),
        |e| format!("failed to get download info after retries: {e}"),
    ))
}

#[allow(clippy::too_many_arguments)]
async fn purchase_for_download(
    client: &Arc<Mutex<AppleClient>>,
    app_id: i64,
    account: &mut ipatool_core::model::Account,
    tx: &mpsc::UnboundedSender<Action>,
    generation: u64,
    auth_gen: &AtomicU64,
    auth_lock: &Mutex<()>,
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
            let (new_acc, location) = tui_reauth(client, account, generation, auth_gen, auth_lock)
                .await
                .map_err(|e| format!("re-auth failed: {e}"))?;
            *account = new_acc.clone();
            tx.send(Action::AccountRefreshed {
                generation,
                account: new_acc,
                location,
            })
            .ok();
            let c = client.lock().await;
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use ipatool_core::credential::StoreLocation;
    use ipatool_core::model::Account;

    use super::*;

    fn dummy_account() -> Account {
        Account {
            email: "u@example.com".into(),
            password_token: "tok".into(),
            directory_services_id: "1".into(),
            name: "User".into(),
            store_front: "143441".into(),
            pod: None,
            password: Some("pw".into()),
        }
    }

    #[derive(Default)]
    struct FakeClient(Option<Account>);

    impl SessionClient for FakeClient {
        fn set_session_account(&mut self, account: Account) {
            self.0 = Some(account);
        }
    }

    #[tokio::test]
    async fn reauth_commit_aborts_without_writing_after_logout_bumps_generation() {
        let auth_gen = AtomicU64::new(1);
        let auth_lock = Mutex::new(());
        let client = Mutex::new(FakeClient::default());
        let wrote = Arc::new(AtomicBool::new(false));
        let wrote_clone = Arc::clone(&wrote);

        // Simulate logout bumping generation before in-flight reauth reaches commit.
        auth_gen.fetch_add(1, Ordering::SeqCst);

        let res = commit_refreshed_account(
            dummy_account(),
            1,
            &auth_gen,
            &auth_lock,
            &client,
            move |_| {
                wrote_clone.store(true, Ordering::SeqCst);
                Ok(StoreLocation::Native)
            },
        )
        .await;

        assert!(res.is_err());
        assert!(
            !wrote.load(Ordering::SeqCst),
            "stale reauth must never write credentials back after logout"
        );
        assert!(client.lock().await.0.is_none());
    }

    #[tokio::test]
    async fn reauth_commit_does_not_deadlock_with_a_concurrent_logout() {
        let auth_gen = Arc::new(AtomicU64::new(1));
        let auth_lock = Arc::new(Mutex::new(()));
        let client = Arc::new(Mutex::new(FakeClient::default()));

        // Logout: holds the store lock, then needs the client.
        let logout_guard = Arc::clone(&auth_lock).lock_owned().await;
        let logout = {
            let client = Arc::clone(&client);
            let auth_gen = Arc::clone(&auth_gen);
            tokio::spawn(async move {
                let _store_guard = logout_guard;
                tokio::task::yield_now().await;
                client.lock().await.0 = None;
                auth_gen.fetch_add(1, Ordering::SeqCst);
            })
        };

        let commit =
            commit_refreshed_account(dummy_account(), 1, &auth_gen, &auth_lock, &client, |_| {
                Ok(StoreLocation::Native)
            });
        let (commit_res, logout_res) =
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                tokio::join!(commit, logout)
            })
            .await
            .expect("refresh commit and logout must not deadlock");

        logout_res.unwrap();
        assert!(commit_res.is_err(), "logout won the store lock first");
        assert!(client.lock().await.0.is_none());
    }

    #[tokio::test]
    async fn reauth_commit_saves_and_updates_the_client() {
        let auth_gen = AtomicU64::new(1);
        let auth_lock = Mutex::new(());
        let client = Mutex::new(FakeClient::default());

        let (account, location) =
            commit_refreshed_account(dummy_account(), 1, &auth_gen, &auth_lock, &client, |_| {
                Ok(StoreLocation::Native)
            })
            .await
            .unwrap();

        assert_eq!(location, StoreLocation::Native);
        assert_eq!(client.lock().await.0.as_ref().unwrap().email, account.email);
    }
}
