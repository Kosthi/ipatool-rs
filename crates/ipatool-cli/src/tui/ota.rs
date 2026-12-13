use qrcode::{Color as QrModule, EcLevel, QrCode};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use ipatool_core::ota::{OtaEvent, OtaServer, OtaSessionInfo};

use super::{format_bytes, theme};

// Fixed xterm-256 black/white: 24-bit colour is dropped by GNU screen and pre-macOS 26
// Terminal.app, and the basic 16 colours follow the terminal theme.
const QR_DARK: Color = Color::Indexed(16);
const QR_LIGHT: Color = Color::Indexed(231);
const QUIET_ZONE: isize = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedQr {
    pub lines: Vec<String>,
    pub width: u16,
    pub height: u16,
}

impl RenderedQr {
    pub fn encode(data: &str) -> Result<Self, String> {
        let code = QrCode::with_error_correction_level(data.as_bytes(), EcLevel::L)
            .map_err(|e| format!("QR encode failed: {e}"))?;
        let n = code.width() as isize;
        let colors = code.to_colors();

        let is_dark = |x: isize, y: isize| -> bool {
            if x < 0 || y < 0 || x >= n || y >= n {
                false
            } else {
                colors[(y as usize) * (n as usize) + (x as usize)] == QrModule::Dark
            }
        };

        let min_coord = -QUIET_ZONE;
        let max_coord = n + QUIET_ZONE;
        let total_cols = (max_coord - min_coord) as usize;

        let mut lines = Vec::new();
        let mut y = min_coord;
        while y < max_coord {
            let mut row = String::with_capacity(total_cols * 3);
            for x in min_coord..max_coord {
                let top = is_dark(x, y);
                let bottom = if y + 1 < max_coord {
                    is_dark(x, y + 1)
                } else {
                    false
                };
                let ch = match (top, bottom) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                };
                row.push(ch);
            }
            lines.push(row);
            y += 2;
        }

