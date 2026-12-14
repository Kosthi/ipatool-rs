use std::io::{self, IsTerminal};
use std::path::PathBuf;

use anyhow::{Context, Result};
use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use serde::Serialize;
use tokio::sync::mpsc::UnboundedReceiver;

use ipatool_core::ipa::info::IpaMetadata;
use ipatool_core::ota::{OtaEvent, OtaServer, OtaServerConfig};

use crate::output::{self, OutputFormat};
use crate::tui::event::{Event, EventHandler};
use crate::tui::ota::{OtaUiState, render_ota_fullscreen};

#[derive(Serialize)]
struct InstallJsonOutput<'a> {
    app: &'a IpaMetadata,
    host: &'a str,
    port: u16,
    landing_url: &'a str,
    ca_cert_url: &'a str,
    manifest_url: &'a str,
    ipa_url: &'a str,
    itms_url: &'a str,
    ca_fingerprint: &'a str,
}

pub async fn install(
    ipa: PathBuf,
    host: Option<String>,
    port: Option<u16>,
    once: bool,
    non_interactive: bool,
    format: OutputFormat,
) -> Result<()> {
    if !ipa.is_file() {
        anyhow::bail!("IPA file not found: {}", ipa.display());
    }
    if ipa
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pkg"))
    {
        anyhow::bail!(
            "macOS .pkg installer packages cannot be installed via iOS wireless OTA (itms-services://): {}",
            ipa.display()
        );
    }

    let ca_dir = crate::data_dir().join("ota");
    let mut cfg = OtaServerConfig::new(ipa.clone(), ca_dir);
    cfg.host = host;
    cfg.port = port;

    let (server, event_rx) = OtaServer::start(cfg)
        .await
        .with_context(|| format!("failed to start OTA server for {}", ipa.display()))?;

    let state = OtaUiState::new(server).map_err(|e| anyhow::anyhow!(e))?;

    let use_tui = !non_interactive
        && matches!(format, OutputFormat::Text)
        && io::stdout().is_terminal()
        && io::stdin().is_terminal();

    if use_tui {
        run_interactive_tui(state, event_rx, once).await
    } else {
        run_headless(state, event_rx, once, format).await
    }
}

async fn run_interactive_tui(
    mut state: OtaUiState,
    mut event_rx: UnboundedReceiver<OtaEvent>,
    once: bool,
) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    if let Err(e) = execute!(stdout, EnterAlternateScreen) {
        let _ = disable_raw_mode();
        return Err(e.into());
    }
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = match Terminal::new(backend) {
        Ok(t) => t,
        Err(e) => {
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen);
            return Err(e.into());
        }
    };

    let loop_res = run_tui_loop(&mut terminal, &mut state, &mut event_rx, once).await;

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();

    let completed = state.completed_count;
    let app_name = state.info().metadata.display_name.clone();
    stop_server(&state.server).await;

    loop_res?;

    if completed > 0 {
        eprintln!("OTA transfer completed for {app_name}.");
    }
    Ok(())
}

async fn run_tui_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    state: &mut OtaUiState,
    event_rx: &mut UnboundedReceiver<OtaEvent>,
    once: bool,
) -> Result<()> {
    let mut events = EventHandler::new();
    let mut needs_redraw = true;

    loop {
        if needs_redraw {
            terminal.draw(|f| render_ota_fullscreen(f, state))?;
            needs_redraw = false;
        }

        tokio::select! {
            ev = events.next() => {
                match ev? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        let is_ctrl_c = key.modifiers.contains(KeyModifiers::CONTROL)
                            && key.code == KeyCode::Char('c');
                        if is_ctrl_c || matches!(key.code, KeyCode::Char('q') | KeyCode::Esc) {
                            break;
                        }
                        if key.code == KeyCode::Char('n') && state.cycle_interface() {
                            needs_redraw = true;
                        }
                    }
                    Event::Resize(_, _) | Event::Render => {
                        needs_redraw = true;
                    }
                    _ => {}
                }
            }
            maybe_ota = event_rx.recv() => {
                let Some(ota_ev) = maybe_ota else {
                    break;
                };
                let is_complete = matches!(ota_ev, OtaEvent::TransferComplete { .. });
                state.apply_event(ota_ev);
                needs_redraw = true;
                if once && is_complete {
                    break;
                }
            }
        }
    }

    Ok(())
}

