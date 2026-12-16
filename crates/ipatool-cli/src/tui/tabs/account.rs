use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Wrap};

use crate::tui::app::{App_, InputMode};
use crate::tui::theme;

const WIDE_SPLIT_WIDTH: u16 = 76;

pub fn render(f: &mut Frame, app: &mut App_, area: Rect) {
    let bg = Block::default().style(theme::base());
    f.render_widget(bg, area);

    if app.accounts.is_empty() || app.showing_login_form {
        render_login_form(f, app, area);
    } else {
        app.fix_account_selection();
        render_saved_accounts(f, app, area);
    }
}

fn render_saved_accounts(f: &mut Frame, app: &mut App_, area: Rect) {
    if area.width >= WIDE_SPLIT_WIDTH {
        let chunks = Layout::horizontal([Constraint::Percentage(46), Constraint::Percentage(54)])
            .split(area);
        render_account_list(f, app, chunks[0]);
        render_account_detail(f, app, chunks[1], Borders::LEFT);
    } else {
        let max_list_h = area.height.saturating_sub(8).max(3);
        let desired_list_h = (app.accounts.len() as u16).saturating_add(2);
        let list_h = desired_list_h.clamp(3.min(area.height), max_list_h.min(area.height));
        let chunks = Layout::vertical([Constraint::Length(list_h), Constraint::Min(1)]).split(area);
        render_account_list(f, app, chunks[0]);
        render_account_detail(f, app, chunks[1], Borders::TOP);
    }
}