        let height = lines.len() as u16;
        let width = total_cols as u16;
        Ok(Self {
            lines,
            width,
            height,
        })
    }

    /// Format QR code with ANSI xterm-256 black-on-white blocks for plain terminal output.
    pub fn to_ansi_string(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            out.push_str("  \x1b[38;5;16;48;5;231m");
            out.push_str(line);
            out.push_str("\x1b[0m\n");
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OtaUiStage {
    WaitingForScan,
    DeviceConnected,
    CaInstallPending,
    HttpsReady,
    ManifestFetched,
    Transferring {
        sent: u64,
        total: u64,
        bytes_per_sec: u64,
    },
    Completed {
        total: u64,
    },
}

#[derive(Debug)]
pub struct OtaUiState {
    pub server: OtaServer,
    pub qr: RenderedQr,
    pub stage: OtaUiStage,
    pub completed_count: usize,
    pub candidate_idx: usize,
}

impl OtaUiState {
    pub fn new(server: OtaServer) -> Result<Self, String> {
        let qr = RenderedQr::encode(&server.info().landing_url)?;
        Ok(Self {
            server,
            qr,
            stage: OtaUiStage::WaitingForScan,
            completed_count: 0,
            candidate_idx: 0,
        })
    }

    pub fn info(&self) -> &OtaSessionInfo {
        self.server.info()
    }

    pub fn active_landing_url(&self) -> String {
        let info = self.info();
        if let Some(cand) = info.candidates.get(self.candidate_idx) {
            info.landing_url_for_host(&cand.ip.to_string())
        } else {
            info.landing_url.clone()
        }
    }

    pub fn active_interface_name(&self) -> Option<&str> {
        let info = self.info();
        info.candidates
            .get(self.candidate_idx)
            .map(|c| c.interface.as_str())
            .or(info.interface.as_deref())
    }

    pub fn can_switch_interface(&self) -> bool {
        self.info().candidates.len() > 1
    }

    pub fn cycle_interface(&mut self) -> bool {
        let count = self.info().candidates.len();
        if count <= 1 {
            return false;
        }
        let next_idx = (self.candidate_idx + 1) % count;
        let next_url = {
            let info = self.info();
            info.landing_url_for_host(&info.candidates[next_idx].ip.to_string())
        };
        if let Ok(new_qr) = RenderedQr::encode(&next_url) {
            self.candidate_idx = next_idx;
            self.qr = new_qr;
            true
        } else {
            false
        }
    }

    pub fn apply_event(&mut self, event: OtaEvent) {
        match event {
            OtaEvent::LandingVisited => {
                if matches!(self.stage, OtaUiStage::WaitingForScan) {
                    self.stage = OtaUiStage::DeviceConnected;
                }
            }
            OtaEvent::CaDownloaded => {
                if !matches!(self.stage, OtaUiStage::Transferring { .. }) {
                    self.stage = OtaUiStage::CaInstallPending;
                }
            }
            OtaEvent::HttpsVerified => {
                if matches!(
                    self.stage,
                    OtaUiStage::WaitingForScan
                        | OtaUiStage::DeviceConnected
                        | OtaUiStage::CaInstallPending
                ) {
                    self.stage = OtaUiStage::HttpsReady;
                }
            }
            OtaEvent::ManifestRequested => {
                if !matches!(self.stage, OtaUiStage::Transferring { .. }) {
                    self.stage = OtaUiStage::ManifestFetched;
                }
            }
            OtaEvent::TransferStarted { total } => {
                self.stage = OtaUiStage::Transferring {
                    sent: 0,
                    total,
                    bytes_per_sec: 0,
                };
            }
            OtaEvent::TransferProgress {
                sent,
                total,
                bytes_per_sec,
            } => {
                if !matches!(self.stage, OtaUiStage::Completed { .. }) || sent < total {
                    self.stage = OtaUiStage::Transferring {
                        sent,
                        total,
                        bytes_per_sec,
                    };
                }
            }
            OtaEvent::TransferComplete { total } => {
                self.completed_count += 1;
                self.stage = OtaUiStage::Completed { total };
            }
        }
    }
}

pub fn render_ota_modal(f: &mut Frame, state: &OtaUiState) {
    let screen = f.area();
    let desired_w = (state.qr.width + 56)
        .max(76)
        .min(screen.width.saturating_sub(2));
    let desired_h = (state.qr.height + 6)
        .max(21)
        .min(screen.height.saturating_sub(2));

    let x = screen.x + screen.width.saturating_sub(desired_w) / 2;
    let y = screen.y + screen.height.saturating_sub(desired_h) / 2;
    let modal_area = Rect::new(x, y, desired_w, desired_h);

    f.render_widget(Clear, modal_area);
    render_ota_panel(f, state, modal_area, "Esc / q / i close");
}

pub fn render_ota_fullscreen(f: &mut Frame, state: &OtaUiState) {
    let screen = f.area();
    let bg = Block::default().style(theme::base());
    f.render_widget(bg, screen);

    let pad_w = screen.width.saturating_sub(4).min(96);
    let pad_h = screen
        .height
        .saturating_sub(2)
        .min((state.qr.height + 8).max(23));
    let x = screen.x + screen.width.saturating_sub(pad_w) / 2;
    let y = screen.y + screen.height.saturating_sub(pad_h) / 2;
    let card_area = Rect::new(x, y, pad_w, pad_h);

    render_ota_panel(f, state, card_area, "q / Esc / Ctrl+C quit");
}

pub fn render_ota_panel(f: &mut Frame, state: &OtaUiState, area: Rect, close_hint: &str) {
    let block = Block::default()
        .title(" Wireless OTA Install (itms-services) ")
        .title_style(theme::title())
        .borders(Borders::ALL)
        .border_style(theme::border_active())
        .style(theme::surface());

    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.width < 20 || inner.height < 6 {
        let url = state.active_landing_url();
        let fallback = Paragraph::new(url)
            .style(theme::surface())
            .alignment(Alignment::Center);
        f.render_widget(fallback, inner);
        return;
    }

    let can_show_qr = inner.width >= state.qr.width + 30 && inner.height > state.qr.height;

    if can_show_qr {
        let cols =
            Layout::horizontal([Constraint::Length(state.qr.width + 4), Constraint::Min(26)])
                .split(inner);

        render_qr_column(f, &state.qr, cols[0]);
        render_info_column(f, state, cols[1], close_hint);
    } else {
        render_info_column(f, state, inner, close_hint);
    }
}

fn render_qr_column(f: &mut Frame, qr: &RenderedQr, area: Rect) {
    let qr_style = Style::default().fg(QR_DARK).bg(QR_LIGHT);
    let total_v = qr.height + 2;
    let top_pad = area.height.saturating_sub(total_v) / 2;

    let mut lines: Vec<Line<'static>> = Vec::with_capacity((top_pad + total_v) as usize);
    for _ in 0..top_pad {
        lines.push(Line::from(""));
    }

    for row in &qr.lines {
        lines.push(Line::from(Span::styled(row.clone(), qr_style)));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Scan with iPhone Camera",
        theme::label(),
    )));

    let p = Paragraph::new(lines)
        .style(theme::surface())
        .alignment(Alignment::Center);
    f.render_widget(p, area);
}

