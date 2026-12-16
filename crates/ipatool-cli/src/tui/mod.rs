pub mod action;
pub mod app;
pub mod event;
pub mod handler;
pub mod ota;
pub mod tabs;
pub mod theme;
pub mod versions;

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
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
use tokio_util::sync::CancellationToken;

use ipatool_core::account_store::AccountStore;
use ipatool_core::api::download::{
    DownloadRetryPolicy, DownloadStreamEvent, download_file_resumable,
};
use ipatool_core::client::AppleClient;
use ipatool_core::credential::StoreLocation;
use ipatool_core::model::{AccountId, PackageFormat, Platform};

use crate::data_dir;

use self::action::Action;
use self::app::{ActiveTab, App_, DownloadStage, InputMode};
use self::event::{Event, EventHandler};
use self::versions::{ResolvedVersionMeta, VersionPickerState};

pub async fn run(account_selector: Option<&str>) -> Result<()> {
    let data_dir = data_dir();
    std::fs::create_dir_all(&data_dir).ok();
    let machine = ipatool_core::guid::generate_machine_identity_in(&data_dir)
        .context("failed to generate GUID")?;
    let store = Arc::new(AccountStore::open_in(&data_dir).context("failed to open account store")?);

    let (account_id, account) = match account_selector.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sel) => {
            let meta = store.resolve(Some(sel))?;
            let acc = store
                .load_account(&meta.id)
                .context("failed to load credentials")?
                .with_context(|| {
                    format!(
                        "credentials missing for account {} ({}); run `ipatool auth login --email {}`",
                        meta.email, meta.id, meta.email
                    )
                })?;
            (Some(meta.id), Some(acc))
        }
        None => match store.resolve(None) {
            Ok(meta) => {
                let acc = store.load_account(&meta.id).ok().flatten();
                let id = acc.as_ref().map(|_| meta.id.clone());
                (id, acc)
            }
            Err(_) => (None, None),
        },
    };

    let (action_tx, action_rx) = mpsc::unbounded_channel::<Action>();
    let downloads_path = data_dir.join("tui_downloads.json");
    let mut app = App_::new(
        store,
        machine,
        data_dir,
        crate::cache_dir(),
        account_id,
        account,
        action_tx.clone(),
        Some(downloads_path),
    )?;

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let result = run_loop(&mut terminal, &mut app, action_rx).await;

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
) -> Result<()> {
    let mut events = EventHandler::new();
    let mut needs_redraw = true;

    loop {
        if app.should_quit {
            app.save_downloads();
            app.persist_all_session_cookies();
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
            if let Some(prev) = app.search_task.take() {
                prev.abort();
            }
            if let Some(prev) = app.library_task.take() {
                prev.abort();
            }
            if let Some(mut picker) = app.version_picker.take() {
                picker.abort_tasks();
            }
            app.should_quit = true;
        }
        Action::Tick | Action::Render => {}
        Action::SwitchTab(tab) => {
            app.pending_revoke_account = None;
            app.active_tab = tab;
            if tab == ActiveTab::Library
                && app.account.is_some()
                && !app.library_has_loaded
                && !app.library_is_loading
                && app.library_error.is_none()
            {
                app.action_tx.send(Action::RefreshLibrary).ok();
            }
        }
        Action::CycleSearchPlatform => {
            app.search_seq = app.search_seq.wrapping_add(1);
            if let Some(prev) = app.search_task.take() {
                prev.abort();
            }
            app.search_platform = app.search_platform.next();
            app.status_message = format!(
                "Platform switched to {} (.{})",
                app.search_platform.display_name(),
                app.search_platform.package_extension()
            );
            if app.search_input.value().trim().is_empty() {
                app.is_loading = false;
            } else {
                app.action_tx.send(Action::SubmitSearch).ok();
            }
        }
        Action::SubmitSearch => {
            let query = app.search_input.value().trim().to_string();
            if query.is_empty() {
                return;
            }
            app.search_seq = app.search_seq.wrapping_add(1);
            if let Some(prev) = app.search_task.take() {
                prev.abort();
            }
            let seq = app.search_seq;
            app.is_loading = true;
            app.search_results.clear();
            app.search_table_state.select(None);
            app.selected_detail = None;
            if app.active_tab == ActiveTab::Search {
                app.status_message = format!(
                    "Searching {} App Store for \"{query}\"...",
                    app.search_platform.display_name()
                );
            }

            let client = Arc::clone(&app.anonymous_client);
            let tx = app.action_tx.clone();
            let country = app.search_country.clone();
            let platform = app.search_platform;

            app.search_task = Some(tokio::spawn(async move {
                let result = {
                    let c = client.lock().await;
                    ipatool_core::api::search::search(&c, &query, &country, platform, 25).await
                };
                match result {
                    Ok(apps) => {
                        tx.send(Action::SearchResults { seq, apps }).ok();
                    }
                    Err(e) => {
                        tx.send(Action::SearchError {
                            seq,
                            error: e.to_string(),
                        })
                        .ok();
                    }
                }
            }));
        }
        Action::SearchResults { seq, apps } => {
            if seq != app.search_seq {
                return;
            }
            app.search_task = None;
            app.is_loading = false;
            let count = apps.len();
            app.search_results = apps;
            if !app.search_results.is_empty() {
                app.search_table_state.select(Some(0));
                app.update_selected_detail();
            }
            if app.active_tab == ActiveTab::Search {
                app.status_message = format!(
                    "Found {count} {} results",
                    app.search_platform.display_name()
                );
            }
        }
        Action::SearchError { seq, error } => {
            if seq != app.search_seq {
                return;
            }
            app.search_task = None;
            app.is_loading = false;
            app.status_message = format!("Search error: {error}");
        }
        Action::RefreshLibrary => {
            if app.account.is_none() || app.effective_account_id().is_none() {
                app.status_message = "Login required to load purchased apps".to_string();
                return;
            }
            if let Some(prev) = app.library_task.take() {
                prev.abort();
            }
            app.library_seq = app.library_seq.wrapping_add(1);
            let seq = app.library_seq;
            let Some(handle) = spawn_library_worker(app, seq) else {
                return;
            };
            app.library_is_loading = true;
            app.library_error = None;
            app.status_message = "Loading purchased apps from App Store...".to_string();
            app.library_task = Some(handle);
        }
        Action::LibraryLoaded { seq, apps } => {
            if seq != app.library_seq {
                return;
            }
            app.library_task = None;
            app.library_is_loading = false;
            app.library_has_loaded = true;
            app.library_error = None;
            app.library_apps = apps;
            app.clamp_library_selection();
            let count = app.library_apps.len();
            app.status_message = format!("Loaded {count} purchased apps in Library");
        }
        Action::LibraryError { seq, error } => {
            if seq != app.library_seq {
                return;
            }
            app.library_task = None;
            app.library_is_loading = false;
            app.library_error = Some(error.clone());
            app.status_message = format!("Failed to load purchased apps: {error}");
        }
        Action::CycleLibraryPlatformFilter => {
            app.library_platform_filter = match app.library_platform_filter {
                None => Some(Platform::IPhone),
                Some(Platform::IPhone) => Some(Platform::IPad),
                Some(Platform::IPad) => Some(Platform::MacOS),
                Some(Platform::MacOS) => Some(Platform::VisionOS),
                Some(Platform::VisionOS | Platform::AppleTV) => None,
            };
            app.clamp_library_selection();
            let label = app
                .library_platform_filter
                .map_or("All", Platform::display_name);
            app.status_message = format!(
                "Library filter: {label} ({} matching)",
                app.filtered_library_indices().len()
            );
        }
        Action::CycleLibraryTargetPlatform => {
            app.library_target_platform = match app.library_target_platform {
                None => Some(Platform::IPhone),
                Some(Platform::IPhone) => Some(Platform::IPad),
                Some(Platform::IPad) => Some(Platform::AppleTV),
                Some(Platform::AppleTV) => Some(Platform::MacOS),
                Some(Platform::MacOS) => Some(Platform::VisionOS),
                Some(Platform::VisionOS) => None,
            };
            let label = match app.library_target_platform {
                Some(p) => format!("{} (.{})", p.display_name(), p.package_extension()),
                None => "Auto (from app)".to_string(),
            };
            app.status_message = format!("Library target platform: {label}");
        }
        Action::InstallSelectedFromLibrary => {
            let Some(purchased) = app.selected_library_app().cloned() else {
                return;
            };
            let platform = app.effective_library_platform(&purchased);
            let core_app = purchased.to_app();
            install_app_version(app, &core_app, platform, None, true, None);
        }
        Action::StartDownload {
            bundle_id,
            app_name,
            app_id,
            platform,
            external_version_id,
            is_latest,
            version_label,
            auto_install,
        } => {
            enqueue_download(
                app,
                bundle_id,
                app_name,
                app_id,
                platform,
                external_version_id,
                is_latest,
                version_label,
                auto_install,
            );
        }
        Action::ResumeDownload(id) => {
            resume_download(app, id);
        }
        Action::DownloadResolved {
            id,
            partial_path,
            external_version_id,
        } => {
            if let Some(dl) = app.download_by_id_mut(id) {
                dl.partial_path = Some(partial_path);
                dl.external_version_id = external_version_id;
            }
            app.save_downloads();
        }
        Action::DownloadProgress {
            id,
            stage,
            progress,
            total,
        } => {
            if let Some(dl) = app.download_by_id_mut(id) {
                dl.stage = stage;
                dl.retry_status = None;
                if stage == DownloadStage::Decrypting {
                    dl.decrypt_progress = progress;
                    if total > 0 {
                        dl.decrypt_total = total;
                    }
                } else {
                    if progress > 0 || stage != DownloadStage::Patching {
                        dl.progress = progress;
                    }
                    if total > 0 {
                        dl.total = total;
                    }
                }
            }
        }
        Action::DownloadRetrying {
            id,
            attempt,
            max_retries,
            progress,
            total,
            reason,
        } => {
            if let Some(dl) = app.download_by_id_mut(id) {
                dl.stage = DownloadStage::Retrying;
                dl.progress = progress;
                if total > 0 {
                    dl.total = total;
                }
                let status = format!("Auto-resuming ({attempt}/{max_retries}): {reason}");
                dl.retry_status = Some(status.clone());
                app.status_message = format!("{} — {status}", dl.app_name);
            }
        }
        Action::DownloadComplete { id, path } => {
            let mut should_install = false;
            let mut can_ota = false;
            if let Some(dl) = app.download_by_id_mut(id) {
                dl.stage = DownloadStage::Complete;
                dl.decrypt_progress = 0;
                dl.decrypt_total = 0;
                dl.retry_status = None;
                dl.error = None;
                dl.output_path = Some(path.clone());
                dl.partial_path = None;
                can_ota = dl.platform.supports_ios_ota_install() && !path_is_pkg(&path);
                should_install = dl.auto_install && can_ota;
            }
            // Evict any older `Complete` entries referencing the same overwritten `output_path`.
            let selected_id = app
                .download_list_state
                .selected()
                .and_then(|idx| app.downloads.get(idx))
                .map(|d| d.id);
            let before_len = app.downloads.len();
            app.downloads.retain(|d| {
                d.id == id
                    || !(d.stage == DownloadStage::Complete
                        && d.output_path.as_ref() == Some(&path))
            });
            if app.downloads.len() != before_len {
                if let Some(sel_id) = selected_id {
                    let new_idx = app
                        .downloads
                        .iter()
                        .position(|d| d.id == sel_id)
                        .or_else(|| app.downloads.iter().position(|d| d.id == id));
                    app.download_list_state.select(new_idx);
                }
                app.fix_download_selection();
            }
            if should_install && app.ota_session.is_none() && app.input_mode == InputMode::Normal {
                spawn_ota_install(app, path);
            } else if !can_ota {
                app.status_message = format!("Saved package to {}", path.display());
            }
            app.save_downloads();
        }
        Action::DownloadError { id, error } => {
            if let Some(dl) = app.download_by_id_mut(id) {
                dl.retry_status = None;
                dl.decrypt_progress = 0;
                dl.decrypt_total = 0;
                if dl.cancel_token.is_cancelled() {
                    dl.stage = DownloadStage::Cancelled;
                    app.status_message =
                        "Download paused/cancelled (press r on Downloads tab to resume)"
                            .to_string();
                } else {
                    dl.stage = DownloadStage::Failed;
                    dl.error = Some(error.clone());
                    app.status_message =
                        format!("Download interrupted (press r to resume): {error}");
                }
            }
            app.save_downloads();
        }
        Action::CancelDownload(id) => {
            if let Some(idx) = app.downloads.iter().position(|d| d.id == id) {
                match app.downloads[idx].stage {
                    DownloadStage::Failed | DownloadStage::Cancelled => {
                        let removed = app.downloads.remove(idx);
                        if let Some(ref part) = removed.partial_path {
                            let is_inflight = app.inflight_partials.lock().unwrap().contains(part);
                            let shared_with_other = app.downloads.iter().any(|d| {
                                d.partial_path.as_ref() == Some(part)
                                    || (d.stage.is_active()
                                        && d.partial_path.is_none()
                                        && d.account_id == removed.account_id
                                        && d.matches_target(
                                            removed.app_id,
                                            removed.platform,
                                            removed.external_version_id.as_deref(),
                                            removed.is_latest,
                                        ))
                            });
                            if !is_inflight && !shared_with_other {
                                let _ = std::fs::remove_file(
                                    ipatool_core::ipa::patch::decrypted_stage_path(part),
                                );
                                let _ = std::fs::remove_file(part);
                            }
                        }
                        app.fix_download_selection();
                        app.save_downloads();
                        app.status_message = format!("Removed {}", removed.app_name);
                    }
                    DownloadStage::Complete => {
                        let removed = app.downloads.remove(idx);
                        app.fix_download_selection();
                        app.save_downloads();
                        app.status_message = format!("Removed {} from history", removed.app_name);
                    }
                    _ => {
                        app.downloads[idx].cancel_token.cancel();
                    }
                }
            }
        }
        Action::DownloadCancelled(id) => {
            if let Some(dl) = app.download_by_id_mut(id) {
                dl.stage = DownloadStage::Cancelled;
                dl.decrypt_progress = 0;
                dl.decrypt_total = 0;
                dl.retry_status = None;
            }
            app.save_downloads();
            app.status_message =
                "Download paused/cancelled (press r on Downloads tab to resume)".to_string();
        }
        Action::ClearFinishedDownloads => {
            app.clear_finished_downloads();
            app.save_downloads();
            app.status_message = "Cleared completed downloads".to_string();
        }
        Action::OpenVersionPicker => {
            let target = match app.active_tab {
                ActiveTab::Search => app
                    .selected_app()
                    .cloned()
                    .map(|a| (a, app.search_platform, false)),
                ActiveTab::Library => app.selected_library_app().map(|p| {
                    let plat = app.effective_library_platform(p);
                    (p.to_app(), plat, true)
                }),
                _ => None,
            };
            let Some((selected, platform, from_library)) = target else {
                return;
            };
            if app.account.is_none() || app.effective_account_id().is_none() {
                app.status_message = "Login required to list versions".to_string();
                return;
            }
            if let Some(mut prev) = app.version_picker.take() {
                prev.abort_tasks();
            }
            app.version_picker_seq = app.version_picker_seq.wrapping_add(1);
            let seq = app.version_picker_seq;
            let auto_purchase = !from_library && selected.price <= 0.0;
            let Some(handle) =
                spawn_version_list_worker(app, seq, selected.clone(), platform, auto_purchase)
            else {
                return;
            };
            app.status_message = format!(
                "Loading {} version history for {}...",
                platform.display_name(),
                selected.name
            );

            let mut picker = VersionPickerState::new(seq, selected, platform, auto_purchase);
            picker.list_task = Some(handle);
            app.version_picker = Some(picker);
            app.input_mode = InputMode::VersionPicker;
        }
        Action::ReloadVersionPicker => {
            if app.account.is_none() || app.effective_account_id().is_none() {
                app.status_message = "Login required to list versions".to_string();
                return;
            }
            let Some((target_app, platform, auto_purchase)) = app
                .version_picker
                .as_ref()
                .map(|p| (p.app.clone(), p.platform, p.auto_purchase))
            else {
                return;
            };
            app.version_picker_seq = app.version_picker_seq.wrapping_add(1);
            let seq = app.version_picker_seq;
            let Some(handle) =
                spawn_version_list_worker(app, seq, target_app.clone(), platform, auto_purchase)
            else {
                return;
            };
            if let Some(ref mut picker) = app.version_picker {
                picker.abort_tasks();
                picker.seq = seq;
                picker.is_loading = true;
                picker.loading_note = None;
                picker.error = None;
                picker.list_task = Some(handle);
            }
            app.status_message = format!(
                "Reloading {} version history for {}...",
                platform.display_name(),
                target_app.name
            );
        }
        Action::CloseVersionPicker => {
            close_version_picker(app);
        }
        Action::VersionPickerLoadingNote { seq, note } => {
            if let Some(ref mut picker) = app.version_picker
                && picker.seq == seq
            {
                picker.loading_note = Some(note);
            }
        }
        Action::VersionsLoaded { seq, versions } => {
            let Some(ref mut picker) = app.version_picker else {
                return;
            };
            if picker.seq != seq {
                return;
            }
            picker.list_task = None;
            picker.is_loading = false;
            picker.loading_note = None;
            picker.error = None;
            let count = versions.len();
            let app_name = picker.app.name.clone();
            let plat = picker.platform.display_name();
            picker.versions = versions;
            picker.clamp_selection();
            app.status_message = format!("Loaded {count} {plat} versions for {app_name}");
        }
        Action::VersionsError { seq, error } => {
            let Some(ref mut picker) = app.version_picker else {
                return;
            };
            if picker.seq != seq {
                return;
            }
            picker.list_task = None;
            picker.is_loading = false;
            picker.loading_note = None;
            picker.error = Some(error.clone());
            app.status_message = format!("Failed to list versions: {error}");
        }
        Action::ResolveSelectedVersionMetadata => {
            if app.account.is_none() || app.effective_account_id().is_none() {
                app.status_message = "Login required to resolve version metadata".to_string();
                return;
            }
            let Some((seq, app_id, app_name, platform, ext_id)) = app
                .version_picker
                .as_ref()
                .filter(|p| !p.is_loading)
                .and_then(|p| {
                    let sel = p.selected_item()?;
                    if p.meta_tasks.contains_key(&sel.external_version_id)
                        || p.resolved_meta.contains_key(&sel.external_version_id)
                    {
                        return None;
                    }
                    Some((
                        p.seq,
                        p.app.id,
                        p.app.name.clone(),
                        p.platform,
                        sel.external_version_id.clone(),
                    ))
                })
            else {
                return;
            };

            let Some(handle) =
                spawn_version_meta_worker(app, seq, app_id, platform, ext_id.clone())
            else {
                return;
            };
            if let Some(ref mut picker) = app.version_picker {
                picker.resolve_errors.remove(&ext_id);
                picker.meta_tasks.insert(ext_id.clone(), handle);
            }
            app.status_message = format!("Resolving metadata for {app_name} #{ext_id}...");
        }
        Action::VersionMetadataLoaded {
            seq,
            external_version_id,
            metadata,
        } => {
            let Some(ref mut picker) = app.version_picker else {
                return;
            };
            if picker.seq != seq {
                return;
            }
            picker.meta_tasks.remove(&external_version_id);
            picker.resolve_errors.remove(&external_version_id);
            let summary = match metadata.bundle_short_version.as_deref() {
                Some(v) => format!("v{v}"),
                None => "resolved".to_string(),
            };
            picker
                .resolved_meta
                .insert(external_version_id.clone(), metadata);
            picker.clamp_selection();
            app.status_message = format!("Resolved #{external_version_id} → {summary}");
        }
        Action::VersionMetadataError {
            seq,
            external_version_id,
            error,
        } => {
            let Some(ref mut picker) = app.version_picker else {
                return;
            };
            if picker.seq != seq {
                return;
            }
            picker.meta_tasks.remove(&external_version_id);
            let badge = if error.contains("no longer available") {
                "unavailable".to_string()
            } else {
                "resolve failed".to_string()
            };
            picker
                .resolve_errors
                .insert(external_version_id.clone(), badge);
            app.status_message = format!("Failed to resolve #{external_version_id}: {error}");
        }
        Action::DownloadSelectedFromVersionPicker { auto_install } => {
            let Some((target_app, platform, ext_id, is_latest, label)) = app
                .version_picker
                .as_ref()
                .filter(|p| !p.is_loading)
                .and_then(|p| {
                    let item = p.selected_item()?;
                    let label = p.download_version_label(item);
                    Some((
                        p.app.clone(),
                        p.platform,
                        item.external_version_id.clone(),
                        item.is_latest,
                        label,
                    ))
                })
            else {
                return;
            };

            if auto_install && !platform.supports_ios_ota_install() {
                app.status_message = format!(
                    "Wireless iPhone OTA only installs iPhone/iPad .ipa apps (press Enter or d to download .{})",
                    platform.package_extension()
                );
                return;
            }

            close_version_picker(app);

            if auto_install {
                install_app_version(
                    app,
                    &target_app,
                    platform,
                    Some(ext_id),
                    is_latest,
                    Some(label),
                );
            } else {
                enqueue_download(
                    app,
                    target_app.bundle_id,
                    target_app.name,
                    target_app.id,
                    platform,
                    Some(ext_id),
                    is_latest,
                    Some(label),
                    false,
                );
            }
        }
        Action::InstallSelectedFromSearch => {
            let Some(selected) = app.selected_app().cloned() else {
                return;
            };
            let platform = app.search_platform;
            install_app_version(app, &selected, platform, None, true, None);
        }
        Action::InstallSelectedFromDownloads => {
            let Some(idx) = app.download_list_state.selected() else {
                return;
            };
            let Some(dl) = app.downloads.get_mut(idx) else {
                return;
            };

            let is_pkg = dl.output_path.as_deref().is_some_and(path_is_pkg);
            if !dl.platform.supports_ios_ota_install() || is_pkg {
                let msg = non_ios_ota_hint(dl.platform, dl.output_path.as_deref());
                app.status_message = msg.clone();
                app.input_mode = InputMode::Popup(msg);
                return;
            }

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
                | DownloadStage::Retrying
                | DownloadStage::Patching
                | DownloadStage::Decrypting => {
                    dl.auto_install = true;
                    app.status_message = format!(
                        "OTA QR code will open automatically once {} finishes",
                        dl.app_name
                    );
                }
                DownloadStage::Failed | DownloadStage::Cancelled => {
                    app.status_message =
                        "Press r to resume this download first, or select a completed IPA".into();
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
            let email = app.login_email.value().trim().to_string();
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

            // Reuse existing account cookies only when signing back into an already-registered email;
            // otherwise create a brand-new isolated client (`cookie_path = None`) sharing machine/adi/shared_amd
            // so signing in never pollutes another account's cookie jar.
            let existing_meta = app
                .account_store
                .list()
                .into_iter()
                .find(|m| m.email.eq_ignore_ascii_case(&email));
            let client = match existing_meta {
                Some(ref meta) => match app.clients.get(&meta.id) {
                    Some(existing) => Arc::clone(existing),
                    None => {
                        let cp = app.account_store.cookie_path_for(&meta.id);
                        match app.build_isolated_client(Some(&cp)) {
                            Ok(c) => Arc::new(Mutex::new(c)),
                            Err(e) => {
                                app.login_error = Some(e.to_string());
                                app.status_message = format!("Login failed: {e}");
                                return;
                            }
                        }
                    }
                },
                None => match app.build_isolated_client(None) {
                    Ok(c) => Arc::new(Mutex::new(c)),
                    Err(e) => {
                        app.login_error = Some(e.to_string());
                        app.status_message = format!("Login failed: {e}");
                        return;
                    }
                },
            };

            app.status_message = "Logging in...".to_string();
            app.login_error = None;

            let store = Arc::clone(&app.account_store);
            let tx = app.action_tx.clone();

            tokio::spawn(async move {
                let account = {
                    let c = client.lock().await;

                    match ipatool_core::api::bag::fetch_bag(&c).await {
                        Ok(bag) => {
                            c.set_amd_finish_url(bag.amd_finish_url.clone()).await;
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
                        let outcome = match store.upsert_login(&account, None, true) {
                            Ok(outcome) => outcome,
                            Err(e) => {
                                tx.send(Action::LoginError(format!("save failed: {e}")))
                                    .ok();
                                return;
                            }
                        };
                        let cookie_path = store.cookie_path_for(&outcome.metadata.id);
                        {
                            let mut c = client.lock().await;
                            c.save_cookies(&cookie_path).ok();
                            c.set_account(account.clone());
                        }
                        tx.send(Action::LoginSuccess {
                            account_id: outcome.metadata.id,
                            account,
                            location: outcome.location,
                            client,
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
                        tx.send(Action::LoginError(auth_code_hint)).ok();
                    }
                    Err(e) => {
                        tx.send(Action::LoginError(e.to_string())).ok();
                    }
                }
            });
        }
        Action::LoginSuccess {
            account_id,
            account,
            location,
            client,
        } => {
            app.cancel_inflight_search();
            app.reset_library();
            close_version_picker(app);
            reset_account_edit_mode(app);
            let new_country = ipatool_core::model::storefront::country_code_from_store_front(
                &account.store_front,
            )
            .unwrap_or("US")
            .to_string();
            apply_search_country_update(app, new_country);
            app.account_snapshots
                .insert(account_id.clone(), account.clone());
            app.clients.insert(account_id.clone(), client);
            app.account_id = Some(account_id.clone());
            app.account = Some(account);
            app.showing_login_form = false;
            if matches!(
                app.input_mode,
                InputMode::LoginEmail | InputMode::LoginPassword | InputMode::LoginAuthCode
            ) {
                app.input_mode = InputMode::Normal;
            }
            app.login_password.clear();
            app.login_auth_code = tui_input::Input::default();
            app.login_error = None;
            app.refresh_accounts(Some(&account_id));
            app.status_message = match location {
                StoreLocation::Native => "Logged in successfully".to_string(),
                StoreLocation::File(path) => {
                    format!("Logged in (saved in plain text to {})", path.display())
                }
            };
        }
        Action::LoginError(err) => {
            if app.active_tab == ActiveTab::Account
                && (app.showing_login_form || app.accounts.is_empty())
            {
                if app.login_auth_code.value().trim().is_empty() {
                    app.input_mode = InputMode::LoginPassword;
                } else {
                    app.input_mode = InputMode::LoginAuthCode;
                }
            }
            app.login_error = Some(err.clone());
            app.status_message = format!("Login failed: {err}");
        }
        Action::SwitchAccount(account_id) => {
            let active_account = match app.session_for(&account_id) {
                Ok(session) => session.account,
                Err(reason) => {
                    app.status_message = format!("Failed to switch account: {reason}");
                    return;
                }
            };
            let meta = match app.account_store.switch_active(&account_id) {
                Ok(meta) => meta,
                Err(e) => {
                    app.evict_cached_session(&account_id);
                    app.refresh_accounts(None);
                    app.status_message = format!("Failed to switch account: {e}");
                    return;
                }
            };
            app.cancel_inflight_search();
            app.reset_library();
            close_version_picker(app);
            let new_country = ipatool_core::model::storefront::country_code_from_store_front(
                &active_account.store_front,
            )
            .or_else(|| meta.country_code())
            .unwrap_or("US")
            .to_string();
            apply_search_country_update(app, new_country);
            app.account_id = Some(account_id.clone());
            app.account = Some(active_account.clone());
            app.showing_login_form = false;
            app.refresh_accounts(Some(&account_id));
            app.status_message = match meta.alias.as_deref() {
                Some(alias) => format!(
                    "Switched to account {alias} ({}) [{}]",
                    active_account.email, app.search_country
                ),
                None => format!(
                    "Switched to account {} [{}]",
                    active_account.email, app.search_country
                ),
            };
        }
        Action::RevokeAccount(account_id) => {
            let active_downloads = app
                .downloads
                .iter()
                .filter(|d| d.account_id == account_id && d.stage.is_active())
                .count();
            if active_downloads > 0 {
                let display = app
                    .accounts
                    .iter()
                    .find(|a| a.id == account_id)
                    .map(|a| a.alias.as_deref().unwrap_or(&a.email).to_string())
                    .unwrap_or_else(|| account_id.to_string());
                app.status_message = format!(
                    "Cannot revoke {display}: {active_downloads} active download(s) running — cancel them first"
                );
                return;
            }

            let was_tui_active = app.account_id.as_ref() == Some(&account_id);
            let outcome = match app.account_store.revoke(&account_id) {
                Ok(outcome) => outcome,
                Err(e) => {
                    app.status_message = format!("Revoke failed: {e}");
                    return;
                }
            };
            app.evict_cached_session(&account_id);

            if was_tui_active {
                app.cancel_inflight_search();
                app.reset_library();
                close_version_picker(app);
                let fallback_meta = outcome
                    .new_active
                    .or_else(|| app.account_store.resolve(None).ok());
                match fallback_meta {
                    Some(next_meta) => match app.session_for(&next_meta.id) {
                        Ok(session) => {
                            let next_acc = session.account;
                            let new_country =
                                ipatool_core::model::storefront::country_code_from_store_front(
                                    &next_acc.store_front,
                                )
                                .or_else(|| next_meta.country_code())
                                .unwrap_or("US")
                                .to_string();
                            apply_search_country_update(app, new_country);
                            app.account_id = Some(next_meta.id.clone());
                            app.account = Some(next_acc);
                            app.showing_login_form = false;
                            app.refresh_accounts(Some(&next_meta.id));
                            app.status_message = format!(
                                "Revoked {}; switched to {} [{}]",
                                outcome.revoked.email, next_meta.email, app.search_country
                            );
                        }
                        Err(_) => {
                            app.account = None;
                            app.account_id = None;
                            apply_search_country_update(app, "US".to_string());
                            app.refresh_accounts(None);
                            app.showing_login_form = app.accounts.is_empty();
                            app.status_message = format!("Revoked {}", outcome.revoked.email);
                        }
                    },
                    None => {
                        app.account = None;
                        app.account_id = None;
                        apply_search_country_update(app, "US".to_string());
                        app.login_email = tui_input::Input::default();
                        app.login_password.clear();
                        app.login_auth_code = tui_input::Input::default();
                        app.login_error = None;
                        app.showing_login_form = true;
                        app.refresh_accounts(None);
                        app.status_message =
                            format!("Revoked {}; no accounts remaining", outcome.revoked.email);
                    }
                }
            } else {
                app.refresh_accounts(None);
                app.status_message = format!("Revoked account {}", outcome.revoked.email);
            }
        }
        Action::SaveAccountAlias { account_id, alias } => {
            let trimmed = alias.trim();
            let parsed = if trimmed.is_empty() {
                None
            } else {
                match ipatool_core::model::ProfileAlias::new(trimmed) {
                    Ok(a) => Some(a),
                    Err(e) => {
                        app.status_message = format!("Invalid alias: {e}");
                        return;
                    }
                }
            };
            match app.account_store.set_alias(&account_id, parsed) {
                Ok(updated) => {
                    app.refresh_accounts(Some(&account_id));
                    let new_label = app.account_label_for(&account_id, &updated.email);
                    let mut downloads_updated = false;
                    for dl in &mut app.downloads {
                        if dl.account_id == account_id && dl.account_label != new_label {
                            dl.account_label = new_label.clone();
                            downloads_updated = true;
                        }
                    }
                    if downloads_updated {
                        app.save_downloads();
                    }
                    app.status_message = match updated.alias.as_deref() {
                        Some(al) => format!("Set alias '{al}' for {}", updated.email),
                        None => format!("Cleared alias for {}", updated.email),
                    };
                }
                Err(e) => {
                    app.refresh_accounts(None);
                    app.status_message = format!("Failed to update alias: {e}");
                }
            }
        }
        Action::AccountRefreshed {
            account_id,
            account,
        } => {
            app.account_snapshots
                .insert(account_id.clone(), account.clone());
            if app.account_id.as_ref() == Some(&account_id) {
                if let Some(country) =
                    ipatool_core::model::storefront::country_code_from_store_front(
                        &account.store_front,
                    )
                {
                    app.search_country = country.to_string();
                }
                app.account = Some(account);
            }
            app.refresh_accounts(None);
        }
        Action::Purchase {
            app: target_app,
            platform,
        } => {
            let Some(mut account) = app.account.clone() else {
                app.status_message = "Login required to purchase".to_string();
                return;
            };
            let Some(account_id) = app.effective_account_id() else {
                app.status_message = "Login required to purchase".to_string();
                return;
            };
            let client = match app.session_client_for(&account_id, &account) {
                Ok(c) => c,
                Err(e) => {
                    app.status_message = format!("Failed to prepare account session: {e}");
                    return;
                }
            };
            let cookie_path = app.account_store.cookie_path_for(&account_id);
            app.status_message = format!(
                "Purchasing {} ({})...",
                target_app.name,
                platform.display_name()
            );

            let store = Arc::clone(&app.account_store);
            let tx = app.action_tx.clone();
            let app_id = target_app.id;

            tokio::spawn(async move {
                let result = {
                    let c = client.lock().await;
                    let res = ipatool_core::api::purchase::purchase_with_platform(
                        &c, app_id, &account, platform,
                    )
                    .await;
                    if res.is_ok() {
                        c.save_cookies(&cookie_path).ok();
                    }
                    res
                };
                match result {
                    Ok(()) => {
                        tx.send(Action::LicenseAcquired {
                            account_id,
                            app: target_app,
                            platform,
                            announce_purchase: true,
                        })
                        .ok();
                    }
                    Err(e) if e.is_token_expired() => {
                        if let Err(err) = tui_reauth_and_update(
                            &client,
                            &store,
                            &account_id,
                            &cookie_path,
                            &mut account,
                            &tx,
                        )
                        .await
                        {
                            tx.send(Action::PurchaseError(err)).ok();
                            return;
                        }
                        let retry = {
                            let c = client.lock().await;
                            let res = ipatool_core::api::purchase::purchase_with_platform(
                                &c, app_id, &account, platform,
                            )
                            .await;
                            if res.is_ok() {
                                c.save_cookies(&cookie_path).ok();
                            }
                            res
                        };
                        match retry {
                            Ok(()) => {
                                tx.send(Action::LicenseAcquired {
                                    account_id,
                                    app: target_app,
                                    platform,
                                    announce_purchase: true,
                                })
                                .ok();
                            }
                            Err(e) => {
                                tx.send(Action::PurchaseError(purchase_error_text(&e, platform)))
                                    .ok();
                            }
                        }
                    }
                    Err(e) => {
                        tx.send(Action::PurchaseError(purchase_error_text(&e, platform)))
                            .ok();
                    }
                }
            });
        }
        Action::LicenseAcquired {
            account_id,
            app: purchased_app,
            platform,
            announce_purchase,
        } => {
            let name = purchased_app.name.clone();
            if app.account_id.as_ref() == Some(&account_id) {
                app.insert_purchased_app_if_loaded(&purchased_app, platform);
            }
            if announce_purchase {
                app.status_message = format!("Purchased: {name}");
            }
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

fn close_version_picker(app: &mut App_) {
    if let Some(mut picker) = app.version_picker.take() {
        picker.abort_tasks();
    }
    if app.input_mode == InputMode::VersionPicker {
        app.input_mode = InputMode::Normal;
    }
}

fn reset_account_edit_mode(app: &mut App_) {
    app.alias_edit_target = None;
    app.alias_edit_input.reset();
    if app.input_mode == InputMode::EditAccountAlias {
        app.input_mode = InputMode::Normal;
    }
}

fn apply_search_country_update(app: &mut App_, new_country: String) {
    let changed = app.search_country != new_country;
    app.search_country = new_country;
    if changed {
        app.search_results.clear();
        app.search_table_state.select(None);
        app.selected_detail = None;
        if !app.search_input.value().trim().is_empty() {
            app.action_tx.send(Action::SubmitSearch).ok();
        }
    }
}

fn path_is_pkg(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pkg"))
}

fn non_ios_ota_hint(platform: Platform, saved_path: Option<&std::path::Path>) -> String {
    match (platform, saved_path) {
        (Platform::MacOS, Some(p)) => format!(
            "macOS .pkg installer cannot be installed via iOS wireless OTA.\nOpen {} directly on a Mac.",
            p.display()
        ),
        (Platform::MacOS, None) => {
            "macOS .pkg packages cannot be installed via iOS wireless OTA.\nPress d to download the .pkg locally for Mac.".to_string()
        }
        (plat, Some(p)) => format!(
            "Wireless iPhone OTA (itms-services://) only installs iPhone/iPad .ipa apps.\nSaved {} package at {}.",
            plat.display_name(),
            p.display()
        ),
        (plat, None) => format!(
            "Wireless iPhone OTA (itms-services://) only installs iPhone/iPad .ipa apps.\nPress d to download the {} .ipa locally.",
            plat.display_name()
        ),
    }
}

fn is_canonical_account_id(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Finds an `.ipa` in `dir` matching either the account-isolated format (`{account_id}_{version_id}`)
/// or the legacy / CLI default format (`{version_id}`) for `bundle_id` at `version`.
///
/// When `expected_apple_id` is `Some(email)`, verifies `iTunesMetadata.plist`'s `apple-id`
/// matches `email` case-insensitively so an IPA FairPlay-licensed to Account A is never
/// mistakenly reused when signed into Account B.
pub(crate) fn find_saved_ipa(
    dir: &Path,
    bundle_id: &str,
    version: &str,
    platform: Platform,
    expected_apple_id: Option<&str>,
) -> Option<PathBuf> {
    let prefix = if platform == Platform::IPhone {
        format!("{bundle_id}_")
    } else {
        format!("{bundle_id}_{platform}_")
    };
    let suffix = format!("_{version}.ipa");
    let expected = expected_apple_id.map(str::trim).filter(|s| !s.is_empty());
    let is_version_id =
        |id: &str| id == "latest" || (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
    let is_valid_middle = |middle: &str| {
        if is_version_id(middle) {
            return true;
        }
        let Some((acc_part, ver_part)) = middle.rsplit_once('_') else {
            return false;
        };
        is_canonical_account_id(acc_part) && is_version_id(ver_part)
    };
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            let name_matches = path
                .file_name()
                .and_then(|name| name.to_str()?.strip_prefix(&prefix)?.strip_suffix(&suffix))
                .is_some_and(is_valid_middle)
                && path.is_file();
            if !name_matches {
                return false;
            }
            match expected {
                Some(email) => ipatool_core::ipa::read_ipa_apple_id(path)
                    .is_some_and(|ipa_email| ipa_email.eq_ignore_ascii_case(email)),
                None => true,
            }
        })
}

/// Finds an `.ipa` in `dir` matching either the account-isolated format or legacy/CLI format
/// for `bundle_id` at `external_version_id`, verifying FairPlay `apple-id` when `expected_apple_id`
/// is supplied.
fn find_saved_ipa_by_version_id(
    dir: &Path,
    bundle_id: &str,
    external_version_id: &str,
    platform: Platform,
    expected_apple_id: Option<&str>,
) -> Option<PathBuf> {
    if external_version_id.is_empty() {
        return None;
    }
    let prefix = if platform == Platform::IPhone {
        format!("{bundle_id}_")
    } else {
        format!("{bundle_id}_{platform}_")
    };
    let expected = expected_apple_id.map(str::trim).filter(|s| !s.is_empty());
    let vid_prefix = format!("{external_version_id}_");
    let vid_mid = format!("_{external_version_id}_");
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            let name_matches = path
                .file_name()
                .and_then(|name| name.to_str()?.strip_prefix(&prefix)?.strip_suffix(".ipa"))
                .is_some_and(|rest| {
                    if let Some(ver) = rest.strip_prefix(&vid_prefix) {
                        !ver.is_empty()
                    } else if let Some((acc_part, ver)) = rest.split_once(&vid_mid) {
                        is_canonical_account_id(acc_part) && !ver.is_empty()
                    } else {
                        false
                    }
                })
                && path.is_file();
            if !name_matches {
                return false;
            }
            match expected {
                Some(email) => ipatool_core::ipa::read_ipa_apple_id(path)
                    .is_some_and(|ipa_email| ipa_email.eq_ignore_ascii_case(email)),
                None => true,
            }
        })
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
    } else if app.input_mode == InputMode::VersionPicker
        && let Some(ref mut picker) = app.version_picker
    {
        versions::render_version_picker_modal(f, picker);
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
    let plat = app.search_platform.display_name();
    let right_hint = if let Some(label) = app.header_account_label() {
        format!("[{plat}] [{label} · {country}] ")
    } else {
        format!("[{plat}] [{country}] [Guest] ")
    };
    let hint_span = Span::styled(right_hint, theme::label());
    let hint_width = hint_span.width() as u16;
    let remaining = area
        .width
        .saturating_sub(spans.iter().map(|s| s.width() as u16).sum::<u16>());
    if remaining > hint_width {
        let pad = remaining - hint_width;
        spans.push(Span::styled(
            " ".repeat(pad as usize),
            theme::tab_inactive(),
        ));
        spans.push(hint_span);
    }

    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_status_bar(f: &mut ratatui::Frame, app: &App_, area: Rect) {
    let keys: &[(&str, &str)] = match app.input_mode {
        InputMode::Normal => match app.active_tab {
            ActiveTab::Search => &[
                ("q", "quit"),
                ("/", "search"),
                ("p", "platform"),
                ("j/k", "nav"),
                ("d", "download"),
                ("v", "versions"),
                ("i", "install"),
                ("b", "purchase"),
                ("Tab", "next"),
            ],
            ActiveTab::Library => &[
                ("q", "quit"),
                ("/", "filter"),
                ("f", "plat filter"),
                ("p", "target"),
                ("j/k", "nav"),
                ("d", "download"),
                ("v", "versions"),
                ("i", "install"),
                ("r", "refresh"),
                ("Tab", "next"),
            ],
            ActiveTab::Downloads => &[
                ("q", "quit"),
                ("j/k", "nav"),
                ("r", "resume"),
                ("i", "install"),
                ("x", "cancel/rm"),
                ("c", "clear"),
                ("Tab", "next"),
            ],
            ActiveTab::Account if app.accounts.is_empty() => {
                &[("q", "quit"), ("l", "login"), ("Tab", "next")]
            }
            ActiveTab::Account if app.showing_login_form => &[
                ("q", "quit"),
                ("l", "edit"),
                ("Esc", "accounts"),
                ("Tab", "next"),
            ],
            ActiveTab::Account => &[
                ("q", "quit"),
                ("j/k", "nav"),
                ("Enter", "switch"),
                ("e", "alias"),
                ("a/l", "add"),
                ("r", "revoke"),
                ("Tab", "next"),
            ],
        },
        InputMode::SearchInput => &[("Enter", "search"), ("Esc", "cancel")],
        InputMode::LibraryFilterInput => &[("Enter", "apply"), ("Esc", "clear")],
        InputMode::LoginEmail => &[("Tab/Down", "next"), ("Esc", "cancel")],
        InputMode::LoginPassword => &[("Enter", "submit"), ("Up/Down", "field"), ("Esc", "cancel")],
        InputMode::LoginAuthCode => &[("Enter", "submit"), ("Up/Down", "field"), ("Esc", "cancel")],
        InputMode::EditAccountAlias => &[("Enter", "save"), ("Esc", "cancel")],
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
        InputMode::VersionPicker => {
            let is_filtering = app.version_picker.as_ref().is_some_and(|p| p.is_filtering);
            let supports_ota = app
                .version_picker
                .as_ref()
                .map_or(app.search_platform, |p| p.platform)
                .supports_ios_ota_install();
            if is_filtering {
                &[("Enter", "apply"), ("Esc", "clear")]
            } else if supports_ota {
                &[
                    ("j/k", "nav"),
                    ("m", "meta"),
                    ("/", "filter"),
                    ("Enter/d", "download"),
                    ("i", "install"),
                    ("Esc", "close"),
                ]
            } else {
                &[
                    ("j/k", "nav"),
                    ("m", "meta"),
                    ("/", "filter"),
                    ("Enter/d", "download"),
                    ("Esc", "close"),
                ]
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
    store: &AccountStore,
    account_id: &AccountId,
    cookie_path: &Path,
    account: &ipatool_core::model::Account,
) -> Result<ipatool_core::model::Account> {
    let new_account = ipatool_core::api::reauth::reauthenticate(client, account)
        .await
        .context("re-authentication failed")?;
    store
        .update_refreshed_account(account_id, &new_account)
        .context("failed to store refreshed credentials")?;
    client.save_cookies(cookie_path).ok();
    Ok(new_account)
}

async fn tui_reauth_and_update(
    client: &Arc<Mutex<AppleClient>>,
    store: &AccountStore,
    account_id: &AccountId,
    cookie_path: &Path,
    account: &mut ipatool_core::model::Account,
    tx: &mpsc::UnboundedSender<Action>,
) -> Result<(), String> {
    let new_acc = {
        let mut c = client.lock().await;
        let refreshed = tui_reauth(&c, store, account_id, cookie_path, account)
            .await
            .map_err(|err| format!("re-auth failed: {err}"))?;
        c.set_account(refreshed.clone());
        refreshed
    };
    *account = new_acc.clone();
    tx.send(Action::AccountRefreshed {
        account_id: account_id.clone(),
        account: new_acc,
    })
    .ok();
    Ok(())
}

struct InflightPartialGuard {
    set: Arc<std::sync::Mutex<HashSet<PathBuf>>>,
    path: PathBuf,
}

impl InflightPartialGuard {
    fn claim(set: &Arc<std::sync::Mutex<HashSet<PathBuf>>>, path: &Path) -> Option<Self> {
        let mut guard = set.lock().unwrap();
        if !guard.insert(path.to_path_buf()) {
            return None;
        }
        Some(Self {
            set: Arc::clone(set),
            path: path.to_path_buf(),
        })
    }
}

impl Drop for InflightPartialGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.set.lock() {
            guard.remove(&self.path);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_download_task(
    client: Arc<Mutex<AppleClient>>,
    store: Arc<AccountStore>,
    account_id: AccountId,
    cookie_path: PathBuf,
    inflight_partials: Arc<std::sync::Mutex<HashSet<PathBuf>>>,
    app_id: i64,
    bundle_id: String,
    app_name: String,
    platform: Platform,
    external_version_id: Option<String>,
    dest_dir: Option<PathBuf>,
    account: ipatool_core::model::Account,
    tx: mpsc::UnboundedSender<Action>,
    id: usize,
    cancel_token: CancellationToken,
) {
    let mut account = account;

    let item = match cancel_token
        .run_until_cancelled(acquire_download_item(
            &client,
            &store,
            &account_id,
            &cookie_path,
            app_id,
            &bundle_id,
            &app_name,
            platform,
            external_version_id.as_deref(),
            &mut account,
            &tx,
            id,
        ))
        .await
    {
        Some(Ok(item)) => item,
        Some(Err(e)) => {
            tx.send(Action::DownloadError { id, error: e }).ok();
            return;
        }
        None => {
            tx.send(Action::DownloadCancelled(id)).ok();
            return;
        }
    };

    {
        let c = client.lock().await;
        c.save_cookies(&cookie_path).ok();
    }

    let package_format = match item.resolved_package_format(platform) {
        Ok(fmt) => fmt,
        Err(e) => {
            tx.send(Action::DownloadError {
                id,
                error: e.to_string(),
            })
            .ok();
            return;
        }
    };

    let version = item
        .metadata
        .get("bundleShortVersionString")
        .and_then(|v| v.as_string())
        .unwrap_or("unknown");

    // Pin the build, so URL refreshes and resumes never splice another build into the file.
    let version_id = external_version_id.or_else(|| item.latest_external_version_id());
    let file_name = PathBuf::from(crate::commands::download::default_output_filename(
        &bundle_id,
        &account_id,
        version_id.as_deref().unwrap_or("latest"),
        version,
        platform,
        package_format.extension(),
    ));
    let dest = match dest_dir {
        Some(dir) => dir.join(file_name),
        None => file_name,
    };
    let partial_path = PathBuf::from(format!("{}.partial", dest.display()));
    if cancel_token.is_cancelled() {
        tx.send(Action::DownloadCancelled(id)).ok();
        return;
    }
    let Some(_inflight) = InflightPartialGuard::claim(&inflight_partials, &partial_path) else {
        tx.send(Action::DownloadError {
            id,
            error: format!("{} is already being downloaded", dest.display()),
        })
        .ok();
        return;
    };
    tx.send(Action::DownloadResolved {
        id,
        partial_path: partial_path.clone(),
        external_version_id: version_id.clone(),
    })
    .ok();

    tx.send(Action::StatusMessage(format!(
        "Downloading {app_name} ({}) — see Downloads tab",
        platform.display_name()
    )))
    .ok();

    let http = {
        let c = client.lock().await;
        c.http().clone()
    };
    let shared_account = Arc::new(Mutex::new(account));
    let refresh_client = Arc::clone(&client);
    let refresh_store = Arc::clone(&store);
    let refresh_account_id = account_id;
    let refresh_cookie_path = cookie_path;
    let refresh_account = Arc::clone(&shared_account);
    let refresh_tx = tx.clone();
    let refresh_ver = version_id;
    let policy = DownloadRetryPolicy::default();

    let stream_res = download_file_resumable(
        &http,
        &item.url,
        &partial_path,
        &policy,
        &cancel_token,
        || {
            let c_arc = Arc::clone(&refresh_client);
            let st_arc = Arc::clone(&refresh_store);
            let acc_id_c = refresh_account_id.clone();
            let cp_c = refresh_cookie_path.clone();
            let acc_slot = Arc::clone(&refresh_account);
            let tx_inner = refresh_tx.clone();
            let ver = refresh_ver.clone();
            async move {
                let acc = {
                    let local = acc_slot.lock().await.clone();
                    let c = c_arc.lock().await;
                    match c.account() {
                        Some(global)
                            if !global.password_token.is_empty()
                                && global.password_token != local.password_token =>
                        {
                            global.clone()
                        }
                        _ => local,
                    }
                };

                let first_try = {
                    let c = c_arc.lock().await;
                    ipatool_core::api::download::get_download_info_for_platform(
                        &c,
                        app_id,
                        &acc,
                        ver.as_deref(),
                        platform,
                    )
                    .await
                };

                match first_try {
                    Ok(refreshed) => {
                        *acc_slot.lock().await = acc;
                        Ok(Some(refreshed.url))
                    }
                    Err(e) if e.is_token_expired() => {
                        tx_inner
                            .send(Action::StatusMessage(
                                "Token expired during download, re-authenticating...".into(),
                            ))
                            .ok();
                        let renewed = {
                            let mut c = c_arc.lock().await;
                            if let Some(global) = c.account()
                                && !global.password_token.is_empty()
                                && global.password_token != acc.password_token
                            {
                                global.clone()
                            } else {
                                let new_acc = tui_reauth(&c, &st_arc, &acc_id_c, &cp_c, &acc)
                                    .await
                                    .map_err(crate::commands::map_reauth_error_for_refresh)?;
                                c.set_account(new_acc.clone());
                                tx_inner
                                    .send(Action::AccountRefreshed {
                                        account_id: acc_id_c.clone(),
                                        account: new_acc.clone(),
                                    })
                                    .ok();
                                new_acc
                            }
                        };
                        *acc_slot.lock().await = renewed.clone();
                        let retried = {
                            let c = c_arc.lock().await;
                            ipatool_core::api::download::get_download_info_for_platform(
                                &c,
                                app_id,
                                &renewed,
                                ver.as_deref(),
                                platform,
                            )
                            .await?
                        };
                        Ok(Some(retried.url))
                    }
                    Err(e) => Err(e),
                }
            }
        },
        |event| match event {
            DownloadStreamEvent::Progress {
                received_bytes,
                total_bytes,
                ..
            } => {
                tx.send(Action::DownloadProgress {
                    id,
                    stage: DownloadStage::Downloading,
                    progress: received_bytes,
                    total: total_bytes.unwrap_or(0),
                })
                .ok();
            }
            DownloadStreamEvent::Retrying {
                attempt,
                max_retries,
                received_bytes,
                total_bytes,
                reason,
            } => {
                tx.send(Action::DownloadRetrying {
                    id,
                    attempt,
                    max_retries,
                    progress: received_bytes,
                    total: total_bytes.unwrap_or(0),
                    reason,
                })
                .ok();
            }
        },
    )
    .await;

    // Never delete `partial_path` on stream failure or cancellation so pressing `r` resumes seamlessly!
    if let Err(err) = stream_res {
        if cancel_token.is_cancelled() {
            tx.send(Action::DownloadCancelled(id)).ok();
        } else {
            tx.send(Action::DownloadError {
                id,
                error: err.to_string(),
            })
            .ok();
        }
        return;
    }

    let is_encrypted_pkg = package_format == PackageFormat::Pkg
        && ipatool_core::ipa::patch::mac_dp_info(&item.sinfs).is_some();

    tx.send(Action::DownloadProgress {
        id,
        stage: if is_encrypted_pkg {
            DownloadStage::Decrypting
        } else {
            DownloadStage::Patching
        },
        progress: 0,
        total: 0,
    })
    .ok();

    let pkg_agent = if is_encrypted_pkg {
        let (http_for_agent, cache_dir_for_agent, hardware_id_for_agent) = {
            let c = client.lock().await;
            (
                c.http().clone(),
                c.cache_dir().to_path_buf(),
                c.hardware_id().to_vec(),
            )
        };
        let Some(agent_res) = cancel_token
            .run_until_cancelled(ipatool_core::ipa::patch::open_pkg_decrypter_with(
                &http_for_agent,
                &cache_dir_for_agent,
                &hardware_id_for_agent,
                &item,
            ))
            .await
        else {
            tx.send(Action::DownloadCancelled(id)).ok();
            return;
        };
        match agent_res {
            Ok(agent) => agent,
            Err(e) => {
                tx.send(Action::DownloadError {
                    id,
                    error: e.to_string(),
                })
                .ok();
                return;
            }
        }
    } else {
        None
    };

    let part_for_patch = partial_path.clone();
    let dest_for_patch = dest.clone();
    let email_for_patch = shared_account.lock().await.email.clone();
    let cancel_for_patch = cancel_token.clone();
    let tx_for_patch = tx.clone();
    let patch_res = tokio::task::spawn_blocking(move || {
        let mut last_sent = std::time::Instant::now() - std::time::Duration::from_secs(1);
        ipatool_core::ipa::patch::finalize_downloaded_package_with_progress(
            &part_for_patch,
            &dest_for_patch,
            &item,
            &email_for_patch,
            platform,
            package_format,
            pkg_agent,
            Some(&cancel_for_patch),
            |done, total| {
                if done == total || last_sent.elapsed() >= std::time::Duration::from_millis(120) {
                    last_sent = std::time::Instant::now();
                    tx_for_patch
                        .send(Action::DownloadProgress {
                            id,
                            stage: DownloadStage::Decrypting,
                            progress: done,
                            total,
                        })
                        .ok();
                }
            },
        )
    })
    .await;

    match patch_res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            tx.send(Action::DownloadError {
                id,
                error: e.to_string(),
            })
            .ok();
            return;
        }
        Err(e) => {
            tx.send(Action::DownloadError {
                id,
                error: format!("patch worker panicked: {e}"),
            })
            .ok();
            return;
        }
    }

    let filename = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    tx.send(Action::DownloadComplete { id, path: dest }).ok();
    if platform.supports_ios_ota_install() && package_format == PackageFormat::Ipa {
        tx.send(Action::StatusMessage(format!(
            "Download complete: {filename} (press i on Downloads tab to wireless install)"
        )))
        .ok();
    } else {
        tx.send(Action::StatusMessage(format!(
            "Download complete: {filename}"
        )))
        .ok();
    }
}

#[allow(clippy::too_many_arguments)]
fn find_conflicting_active_download_idx(
    downloads: &[app::DownloadTask],
    app_id: i64,
    platform: Platform,
    external_version_id: Option<&str>,
    is_latest: bool,
    account_id: &AccountId,
    partial_path: Option<&Path>,
    exclude_id: Option<usize>,
) -> Option<usize> {
    downloads.iter().position(|d| {
        if !d.stage.is_active() || exclude_id == Some(d.id) {
            return false;
        }
        if partial_path.is_some_and(|p| d.partial_path.as_deref() == Some(p)) {
            return true;
        }
        d.account_id == *account_id
            && d.matches_target(app_id, platform, external_version_id, is_latest)
    })
}

fn install_app_version(
    app: &mut App_,
    selected: &ipatool_core::model::App,
    platform: Platform,
    external_version_id: Option<String>,
    is_latest: bool,
    version_label: Option<String>,
) {
    if !platform.supports_ios_ota_install() {
        let msg = non_ios_ota_hint(platform, None);
        app.status_message = msg.clone();
        app.input_mode = InputMode::Popup(msg);
        return;
    }

    let current_account_id = app.effective_account_id();

    // 1. If an active download is already running for this target build under the current account, mark it for auto-install.
    if let Some(active_dl) = app.downloads.iter_mut().find(|d| {
        d.matches_target(
            selected.id,
            platform,
            external_version_id.as_deref(),
            is_latest,
        ) && d.stage.is_active()
            && current_account_id
                .as_ref()
                .is_none_or(|cur| d.account_id == *cur)
    }) {
        active_dl.auto_install = true;
        app.status_message = format!(
            "OTA QR code will open automatically once {} finishes downloading",
            selected.name
        );
        return;
    }

    let current_email = app
        .account
        .as_ref()
        .map(|a| a.email.trim())
        .filter(|s| !s.is_empty());

    // 2. Reuse a completed download of this target build in this session belonging to the current account if the IPA still exists on disk.
    if let Some(existing_path) = app
        .downloads
        .iter()
        .rev()
        .find(|d| {
            d.matches_target(
                selected.id,
                platform,
                external_version_id.as_deref(),
                is_latest,
            ) && d.stage == DownloadStage::Complete
                && current_account_id
                    .as_ref()
                    .is_none_or(|cur| d.account_id == *cur)
        })
        .and_then(|d| d.output_path.clone())
        .filter(|p| {
            p.is_file()
                && !path_is_pkg(p)
                && current_email.is_none_or(|email| {
                    ipatool_core::ipa::read_ipa_apple_id(p)
                        .is_some_and(|ipa_email| ipa_email.eq_ignore_ascii_case(email))
                })
        })
    {
        spawn_ota_install(app, existing_path);
        return;
    }

    // 3. Reuse a package of this build saved earlier in the current directory only if its FairPlay apple-id matches the current account.
    let saved_on_disk = match external_version_id.as_deref() {
        Some(vid) => find_saved_ipa_by_version_id(
            Path::new("."),
            &selected.bundle_id,
            vid,
            platform,
            current_email,
        ),
        None => selected.version.as_deref().and_then(|ver| {
            find_saved_ipa(
                Path::new("."),
                &selected.bundle_id,
                ver,
                platform,
                current_email,
            )
        }),
    };
    if let Some(saved) = saved_on_disk {
        spawn_ota_install(app, saved);
        return;
    }

    // 4. Otherwise download and auto-open OTA QR code upon completion.
    enqueue_download(
        app,
        selected.bundle_id.clone(),
        selected.name.clone(),
        selected.id,
        platform,
        external_version_id,
        is_latest,
        version_label,
        true,
    );
}

#[allow(clippy::too_many_arguments)]
fn enqueue_download(
    app: &mut App_,
    bundle_id: String,
    app_name: String,
    app_id: i64,
    platform: Platform,
    external_version_id: Option<String>,
    is_latest: bool,
    version_label: Option<String>,
    auto_install: bool,
) {
    let Some(account) = app.account.clone() else {
        app.status_message = if auto_install {
            "Login required to download & install".to_string()
        } else {
            "Login required to download".to_string()
        };
        return;
    };
    let Some(account_id) = app.effective_account_id() else {
        app.status_message = "Login required to download".to_string();
        return;
    };

    // One active worker per (account_id, target build).
    if let Some(idx) = find_conflicting_active_download_idx(
        &app.downloads,
        app_id,
        platform,
        external_version_id.as_deref(),
        is_latest,
        &account_id,
        None,
        None,
    ) {
        let active = &mut app.downloads[idx];
        active.auto_install |= auto_install;
        if active.version_label.is_none() {
            active.version_label = version_label;
        }
        app.status_message = format!("{app_name} is already downloading — see Downloads tab");
        return;
    }

    // If a Failed/Cancelled task already exists for the same target build + account, resume it in place!
    if let Some(existing_id) = app
        .downloads
        .iter()
        .find(|d| {
            d.account_id == account_id
                && d.matches_target(app_id, platform, external_version_id.as_deref(), is_latest)
                && matches!(d.stage, DownloadStage::Failed | DownloadStage::Cancelled)
        })
        .map(|d| d.id)
    {
        if let Some(dl) = app.download_by_id_mut(existing_id) {
            if auto_install {
                dl.auto_install = true;
            }
            if dl.version_label.is_none() {
                dl.version_label = version_label;
            }
        }
        resume_download(app, existing_id);
        return;
    }

    let client = match app.session_client_for(&account_id, &account) {
        Ok(c) => c,
        Err(e) => {
            app.status_message = format!("Failed to prepare account session: {e}");
            return;
        }
    };
    let cookie_path = app.account_store.cookie_path_for(&account_id);
    let account_label = app.account_label_for(&account_id, &account.email);
    let account_email = account.email.clone();

    let cancel_token = CancellationToken::new();
    let id = app.next_download_id;
    app.next_download_id += 1;

    let status_target = match version_label.as_deref() {
        Some(ver) => format!("{app_name} [{ver}]"),
        None => app_name.clone(),
    };

    app.downloads.push(app::DownloadTask {
        id,
        account_id: account_id.clone(),
        account_email,
        account_label: account_label.clone(),
        app_id,
        bundle_id: bundle_id.clone(),
        app_name: app_name.clone(),
        platform,
        stage: DownloadStage::Queued,
        progress: 0,
        total: 0,
        decrypt_progress: 0,
        decrypt_total: 0,
        output_path: None,
        partial_path: None,
        external_version_id: external_version_id.clone(),
        is_latest,
        version_label,
        auto_install,
        retry_status: None,
        error: None,
        cancel_token: cancel_token.clone(),
    });
    app.download_list_state
        .select(Some(app.downloads.len() - 1));
    app.status_message = if auto_install {
        format!("Downloading {status_target} [{account_label}] — OTA QR code will open when ready")
    } else {
        format!(
            "Queued {status_target} ({}) [{account_label}] — see Downloads tab",
            platform.display_name()
        )
    };

    app.save_downloads();
    spawn_download_worker(
        app,
        client,
        account_id,
        cookie_path,
        account,
        id,
        app_id,
        bundle_id,
        app_name,
        platform,
        external_version_id,
        None,
        cancel_token,
    );
}

fn resume_download(app: &mut App_, id: usize) {
    let Some((
        dl_account_id,
        dl_account_email,
        dl_account_label,
        app_id,
        bundle_id,
        app_name,
        platform,
        external_version_id,
        is_latest,
        dl_partial_path,
    )) = app.downloads.iter().find(|d| d.id == id).and_then(|dl| {
        if !matches!(dl.stage, DownloadStage::Failed | DownloadStage::Cancelled) {
            return None;
        }
        Some((
            dl.account_id.clone(),
            dl.account_email.clone(),
            dl.account_label.clone(),
            dl.app_id,
            dl.bundle_id.clone(),
            dl.app_name.clone(),
            dl.platform,
            dl.external_version_id.clone(),
            dl.is_latest,
            dl.partial_path.clone(),
        ))
    })
    else {
        return;
    };

    if let Some(idx) = find_conflicting_active_download_idx(
        &app.downloads,
        app_id,
        platform,
        external_version_id.as_deref(),
        is_latest,
        &dl_account_id,
        dl_partial_path.as_deref(),
        Some(id),
    ) {
        let active_label = app.downloads[idx].account_label.clone();
        app.status_message = format!(
            "{app_name} is already downloading under [{active_label}] — wait or cancel it first"
        );
        return;
    }

    let (account, cookie_path, client) = match app.session_for(&dl_account_id) {
        Ok(session) => (session.account, session.cookie_path, session.client),
        Err(reason) => {
            let msg = format!(
                "Cannot resume {app_name} ([{dl_account_label}] {dl_account_email}): {reason}"
            );
            if let Some(dl) = app.download_by_id_mut(id) {
                dl.stage = DownloadStage::Failed;
                dl.error = Some(reason);
            }
            app.status_message = msg;
            return;
        }
    };

    let cancel_token = CancellationToken::new();
    if let Some(dl) = app.download_by_id_mut(id) {
        dl.stage = DownloadStage::Queued;
        dl.decrypt_progress = 0;
        dl.decrypt_total = 0;
        dl.error = None;
        dl.retry_status = None;
        dl.cancel_token = cancel_token.clone();
    }

    let dest_dir = dl_partial_path
        .as_deref()
        .and_then(Path::parent)
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf);

    app.status_message = format!(
        "Resuming {app_name} ({}) [{dl_account_label}]...",
        platform.display_name()
    );
    spawn_download_worker(
        app,
        client,
        dl_account_id,
        cookie_path,
        account,
        id,
        app_id,
        bundle_id,
        app_name,
        platform,
        external_version_id,
        dest_dir,
        cancel_token,
    );
}

#[allow(clippy::too_many_arguments)]
fn spawn_download_worker(
    app: &App_,
    client: Arc<Mutex<AppleClient>>,
    account_id: AccountId,
    cookie_path: PathBuf,
    account: ipatool_core::model::Account,
    id: usize,
    app_id: i64,
    bundle_id: String,
    app_name: String,
    platform: Platform,
    external_version_id: Option<String>,
    dest_dir: Option<PathBuf>,
    cancel_token: CancellationToken,
) {
    let store = Arc::clone(&app.account_store);
    let inflight_partials = Arc::clone(&app.inflight_partials);
    let tx = app.action_tx.clone();
    let semaphore = Arc::clone(&app.download_semaphore);

    tokio::spawn(async move {
        let _permit = match cancel_token.run_until_cancelled(semaphore.acquire()).await {
            Some(Ok(p)) => p,
            Some(Err(_)) => return,
            None => {
                tx.send(Action::DownloadCancelled(id)).ok();
                return;
            }
        };
        if cancel_token.is_cancelled() {
            tx.send(Action::DownloadCancelled(id)).ok();
            return;
        }
        run_download_task(
            client,
            store,
            account_id,
            cookie_path,
            inflight_partials,
            app_id,
            bundle_id,
            app_name,
            platform,
            external_version_id,
            dest_dir,
            account,
            tx,
            id,
            cancel_token,
        )
        .await;
    });
}

fn spawn_library_worker(app: &mut App_, seq: u64) -> Option<tokio::task::JoinHandle<()>> {
    let account_id = app.effective_account_id()?;
    let mut account = app.account.clone()?;
    let client = match app.session_client_for(&account_id, &account) {
        Ok(c) => c,
        Err(e) => {
            app.status_message = format!("Failed to prepare account session: {e}");
            return None;
        }
    };
    let store = Arc::clone(&app.account_store);
    let cookie_path = app.account_store.cookie_path_for(&account_id);
    let tx = app.action_tx.clone();

    Some(tokio::spawn(async move {
        let mut reauths = 0u32;

        loop {
            let res = {
                let c = client.lock().await;
                let out = ipatool_core::api::purchases::list_all_purchases(&c, &account).await;
                if out.is_ok() {
                    c.save_cookies(&cookie_path).ok();
                }
                out
            };

            match res {
                Ok(apps) => {
                    tx.send(Action::LibraryLoaded { seq, apps }).ok();
                    return;
                }
                Err(e) if e.is_token_expired() && reauths < 2 => {
                    reauths += 1;
                    tx.send(Action::StatusMessage(
                        "Token expired, re-authenticating...".into(),
                    ))
                    .ok();
                    if let Err(err) = tui_reauth_and_update(
                        &client,
                        &store,
                        &account_id,
                        &cookie_path,
                        &mut account,
                        &tx,
                    )
                    .await
                    {
                        tx.send(Action::LibraryError { seq, error: err }).ok();
                        return;
                    }
                }
                Err(e) => {
                    tx.send(Action::LibraryError {
                        seq,
                        error: e.to_string(),
                    })
                    .ok();
                    return;
                }
            }
        }
    }))
}

fn spawn_version_list_worker(
    app: &mut App_,
    seq: u64,
    target_app: ipatool_core::model::App,
    platform: Platform,
    auto_purchase: bool,
) -> Option<tokio::task::JoinHandle<()>> {
    let account_id = app.effective_account_id()?;
    let mut account = app.account.clone()?;
    let client = match app.session_client_for(&account_id, &account) {
        Ok(c) => c,
        Err(e) => {
            app.status_message = format!("Failed to prepare account session: {e}");
            return None;
        }
    };
    let store = Arc::clone(&app.account_store);
    let cookie_path = app.account_store.cookie_path_for(&account_id);
    let tx = app.action_tx.clone();

    Some(tokio::spawn(async move {
        let max_attempts = 3;
        let mut purchase_attempted = false;
        let mut last_error = None;

        for attempt in 0..max_attempts {
            let res = {
                let c = client.lock().await;
                let out = ipatool_core::api::versions::list_versions_for_platform(
                    &c,
                    target_app.id,
                    &account,
                    platform,
                )
                .await;
                if out.is_ok() {
                    c.save_cookies(&cookie_path).ok();
                }
                out
            };

            match res {
                Ok(out) => {
                    let versions = VersionPickerState::items_from_output(out);
                    tx.send(Action::VersionsLoaded { seq, versions }).ok();
                    return;
                }
                Err(e) if e.is_license_not_found() && auto_purchase && !purchase_attempted => {
                    last_error = Some(e.to_string());
                    tx.send(Action::VersionPickerLoadingNote {
                        seq,
                        note: format!("Claiming free license for {}...", target_app.name),
                    })
                    .ok();
                    if let Err(err) = purchase_for_download(
                        &client,
                        &store,
                        &account_id,
                        &cookie_path,
                        target_app.id,
                        platform,
                        &mut account,
                        &tx,
                    )
                    .await
                    {
                        tx.send(Action::VersionsError { seq, error: err }).ok();
                        return;
                    }
                    purchase_attempted = true;
                    tx.send(Action::LicenseAcquired {
                        account_id: account_id.clone(),
                        app: target_app.clone(),
                        platform,
                        announce_purchase: false,
                    })
                    .ok();
                    tx.send(Action::VersionPickerLoadingNote {
                        seq,
                        note: "Loading available versions from the App Store...".into(),
                    })
                    .ok();
                }
                Err(e) if e.is_license_not_found() => {
                    let msg = if auto_purchase {
                        "license not found after purchase".to_string()
                    } else if target_app.price > 0.0 {
                        "license not found — paid app must be purchased in the App Store first"
                            .to_string()
                    } else {
                        "license not found for this platform".to_string()
                    };
                    tx.send(Action::VersionsError { seq, error: msg }).ok();
                    return;
                }
                Err(e) if e.is_token_expired() && attempt + 1 < max_attempts => {
                    last_error = Some(e.to_string());
                    tx.send(Action::VersionPickerLoadingNote {
                        seq,
                        note: "Token expired, re-authenticating...".into(),
                    })
                    .ok();
                    if let Err(err) = tui_reauth_and_update(
                        &client,
                        &store,
                        &account_id,
                        &cookie_path,
                        &mut account,
                        &tx,
                    )
                    .await
                    {
                        tx.send(Action::VersionsError { seq, error: err }).ok();
                        return;
                    }
                }
                Err(e) => {
                    tx.send(Action::VersionsError {
                        seq,
                        error: e.to_string(),
                    })
                    .ok();
                    return;
                }
            }
        }

        let err = last_error.map_or_else(
            || "failed to list versions after retries".into(),
            |e| format!("failed to list versions after retries: {e}"),
        );
        tx.send(Action::VersionsError { seq, error: err }).ok();
    }))
}

fn spawn_version_meta_worker(
    app: &mut App_,
    seq: u64,
    app_id: i64,
    platform: Platform,
    ext_id: String,
) -> Option<tokio::task::JoinHandle<()>> {
    let account_id = app.effective_account_id()?;
    let mut account = app.account.clone()?;
    let client = match app.session_client_for(&account_id, &account) {
        Ok(c) => c,
        Err(e) => {
            app.status_message = format!("Failed to prepare account session: {e}");
            return None;
        }
    };
    let store = Arc::clone(&app.account_store);
    let cookie_path = app.account_store.cookie_path_for(&account_id);
    let tx = app.action_tx.clone();

    Some(tokio::spawn(async move {
        for attempt in 0..2 {
            let res = {
                let c = client.lock().await;
                let out = ipatool_core::api::versions::get_version_metadata_for_platform(
                    &c, app_id, &account, &ext_id, platform,
                )
                .await;
                if out.is_ok() {
                    c.save_cookies(&cookie_path).ok();
                }
                out
            };

            match res {
                Ok(meta) => {
                    tx.send(Action::VersionMetadataLoaded {
                        seq,
                        external_version_id: ext_id,
                        metadata: ResolvedVersionMeta::from(meta),
                    })
                    .ok();
                    return;
                }
                Err(e) if crate::commands::is_empty_song_list_error(&e) => {
                    tx.send(Action::VersionMetadataError {
                        seq,
                        external_version_id: ext_id.clone(),
                        error: format!(
                            "version id {ext_id} is no longer available from the App Store"
                        ),
                    })
                    .ok();
                    return;
                }
                Err(e) if e.is_token_expired() && attempt == 0 => {
                    if let Err(err) = tui_reauth_and_update(
                        &client,
                        &store,
                        &account_id,
                        &cookie_path,
                        &mut account,
                        &tx,
                    )
                    .await
                    {
                        tx.send(Action::VersionMetadataError {
                            seq,
                            external_version_id: ext_id,
                            error: err,
                        })
                        .ok();
                        return;
                    }
                }
                Err(e) => {
                    tx.send(Action::VersionMetadataError {
                        seq,
                        external_version_id: ext_id,
                        error: e.to_string(),
                    })
                    .ok();
                    return;
                }
            }
        }
    }))
}

fn spawn_ota_install(app: &mut App_, ipa_path: PathBuf) {
    if let Some((_, prev)) = app.ota_session.take() {
        prev.server.shutdown();
        app.closing_ota = Some(prev.server);
    }

    let session_id = app.next_ota_session_id;
    app.next_ota_session_id += 1;
    app.status_message = format!("Starting wireless OTA server for {}...", ipa_path.display());

    let ca_dir = app.data_dir.join("ota");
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

#[allow(clippy::too_many_arguments)]
async fn acquire_download_item(
    client: &Arc<Mutex<AppleClient>>,
    store: &AccountStore,
    account_id: &AccountId,
    cookie_path: &Path,
    app_id: i64,
    bundle_id: &str,
    app_name: &str,
    platform: Platform,
    external_version_id: Option<&str>,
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
            ipatool_core::api::download::get_download_info_for_platform(
                &c,
                app_id,
                account,
                external_version_id,
                platform,
            )
            .await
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
                purchase_for_download(
                    client,
                    store,
                    account_id,
                    cookie_path,
                    app_id,
                    platform,
                    account,
                    tx,
                )
                .await?;
                purchase_attempted = true;
                tx.send(Action::LicenseAcquired {
                    account_id: account_id.clone(),
                    app: ipatool_core::model::App {
                        id: app_id,
                        bundle_id: bundle_id.to_string(),
                        name: app_name.to_string(),
                        version: None,
                        price: 0.0,
                        extra: std::collections::HashMap::new(),
                    },
                    platform,
                    announce_purchase: false,
                })
                .ok();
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
                tui_reauth_and_update(client, store, account_id, cookie_path, account, tx).await?;
            }
            Err(e)
                if external_version_id.is_some()
                    && crate::commands::is_empty_song_list_error(&e) =>
            {
                let vid = external_version_id.unwrap();
                return Err(format!(
                    "version id {vid} is no longer available from the App Store"
                ));
            }
            Err(e) => return Err(e.to_string()),
        }
    }

    Err(last_error.map_or_else(
        || "failed to get download info after retries".into(),
        |e| format!("failed to get download info after retries: {e}"),
    ))
}

/// The TUI has no opt-in switch, so a terms block points at the CLI flag
/// instead of looking like an unexplained failure. Returns only the reason
/// without a "purchase failed:" prefix so each caller can supply its own context.
fn purchase_error_text(error: &ipatool_core::error::ClientError, platform: Platform) -> String {
    if error.is_terms_acceptance_required() {
        let command = if platform == Platform::IPhone {
            "ipatool purchase -b <bundle-id> --accept-terms".to_string()
        } else {
            format!(
                "ipatool purchase -b <bundle-id> -p {} --accept-terms",
                platform.as_str()
            )
        };
        format!(
            "App Store terms acceptance required; run `{command}` from the CLI, or accept the terms in the App Store"
        )
    } else {
        error.to_string()
    }
}

#[allow(clippy::too_many_arguments)]
async fn purchase_for_download(
    client: &Arc<Mutex<AppleClient>>,
    store: &AccountStore,
    account_id: &AccountId,
    cookie_path: &Path,
    app_id: i64,
    platform: Platform,
    account: &mut ipatool_core::model::Account,
    tx: &mpsc::UnboundedSender<Action>,
) -> Result<(), String> {
    let result = {
        let c = client.lock().await;
        ipatool_core::api::purchase::purchase_with_platform(&c, app_id, account, platform).await
    };
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.is_token_expired() => {
            tx.send(Action::StatusMessage(
                "Token expired, re-authenticating...".into(),
            ))
            .ok();
            tui_reauth_and_update(client, store, account_id, cookie_path, account, tx).await?;
            let retry = {
                let c = client.lock().await;
                let res = ipatool_core::api::purchase::purchase_with_platform(
                    &c, app_id, account, platform,
                )
                .await;
                if res.is_ok() {
                    c.save_cookies(cookie_path).ok();
                }
                res
            };
            match retry {
                Ok(()) => Ok(()),
                Err(e) => Err(format!(
                    "purchase failed after re-auth: {}",
                    purchase_error_text(&e, platform)
                )),
            }
        }
        Err(e) => Err(format!(
            "purchase failed: {}",
            purchase_error_text(&e, platform)
        )),
    }
}

#[cfg(test)]
mod tests {
    use ipatool_core::error::{ClientError, StoreError};
    use ipatool_core::model::Platform;

    use super::purchase_error_text;

    #[test]
    fn purchase_error_text_formats_terms_hint_per_platform() {
        let err = ClientError::Store(StoreError::TermsAcceptanceRequired);

        assert_eq!(
            purchase_error_text(&err, Platform::IPhone),
            "App Store terms acceptance required; run `ipatool purchase -b <bundle-id> --accept-terms` from the CLI, or accept the terms in the App Store"
        );
        assert_eq!(
            purchase_error_text(&err, Platform::MacOS),
            "App Store terms acceptance required; run `ipatool purchase -b <bundle-id> -p macos --accept-terms` from the CLI, or accept the terms in the App Store"
        );
    }

    #[test]
    fn purchase_error_text_returns_bare_reason_for_other_errors() {
        let err = ClientError::Store(StoreError::RateLimited);
        assert_eq!(
            purchase_error_text(&err, Platform::IPhone),
            "rate limited (HTTP 429)"
        );
    }
}