fn render_account_list(f: &mut Frame, app: &mut App_, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let header_h = if area.height >= 4 { 2 } else { 1 };
    let chunks = Layout::vertical([Constraint::Length(header_h), Constraint::Min(1)]).split(area);

    let title_lines = if header_h == 2 {
        vec![
            Line::from(""),
            Line::from(Span::styled(
                format!("  Accounts ({})", app.accounts.len()),
                theme::title(),
            )),
        ]
    } else {
        vec![Line::from(Span::styled(
            format!("  Accounts ({})", app.accounts.len()),
            theme::title(),
        ))]
    };
    f.render_widget(Paragraph::new(title_lines), chunks[0]);

    let items: Vec<ListItem> = app
        .accounts
        .iter()
        .map(|summary| {
            let is_active = app.account_id.as_ref() == Some(&summary.id);
            let marker = if is_active {
                Span::styled("* ", theme::success_style().add_modifier(Modifier::BOLD))
            } else {
                Span::styled("  ", theme::label())
            };
            let cc = summary.country_code.as_deref().unwrap_or("--");
            let cc_badge = Span::styled(
                format!("[{cc}] "),
                Style::default()
                    .fg(theme::ACCENT)
                    .add_modifier(Modifier::BOLD),
            );

            let mut spans = vec![marker, cc_badge];
            if let Some(ref alias) = summary.alias {
                spans.push(Span::styled(
                    format!("{alias}  "),
                    Style::default()
                        .fg(theme::FG_BRIGHT)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            spans.push(Span::styled(summary.email.clone(), theme::value()));
            ListItem::new(Line::from(spans))
        })
        .collect();

    let list = List::new(items)
        .highlight_style(theme::table_selected())
        .highlight_symbol(" > ");

    f.render_stateful_widget(list, chunks[1], &mut app.account_list_state);
}

fn render_account_detail(f: &mut Frame, app: &App_, area: Rect, border: Borders) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let block = Block::default()
        .borders(border)
        .border_style(theme::border_dim());

    let Some(summary) = app.selected_account_summary() else {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  Select an account",
                theme::label(),
            )))
            .block(block),
            area,
        );
        return;
    };

    let is_active = app.account_id.as_ref() == Some(&summary.id);

    let status_line = if is_active {
        Line::from(Span::styled(
            "  * Active Session",
            theme::success_style().add_modifier(Modifier::BOLD),
        ))
    } else {
        Line::from(Span::styled(
            "  Saved Account (press Enter to switch)",
            theme::label(),
        ))
    };

    let region = match summary.country_code.as_deref() {
        Some(cc) if !summary.store_front.trim().is_empty() => {
            format!("{cc} ({})", summary.store_front)
        }
        Some(cc) => cc.to_string(),
        None if !summary.store_front.trim().is_empty() => summary.store_front.clone(),
        None => "—".to_string(),
    };
    let name_val = if summary.name.trim().is_empty() {
        "—"
    } else {
        summary.name.as_str()
    };
    let dsid_val = if summary.directory_services_id.trim().is_empty() {
        summary.id.as_str()
    } else {
        summary.directory_services_id.as_str()
    };

    let active_downloads = app
        .downloads
        .iter()
        .filter(|d| d.account_id == summary.id && d.stage.is_active())
        .count();

    let accent = Style::default()
        .fg(theme::ACCENT)
        .add_modifier(Modifier::BOLD);

    const ALIAS_EDIT_PREFIX: &str = "Alias: [";

    let editing_alias = app.input_mode == InputMode::EditAccountAlias
        && app.alias_edit_target.as_ref() == Some(&summary.id);
    let alias_line = if editing_alias {
        Line::from(vec![
            Span::styled("Alias: ", theme::border_active()),
            Span::styled(
                format!("[{}]", app.alias_edit_input.value()),
                theme::input_active(),
            ),
            Span::styled("  (Enter save · empty clear · Esc cancel)", theme::label()),
        ])
    } else {
        detail_line("  Alias", summary.alias.as_deref().unwrap_or("—"))
    };

    let mut lines = vec![
        Line::from(""),
        status_line,
        Line::from(""),
        alias_line,
        detail_line("  Email", &summary.email),
        detail_line("  Name", name_val),
        detail_line("  Region", &region),
        detail_line("  DSID", dsid_val),
        detail_line("  Pod", summary.pod.as_deref().unwrap_or("—")),
        detail_line("  Store", &summary.credential_store),
    ];

    if active_downloads > 0 {
        lines.push(Line::from(Span::styled(
            format!("  Active Downloads: {active_downloads} running"),
            theme::warning_style(),
        )));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("  Enter", accent),
        Span::styled(" switch  ", theme::label()),
        Span::styled("e", accent),
        Span::styled(" alias  ", theme::label()),
        Span::styled("a/l", accent),
        Span::styled(" add account  ", theme::label()),
        Span::styled("r", accent),
        Span::styled(" revoke  ", theme::label()),
        Span::styled("j/k", accent),
        Span::styled(" navigate", theme::label()),
    ]));

    let inner = block.inner(area);
    let paragraph = Paragraph::new(lines).block(block).wrap(Wrap { trim: true });
    f.render_widget(paragraph, area);

    if editing_alias && inner.width > 0 {
        let right = inner.x.saturating_add(inner.width);
        let bottom = inner.y.saturating_add(inner.height);
        let buf = f.buffer_mut();
        let alias_y = (inner.y..bottom).find(|&y| {
            ALIAS_EDIT_PREFIX.bytes().enumerate().all(|(i, b)| {
                let x = inner.x.saturating_add(i as u16);
                x < right
                    && buf
                        .cell((x, y))
                        .is_some_and(|c| c.symbol().as_bytes() == [b])
            })
        });
        if let Some(cy) = alias_y {
            let cx = inner
                .x
                .saturating_add(ALIAS_EDIT_PREFIX.len() as u16)
                .saturating_add(app.alias_edit_input.visual_cursor() as u16)
                .min(right.saturating_sub(1));
            f.set_cursor_position((cx, cy));
        }
    }
}