fn render_info_column(f: &mut Frame, state: &OtaUiState, area: Rect, close_hint: &str) {
    let info = state.info();
    let meta = &info.metadata;

    let version_str = match &meta.build_version {
        Some(b) if b != &meta.bundle_version => format!("{} ({b})", meta.bundle_version),
        _ => meta.bundle_version.clone(),
    };

    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!(" {}", meta.display_name),
            theme::title(),
        )),
        Line::from(Span::styled(format!(" {}", meta.bundle_id), theme::label())),
        Line::from(""),
        kv_line(
            " Version",
            &format!("{version_str}  ·  {}", format_bytes(meta.file_size)),
        ),
    ];

    if let Some(ref email) = meta.apple_id {
        lines.push(kv_line(" Apple ID", email));
    } else if !meta.has_sinf {
        lines.push(kv_line(" Package", "Standard / Decrypted IPA"));
    }

    let mut url_spans = vec![
        Span::styled(" URL: ", theme::label()),
        Span::styled(
            state.active_landing_url(),
            Style::default()
                .fg(theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(iface) = state.active_interface_name() {
        url_spans.push(Span::styled(format!("  [{iface}]"), theme::label()));
    }
    lines.push(Line::from(url_spans));
    lines.push(Line::from(""));

    let (badge_text, badge_style) = stage_badge(&state.stage);
    lines.push(Line::from(Span::styled(
        format!(" {badge_text}"),
        badge_style,
    )));

    match state.stage {
        OtaUiStage::Transferring {
            sent,
            total,
            bytes_per_sec,
        } => {
            lines.push(Line::from(""));
            lines.push(progress_bar_line(
                sent,
                total,
                area.width.saturating_sub(4) as usize,
            ));
            let speed_str = if bytes_per_sec > 0 {
                format!("  ({}/s)", format_bytes(bytes_per_sec))
            } else {
                String::new()
            };
            lines.push(Line::from(Span::styled(
                format!(
                    " {} / {}{}",
                    format_bytes(sent),
                    format_bytes(total),
                    speed_str
                ),
                theme::value(),
            )));
        }
        OtaUiStage::Completed { total } => {
            lines.push(Line::from(""));
            lines.push(progress_bar_line(
                total,
                total,
                area.width.saturating_sub(4) as usize,
            ));
            let count_note = if state.completed_count > 1 {
                format!(" ({}x)", state.completed_count)
            } else {
                String::new()
            };
            lines.push(Line::from(Span::styled(
                format!(" Check iPhone Home Screen to watch install finish{count_note}."),
                theme::label(),
            )));
        }
        OtaUiStage::CaInstallPending => {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                " 1. Install downloaded profile in iOS Settings",
                theme::label(),
            )));
            lines.push(Line::from(Span::styled(
                " 2. Enable Settings > General > About > Certificate Trust",
                theme::label(),
            )));
            lines.push(Line::from(Span::styled(
                " 3. Return to Safari — install prompt opens automatically",
                theme::label(),
            )));
            lines.push(Line::from(Span::styled(
                format!(" CA SHA-256: {}", info.ca_fingerprint),
                theme::label(),
            )));
        }
        _ => {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                " First scan guides 1-time CA trust; next scans install in 1 tap.",
                theme::label(),
            )));
            lines.push(Line::from(Span::styled(
                format!(" CA SHA-256: {}", info.ca_fingerprint),
                theme::label(),
            )));
        }
    }

    let hint_line = if state.can_switch_interface() {
        format!(
            " {close_hint}  ·  n switch IP ({}/{})",
            state.candidate_idx + 1,
            info.candidates.len()
        )
    } else {
        format!(" {close_hint}")
    };
    lines.push(Line::from(""));
    lines.push(Line::from(vec![Span::styled(
        hint_line,
        Style::default()
            .fg(theme::FG_DIM)
            .add_modifier(Modifier::ITALIC),
    )]));

    let p = Paragraph::new(lines)
        .style(theme::surface())
        .wrap(Wrap { trim: false });
    f.render_widget(p, area);
}

fn kv_line(label: &str, val: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label}: "), theme::label()),
        Span::styled(val.to_string(), theme::value()),
    ])
}

