use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, List, ListItem, Paragraph};

use crate::tui::app::{App_, DownloadStage};
use crate::tui::format_bytes;
use crate::tui::theme;

pub fn render(f: &mut Frame, app: &mut App_, area: Rect) {
    let bg = Block::default().style(theme::base());
    f.render_widget(bg, area);

    if app.downloads.is_empty() {
        let text = vec![
            Line::from(""),
            Line::from(""),
            Line::from(Span::styled("  Downloads", theme::title())),
            Line::from(""),
            Line::from(Span::styled("  No active downloads.", theme::label())),
            Line::from(Span::styled(
                "  Search for an app and press d to download, v for older versions, or i to install.",
                theme::label(),
            )),
        ];
        f.render_widget(Paragraph::new(text), area);
        return;
    }

    let items: Vec<ListItem> = app
        .downloads
        .iter()
        .map(|dl| {
            let available_width = area.width.saturating_sub(4) as usize;
            let platform_tag = match dl.version_label.as_deref() {
                Some(ver) => format!("[{} · {ver}]", dl.platform.display_name()),
                None => format!("[{}]", dl.platform.display_name()),
            };
            let account_tag = format!("[{}]", dl.account_label);
            let account_style = Style::default()
                .fg(theme::ACCENT)
                .add_modifier(Modifier::BOLD);

            match dl.stage {
                DownloadStage::Downloading | DownloadStage::Retrying if dl.total > 0 => {
                    let ratio = (dl.progress as f64 / dl.total as f64).clamp(0.0, 1.0);
                    let pct = (ratio * 100.0) as u64;

                    let bar_width = 20usize.min(available_width / 3);
                    let filled = (ratio * bar_width as f64) as usize;
                    let empty = bar_width.saturating_sub(filled);
                    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(empty));

                    let auto_hint = if dl.auto_install {
                        "  [OTA queued]"
                    } else {
                        ""
                    };
                    let header = Line::from(vec![
                        Span::styled(format!("  {} ", dl.app_name), theme::value()),
                        Span::styled(platform_tag, theme::label()),
                        Span::styled(" ", theme::label()),
                        Span::styled(account_tag, account_style),
                        Span::styled("  ", theme::label()),
                        Span::styled(bar, theme::progress_gauge()),
                        Span::styled(
                            format!(
                                "  {} / {} ({}%){}",
                                format_bytes(dl.progress),
                                format_bytes(dl.total),
                                pct,
                                auto_hint
                            ),
                            theme::label(),
                        ),
                    ]);

                    if dl.stage == DownloadStage::Retrying
                        && let Some(ref retry_msg) = dl.retry_status
                    {
                        ListItem::new(vec![
                            header,
                            Line::from(Span::styled(
                                format!("    {retry_msg}"),
                                theme::warning_style(),
                            )),
                        ])
                    } else {
                        ListItem::new(header)
                    }
                }
                DownloadStage::Decrypting if dl.decrypt_total > 0 => {
                    let ratio =
                        (dl.decrypt_progress as f64 / dl.decrypt_total as f64).clamp(0.0, 1.0);
                    let pct = (ratio * 100.0) as u64;

                    let bar_width = 20usize.min(available_width / 3);
                    let filled = (ratio * bar_width as f64) as usize;
                    let empty = bar_width.saturating_sub(filled);
                    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(empty));

                    let header = Line::from(vec![
                        Span::styled(format!("  {} ", dl.app_name), theme::value()),
                        Span::styled(platform_tag, theme::label()),
                        Span::styled("  Decrypting ", theme::warning_style()),
                        Span::styled(bar, theme::progress_gauge()),
                        Span::styled(
                            format!(
                                "  {} / {} ({}%)",
                                format_bytes(dl.decrypt_progress),
                                format_bytes(dl.decrypt_total),
                                pct,
                            ),
                            theme::label(),
                        ),
                    ]);
                    ListItem::new(header)
                }
                DownloadStage::Failed | DownloadStage::Cancelled => {
                    let is_failed = dl.stage == DownloadStage::Failed;
                    let stage_style = if is_failed {
                        theme::error_style()
                    } else {
                        theme::warning_style()
                    };
                    let saved_progress = if dl.total > 0 {
                        let pct =
                            ((dl.progress as f64 / dl.total as f64).clamp(0.0, 1.0) * 100.0) as u64;
                        format!(
                            "  ({} / {}, {pct}% saved)",
                            format_bytes(dl.progress),
                            format_bytes(dl.total)
                        )
                    } else if dl.progress > 0 {
                        format!("  ({} saved)", format_bytes(dl.progress))
                    } else {
                        String::new()
                    };

                    let header = Line::from(vec![
                        Span::styled(format!("  {} ", dl.app_name), theme::value()),
                        Span::styled(platform_tag, theme::label()),
                        Span::styled(" ", theme::label()),
                        Span::styled(account_tag, account_style),
                        Span::styled(" — ", theme::label()),
                        Span::styled(dl.stage.to_string(), stage_style),
                        Span::styled(saved_progress, theme::label()),
                        Span::styled("  [press r to resume, x to remove]", theme::label()),
                    ]);

                    if let Some(ref err) = dl.error {
                        ListItem::new(vec![
                            header,
                            Line::from(Span::styled(format!("    {err}"), theme::error_style())),
                        ])
                    } else {
                        ListItem::new(header)
                    }
                }
                _ => {
                    let status_style = match dl.stage {
                        DownloadStage::Complete => theme::success_style(),
                        DownloadStage::Downloading
                        | DownloadStage::Retrying
                        | DownloadStage::Purchasing
                        | DownloadStage::Patching
                        | DownloadStage::Decrypting => theme::warning_style(),
                        DownloadStage::Queued
                        | DownloadStage::Cancelled
                        | DownloadStage::Failed => theme::label(),
                    };

                    let mut spans = vec![
                        Span::styled(format!("  {} ", dl.app_name), theme::value()),
                        Span::styled(platform_tag, theme::label()),
                        Span::styled(" ", theme::label()),
                        Span::styled(account_tag, account_style),
                        Span::styled(" — ", theme::label()),
                        Span::styled(dl.stage.to_string(), status_style),
                    ];
                    if dl.stage == DownloadStage::Complete {
                        let is_pkg = dl
                            .output_path
                            .as_ref()
                            .and_then(|p| p.extension())
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case("pkg"));
                        if dl.platform.supports_ios_ota_install() && !is_pkg {
                            spans.push(Span::styled(
                                "  (press i to wireless install)",
                                theme::label(),
                            ));
                        } else if let Some(ref p) = dl.output_path {
                            spans.push(Span::styled(
                                format!("  (saved: {})", p.display()),
                                theme::label(),
                            ));
                        }
                    } else if dl.stage == DownloadStage::Retrying
                        && let Some(ref retry_msg) = dl.retry_status
                    {
                        spans.push(Span::styled(
                            format!("  ({retry_msg})"),
                            theme::warning_style(),
                        ));
                    } else if dl.auto_install
                        && matches!(
                            dl.stage,
                            DownloadStage::Queued
                                | DownloadStage::Purchasing
                                | DownloadStage::Patching
                                | DownloadStage::Decrypting
                        )
                    {
                        spans.push(Span::styled("  [OTA queued]", theme::label()));
                    }
                    let line = Line::from(spans);
                    ListItem::new(line)
                }
            }
        })
        .collect();

    let list = List::new(items)
        .highlight_style(theme::table_selected())
        .highlight_symbol(" ");

    f.render_stateful_widget(list, area, &mut app.download_list_state);
}
