use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, Wrap};

use ipatool_core::api::purchases::PurchasedApp;

use crate::tui::app::{App_, InputMode};
use crate::tui::theme;

pub fn render(f: &mut Frame, app: &mut App_, area: Rect) {
    let bg = Block::default().style(theme::base());
    f.render_widget(bg, area);

    if app.account.is_none() {
        let lines = vec![
            Line::from(""),
            Line::from(""),
            Line::from(Span::styled("  Purchased Library", theme::title())),
            Line::from(""),
            Line::from(Span::styled(
                "  Log in on the Account tab to browse and download your purchased & delisted apps.",
                theme::label(),
            )),
        ];
        f.render_widget(Paragraph::new(lines), area);
        return;
    }

    let chunks = Layout::vertical([Constraint::Length(2), Constraint::Min(5)]).split(area);

    render_filter_bar(f, app, chunks[0]);
    render_content(f, app, chunks[1]);
}

fn render_filter_bar(f: &mut Frame, app: &App_, area: Rect) {
    let is_active = app.input_mode == InputMode::LibraryFilterInput;
    let filter_badge = match app.library_platform_filter {
        Some(p) => format!("[Filter: {}]", p.display_name()),
        None => "[Filter: All]".to_string(),
    };
    let target_badge = match app.library_target_platform {
        Some(p) => format!("[Target: {}]", p.display_name()),
        None => "[Target: Auto]".to_string(),
    };
    let prefix_width = 2 + filter_badge.len() + 1 + target_badge.len() + 2;

    let accent_bold = Style::default()
        .fg(theme::ACCENT)
        .add_modifier(Modifier::BOLD);

    let input_text = app.library_filter_input.value();
    let display = if input_text.is_empty() && !is_active {
        Line::from(vec![
            Span::styled("  ", theme::label()),
            Span::styled(filter_badge, accent_bold),
            Span::styled(" ", theme::label()),
            Span::styled(target_badge, theme::value()),
            Span::styled(
                "  Filter purchased apps... (/ filter, f list filter, p target platform, r refresh)",
                theme::input_placeholder(),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled("  ", theme::label()),
            Span::styled(filter_badge, accent_bold),
            Span::styled(" ", theme::label()),
            Span::styled(target_badge, theme::value()),
            Span::styled("  ", theme::label()),
            Span::styled(input_text, theme::input_active()),
        ])
    };

    let border_style = if is_active {
        theme::border_active()
    } else {
        theme::border_dim()
    };

    let input = Paragraph::new(display).block(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(border_style),
    );
    f.render_widget(input, area);

    if is_active {
        let cx = (area.x + prefix_width as u16 + app.library_filter_input.visual_cursor() as u16)
            .min(area.x + area.width.saturating_sub(1));
        f.set_cursor_position((cx, area.y));
    }
}

fn render_content(f: &mut Frame, app: &mut App_, area: Rect) {
    if app.library_is_loading && app.library_apps.is_empty() {
        let lines = vec![
            Line::from(""),
            Line::from(""),
            Line::from(Span::styled(
                "  Loading purchased apps from App Store (including delisted apps)...",
                theme::warning_style(),
            )),
        ];
        f.render_widget(Paragraph::new(lines).alignment(Alignment::Left), area);
        return;
    }

    if let Some(ref err) = app.library_error
        && app.library_apps.is_empty()
    {
        let lines = vec![
            Line::from(""),
            Line::from(""),
            Line::from(Span::styled(
                format!("  Failed to load purchased apps: {err}"),
                theme::error_style(),
            )),
            Line::from(""),
            Line::from(Span::styled("  Press r to retry.", theme::label())),
        ];
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
        return;
    }

    if !app.library_has_loaded {
        let lines = vec![
            Line::from(""),
            Line::from(""),
            Line::from(Span::styled("  Purchased Library", theme::title())),
            Line::from(""),
            Line::from(Span::styled(
                "  Press r to load apps owned by your Apple ID (including delisted apps).",
                theme::label(),
            )),
        ];
        f.render_widget(Paragraph::new(lines), area);
        return;
    }

    if app.library_apps.is_empty() {
        let lines = vec![
            Line::from(""),
            Line::from(""),
            Line::from(Span::styled(
                "  No purchased apps found on this Apple ID.",
                theme::label(),
            )),
            Line::from(Span::styled("  Press r to refresh.", theme::label())),
        ];
        f.render_widget(Paragraph::new(lines), area);
        return;
    }

    let filtered = app.filtered_library_indices();
    if filtered.is_empty() {
        let lines = vec![
            Line::from(""),
            Line::from(""),
            Line::from(Span::styled(
                "  No purchased apps match the current filter (press / or f to adjust).",
                theme::label(),
            )),
        ];
        f.render_widget(Paragraph::new(lines), area);
        return;
    }

    let chunks =
        Layout::horizontal([Constraint::Percentage(60), Constraint::Percentage(40)]).split(area);

    render_table(f, app, &filtered, chunks[0]);
    render_detail(f, app, &filtered, chunks[1]);
}

fn render_table(f: &mut Frame, app: &mut App_, filtered: &[usize], area: Rect) {
    let header = Row::new(vec![
        Cell::from(format!(
            "  Name ({}/{})",
            filtered.len(),
            app.library_apps.len()
        )),
        Cell::from("Bundle ID"),
        Cell::from("Ver"),
        Cell::from("Platforms"),
    ])
    .style(theme::table_header())
    .height(1);

    let rows: Vec<Row> = filtered
        .iter()
        .map(|&idx| {
            let a = &app.library_apps[idx];
            Row::new(vec![
                Cell::from(format!("  {}", a.name)),
                Cell::from(a.bundle_id.clone()),
                Cell::from(a.version.clone().unwrap_or_default()),
                Cell::from(format_platforms_short(a)),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(34),
            Constraint::Percentage(34),
            Constraint::Percentage(12),
            Constraint::Percentage(20),
        ],
    )
    .header(header)
    .row_highlight_style(theme::table_selected())
    .highlight_symbol(" > ");

    f.render_stateful_widget(table, area, &mut app.library_table_state);
}

fn render_detail(f: &mut Frame, app: &App_, filtered: &[usize], area: Rect) {
    let block = Block::default()
        .borders(Borders::LEFT)
        .border_style(theme::border_dim());

    let selected = app
        .library_table_state
        .selected()
        .and_then(|sel| filtered.get(sel))
        .and_then(|&idx| app.library_apps.get(idx));
    let Some(selected) = selected else {
        let p = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled("  Select a purchased app", theme::label())),
        ])
        .block(block);
        f.render_widget(p, area);
        return;
    };

    let target_plat = app.effective_library_platform(selected);
    let target_mode = if app.library_target_platform.is_some() {
        "Manual"
    } else {
        "Auto"
    };
    let target_info = format!(
        "{} (.{}) [{target_mode}]",
        target_plat.display_name(),
        target_plat.package_extension()
    );
    let owned_platforms = if selected.platforms.is_empty() {
        "Unspecified (legacy / tvOS)".to_string()
    } else {
        selected
            .platforms
            .iter()
            .map(|p| p.display_name())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let app_id_str = selected.id.to_string();
    let purchased_on = selected
        .purchase_date
        .as_deref()
        .map(|d| d.get(..10).unwrap_or(d))
        .unwrap_or("—");

    let accent = Style::default()
        .fg(theme::ACCENT)
        .add_modifier(Modifier::BOLD);

    let mut action_spans = vec![
        Span::styled("  d", accent),
        Span::styled(
            format!(" download .{}  ", target_plat.package_extension()),
            theme::label(),
        ),
        Span::styled("v", accent),
        Span::styled(" versions  ", theme::label()),
    ];
    if target_plat.supports_ios_ota_install() {
        action_spans.push(Span::styled("i", accent));
        action_spans.push(Span::styled(" install  ", theme::label()));
    }
    action_spans.push(Span::styled("p", accent));
    action_spans.push(Span::styled(" target  ", theme::label()));
    action_spans.push(Span::styled("f", accent));
    action_spans.push(Span::styled(" filter  ", theme::label()));
    action_spans.push(Span::styled("r", accent));
    action_spans.push(Span::styled(" refresh", theme::label()));

    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(format!("  {}", selected.name), theme::title())),
        Line::from(Span::styled(
            "  Owned in Apple ID Library",
            theme::success_style(),
        )),
        Line::from(""),
        detail_line("  Target", &target_info),
        detail_line("  Owned On", &owned_platforms),
        detail_line("  Bundle", &selected.bundle_id),
        detail_line("  Version", selected.version.as_deref().unwrap_or("—")),
        detail_line("  App ID", &app_id_str),
        detail_line("  Purchased", purchased_on),
        Line::from(""),
        Line::from(action_spans),
    ];

    let p = Paragraph::new(lines).block(block).wrap(Wrap { trim: true });
    f.render_widget(p, area);
}

fn format_platforms_short(app: &PurchasedApp) -> String {
    if app.platforms.is_empty() {
        return "—".to_string();
    }
    app.platforms
        .iter()
        .map(|p| p.display_name())
        .collect::<Vec<_>>()
        .join("/")
}

fn detail_line<'a>(label: &'a str, value: &'a str) -> Line<'a> {
    Line::from(vec![
        Span::styled(format!("{label}: "), theme::label()),
        Span::styled(value, theme::value()),
    ])
}