fn stage_badge(stage: &OtaUiStage) -> (&'static str, Style) {
    match stage {
        OtaUiStage::WaitingForScan => (
            "● Waiting for iPhone Camera scan...",
            theme::warning_style(),
        ),
        OtaUiStage::DeviceConnected => (
            "● iPhone connected — checking HTTPS trust...",
            Style::default()
                .fg(theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        OtaUiStage::CaInstallPending => (
            "● CA certificate downloaded — awaiting trust in iOS Settings...",
            theme::warning_style(),
        ),
        OtaUiStage::HttpsReady => (
            "● HTTPS trusted — prompting iOS installer...",
            theme::success_style(),
        ),
        OtaUiStage::ManifestFetched => (
            "● iOS fetched manifest.plist — starting IPA stream...",
            theme::success_style(),
        ),
        OtaUiStage::Transferring { .. } => (
            "● Streaming IPA over LAN to iPhone...",
            theme::success_style().add_modifier(Modifier::BOLD),
        ),
        OtaUiStage::Completed { .. } => (
            "✓ IPA transfer complete! Installing on iPhone...",
            theme::success_style().add_modifier(Modifier::BOLD),
        ),
    }
}

fn progress_bar_line(sent: u64, total: u64, max_width: usize) -> Line<'static> {
    let ratio = if total > 0 {
        (sent as f64 / total as f64).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let pct = (ratio * 100.0).round() as u64;
    let bar_width = max_width.saturating_sub(8).clamp(10, 28);
    let filled = (ratio * bar_width as f64).round() as usize;
    let empty = bar_width.saturating_sub(filled);
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(empty));

    Line::from(vec![
        Span::styled(" ", theme::label()),
        Span::styled(bar, theme::progress_gauge()),
        Span::styled(format!(" {pct:>3}%"), theme::title()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_compact_half_block_qr_code() {
        let qr = RenderedQr::encode("http://192.168.1.23:8443/k9x2m4").unwrap();
        // Version 2 QR is 25x25 + 4 quiet zone = 29 cols wide, 15 half-block rows tall
        assert_eq!(qr.width, 29);
        assert_eq!(qr.height, 15);
        assert_eq!(qr.lines.len(), 15);
        // Quiet zone top row is half-white/half-white (' ')
        assert!(qr.lines[0].chars().all(|c| c == ' '));
        assert!(qr.to_ansi_string().starts_with("  \x1b[38;5;16;48;5;231m"));
    }

    #[tokio::test]
    async fn renders_ota_modal_and_fullscreen_across_terminal_sizes() {
        use ipatool_core::ota::OtaServerConfig;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use std::io::Write;
        use std::net::{IpAddr, Ipv4Addr};

        let dir = std::env::temp_dir().join(format!("ipatool_ota_ui_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ipa_path = dir.join("ui.ipa");

        {
            let file = std::fs::File::create(&ipa_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            let mut info = plist::Dictionary::new();
            info.insert(
                "CFBundleIdentifier".into(),
                plist::Value::String("com.test.ui".into()),
            );
            info.insert(
                "CFBundleShortVersionString".into(),
                plist::Value::String("1.0.0".into()),
            );
            info.insert(
                "CFBundleDisplayName".into(),
                plist::Value::String("UI Test".into()),
            );
            let mut buf = Vec::new();
            plist::to_writer_binary(&mut buf, &info).unwrap();
            zip.start_file("Payload/Ui.app/Info.plist", opts).unwrap();
            zip.write_all(&buf).unwrap();
            zip.finish().unwrap();
        }

        let mut cfg = OtaServerConfig::new(ipa_path, dir.join("ca"));
        cfg.host = Some("127.0.0.1".into());
        cfg.bind_ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cfg.port = Some(0);

        let (server, _rx) = OtaServer::start(cfg).await.unwrap();
        let mut state = OtaUiState::new(server).unwrap();

        // The CA fingerprint stays visible while the user compares it in iOS Settings.
        state.apply_event(OtaEvent::CaDownloaded);
        let mut ca_term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        ca_term.draw(|f| render_ota_fullscreen(f, &state)).unwrap();
        let screen: String = ca_term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("CA SHA-256:"));

        state.apply_event(OtaEvent::TransferProgress {
            sent: 512,
            total: 1024,
            bytes_per_sec: 2048,
        });

        // Standard terminal size
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| render_ota_fullscreen(f, &state)).unwrap();
        term.draw(|f| render_ota_modal(f, &state)).unwrap();

        // Compact terminal size fallback
        let mut small_term = Terminal::new(TestBackend::new(36, 10)).unwrap();
        small_term.draw(|f| render_ota_modal(f, &state)).unwrap();

        state.server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