fn render_login_form(f: &mut Frame, app: &App_, area: Rect) {
    let email_active = app.input_mode == InputMode::LoginEmail;
    let pass_active = app.input_mode == InputMode::LoginPassword;
    let auth_code_active = app.input_mode == InputMode::LoginAuthCode;
    let has_saved_accounts = !app.accounts.is_empty();

    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .split(area);

    let title_line = if has_saved_accounts {
        Line::from(vec![
            Span::styled("  Add / Sign In Account", theme::title()),
            Span::styled("  (Esc: back to account list)", theme::label()),
        ])
    } else {
        Line::from(Span::styled("  Login", theme::title()))
    };
    f.render_widget(Paragraph::new(title_line), chunks[0]);

    let email_label_style = if email_active {
        theme::border_active()
    } else {
        theme::label()
    };
    f.render_widget(
        Paragraph::new(Span::styled("  Email", email_label_style)),
        chunks[1],
    );

    let email_text = if app.login_email.value().is_empty() && !email_active {
        Line::from(Span::styled("  your@email.com", theme::input_placeholder()))
    } else {
        Line::from(Span::styled(
            format!("  {}", app.login_email.value()),
            theme::input_active(),
        ))
    };
    let email_border = if email_active {
        theme::border_active()
    } else {
        theme::border_dim()
    };
    let email = Paragraph::new(email_text).block(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(email_border),
    );
    f.render_widget(email, chunks[2]);

    if email_active {
        let cx = chunks[2].x + app.login_email.visual_cursor() as u16 + 3;
        let cy = chunks[2].y;
        f.set_cursor_position((cx, cy));
    }

    let pass_label_style = if pass_active {
        theme::border_active()
    } else {
        theme::label()
    };
    f.render_widget(
        Paragraph::new(Span::styled("  Password", pass_label_style)),
        chunks[3],
    );

    let char_count = app.login_password.chars().count();
    let masked: String = if app.login_password.is_empty() && !pass_active {
        String::new()
    } else {
        "*".repeat(char_count)
    };
    let pass_display = if masked.is_empty() && !pass_active {
        Line::from(Span::styled("  ••••••••", theme::input_placeholder()))
    } else {
        Line::from(Span::styled(format!("  {masked}"), theme::input_active()))
    };
    let pass_border = if pass_active {
        theme::border_active()
    } else {
        theme::border_dim()
    };
    let password = Paragraph::new(pass_display).block(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(pass_border),
    );
    f.render_widget(password, chunks[4]);

    if pass_active {
        let cx = chunks[4]
            .x
            .saturating_add(char_count as u16)
            .saturating_add(3)
            .min(chunks[4].x + chunks[4].width.saturating_sub(1));
        let cy = chunks[4].y;
        f.set_cursor_position((cx, cy));
    }

    let auth_code_label_style = if auth_code_active {
        theme::border_active()
    } else {
        theme::label()
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            "  Two-factor code (optional)",
            auth_code_label_style,
        )),
        chunks[5],
    );

    let auth_code_text = if app.login_auth_code.value().is_empty() && !auth_code_active {
        Line::from(Span::styled("  123456", theme::input_placeholder()))
    } else {
        Line::from(Span::styled(
            format!("  {}", app.login_auth_code.value()),
            theme::input_active(),
        ))
    };
    let auth_code_border = if auth_code_active {
        theme::border_active()
    } else {
        theme::border_dim()
    };
    let auth_code = Paragraph::new(auth_code_text).block(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(auth_code_border),
    );
    f.render_widget(auth_code, chunks[6]);

    if auth_code_active {
        let cx = chunks[6].x + app.login_auth_code.visual_cursor() as u16 + 3;
        let cy = chunks[6].y;
        f.set_cursor_position((cx, cy));
    }

    let help = if let Some(ref err) = app.login_error {
        vec![Line::from(Span::styled(
            format!("  {err}"),
            theme::error_style(),
        ))]
    } else if email_active || pass_active || auth_code_active {
        let esc_label = if has_saved_accounts {
            "  Tab/Up/Down: field  Enter: submit  Esc: back to accounts"
        } else {
            "  Tab/Up/Down: field  Enter: submit  Esc: cancel"
        };
        vec![Line::from(Span::styled(esc_label, theme::label()))]
    } else if has_saved_accounts {
        vec![Line::from(Span::styled(
            "  Press a/l to edit fields, Esc to return to account list",
            theme::label(),
        ))]
    } else {
        vec![Line::from(Span::styled(
            "  Press l to log in",
            theme::label(),
        ))]
    };

    f.render_widget(Paragraph::new(help), chunks[7]);

    f.render_widget(
        Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(
                "  Credentials are stored in the system keychain, or in plain text",
                theme::label(),
            )),
            Line::from(Span::styled(
                "  under ~/.ipatool/accounts/<id>/credentials.json when unavailable.",
                theme::label(),
            )),
        ])
        .wrap(Wrap { trim: false }),
        chunks[8],
    );
}

fn detail_line<'a>(label: &'a str, value: &'a str) -> Line<'a> {
    Line::from(vec![
        Span::styled(format!("{label}: "), theme::label()),
        Span::styled(value, theme::value()),
    ])
}