async fn run_headless(
    mut state: OtaUiState,
    mut event_rx: UnboundedReceiver<OtaEvent>,
    once: bool,
    format: OutputFormat,
) -> Result<()> {
    {
        let info = state.info();
        match format {
            OutputFormat::Json => {
                output::print_json(&InstallJsonOutput {
                    app: &info.metadata,
                    host: &info.host,
                    port: info.port,
                    landing_url: &info.landing_url,
                    ca_cert_url: &info.ca_cert_url,
                    manifest_url: &info.manifest_url,
                    ipa_url: &info.ipa_url,
                    itms_url: &info.itms_url,
                    ca_fingerprint: &info.ca_fingerprint,
                });
            }
            OutputFormat::Text => {
                eprintln!(
                    "OTA Server ready for {} ({} v{})",
                    info.metadata.display_name,
                    info.metadata.bundle_id,
                    info.metadata.bundle_version
                );
                eprintln!();
                eprint!("{}", state.qr.to_ansi_string());
                eprintln!();
                eprintln!("  Scan URL:    {}", info.landing_url);
                eprintln!("  CA Cert:     {}", info.ca_cert_url);
                eprintln!("  CA SHA-256:  {}", info.ca_fingerprint);
                eprintln!("  Manifest:    {}", info.manifest_url);
                eprintln!();
                eprintln!("Scan the QR code with iPhone Camera (press Ctrl+C to stop)...");
            }
        }
    }

    let mut last_logged_pct: Option<u64> = None;

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            maybe_ev = event_rx.recv() => {
                let Some(ev) = maybe_ev else {
                    break;
                };
                match &ev {
                    OtaEvent::LandingVisited => {
                        eprintln!("[OTA] Device opened install page");
                    }
                    OtaEvent::CaDownloaded => {
                        eprintln!("[OTA] Root CA certificate downloaded — trust it in iOS Settings");
                    }
                    OtaEvent::HttpsVerified => {
                        eprintln!("[OTA] HTTPS certificate verified by device");
                    }
                    OtaEvent::ManifestRequested => {
                        eprintln!("[OTA] Device requested manifest.plist");
                    }
                    OtaEvent::TransferStarted { .. } => {
                        last_logged_pct = None;
                        eprintln!("[OTA] Starting IPA transfer...");
                    }
                    OtaEvent::TransferProgress { sent, total, .. } if *total > 0 => {
                        let pct = (*sent * 100) / *total;
                        let bucket = (pct / 10) * 10;
                        if last_logged_pct != Some(bucket) {
                            last_logged_pct = Some(bucket);
                            eprintln!("[OTA] Transferring IPA: {pct}%");
                        }
                    }
                    OtaEvent::TransferComplete { .. } => {
                        eprintln!("[OTA] IPA transfer complete! Check iPhone Home Screen.");
                        if once {
                            break;
                        }
                    }
                    _ => {}
                }
                state.apply_event(ev);
            }
        }
    }

    stop_server(&state.server).await;
    Ok(())
}

/// Stops the OTA server and waits until the device has received what is still in flight
/// (bounded by the server's shutdown timeout). Ctrl+C quits right away.
pub(crate) async fn stop_server(server: &OtaServer) {
    server.shutdown();
    eprintln!(
        "Stopping OTA server; waiting for the device to finish receiving data (Ctrl+C to quit now)..."
    );
    tokio::select! {
        _ = server.stopped() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
