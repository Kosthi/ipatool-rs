use std::collections::HashMap;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};
use tokio::task::JoinHandle;
use tui_input::Input;

use ipatool_core::api::versions::{ListVersionsOutput, VersionMetadata};
use ipatool_core::model::{App, Platform};

use super::theme;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionItem {
    /// 1-based rank ordered newest (1) to oldest (N).
    pub rank: usize,
    pub external_version_id: String,
    pub initial_version_string: Option<String>,
    pub is_latest: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedVersionMeta {
    pub bundle_short_version: Option<String>,
    pub bundle_version: Option<String>,
    pub release_date: Option<String>,
}

impl From<VersionMetadata> for ResolvedVersionMeta {
    fn from(meta: VersionMetadata) -> Self {
        Self {
            bundle_short_version: meta.bundle_short_version,
            bundle_version: meta.bundle_version,
            release_date: meta.release_date,
        }
    }
}

pub struct VersionPickerState {
    pub seq: u64,
    pub app: App,
    pub platform: Platform,
    pub auto_purchase: bool,
    pub is_loading: bool,
    pub loading_note: Option<String>,
    pub error: Option<String>,
    pub versions: Vec<VersionItem>,
    pub resolved_meta: HashMap<String, ResolvedVersionMeta>,
    pub resolve_errors: HashMap<String, String>,
    pub filter_input: Input,
    pub is_filtering: bool,
    pub table_state: TableState,
    pub list_task: Option<JoinHandle<()>>,
    pub meta_tasks: HashMap<String, JoinHandle<()>>,
}

impl VersionPickerState {
    pub fn new(seq: u64, app: App, platform: Platform, auto_purchase: bool) -> Self {
        Self {
            seq,
            app,
            platform,
            auto_purchase,
            is_loading: true,
            loading_note: None,
            error: None,
            versions: Vec::new(),
            resolved_meta: HashMap::new(),
            resolve_errors: HashMap::new(),
            filter_input: Input::default(),
            is_filtering: false,
            table_state: TableState::default(),
            list_task: None,
            meta_tasks: HashMap::new(),
        }
    }

    /// Converts Apple's chronological version list into newest-first display items.
    pub fn items_from_output(output: ListVersionsOutput) -> Vec<VersionItem> {
        let latest_id = output.latest_external_version_id.as_deref();
        output
            .versions
            .into_iter()
            .rev()
            .enumerate()
            .map(|(idx, v)| {
                let is_latest = latest_id.map_or(idx == 0, |id| id == v.external_version_id);
                VersionItem {
                    rank: idx + 1,
                    external_version_id: v.external_version_id,
                    initial_version_string: v.version_string,
                    is_latest,
                }
            })
            .collect()
    }

    pub fn abort_tasks(&mut self) {
        if let Some(handle) = self.list_task.take() {
            handle.abort();
        }
        for (_, handle) in self.meta_tasks.drain() {
            handle.abort();
        }
    }

    pub fn filtered_indices(&self) -> Vec<usize> {
        let query = self.filter_input.value().trim().to_ascii_lowercase();
        if query.is_empty() {
            return (0..self.versions.len()).collect();
        }

        self.versions
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| self.item_matches_query(item, &query).then_some(idx))
            .collect()
    }

    fn item_matches_query(&self, item: &VersionItem, query: &str) -> bool {
        if item
            .external_version_id
            .to_ascii_lowercase()
            .contains(query)
        {
            return true;
        }
        if item.is_latest && "latest".contains(query) {
            return true;
        }
        if item
            .initial_version_string
            .as_deref()
            .is_some_and(|v| v.to_ascii_lowercase().contains(query))
        {
            return true;
        }
        if let Some(meta) = self.resolved_meta.get(&item.external_version_id) {
            if meta
                .bundle_short_version
                .as_deref()
                .is_some_and(|v| v.to_ascii_lowercase().contains(query))
            {
                return true;
            }
            if meta
                .bundle_version
                .as_deref()
                .is_some_and(|v| v.to_ascii_lowercase().contains(query))
            {
                return true;
            }
            if meta
                .release_date
                .as_deref()
                .is_some_and(|d| d.to_ascii_lowercase().contains(query))
            {
                return true;
            }
        }
        false
    }

    pub fn clamp_selection(&mut self) {
        let len = self.filtered_indices().len();
        if len == 0 {
            self.table_state.select(None);
        } else {
            let next = self.table_state.selected().map_or(0, |i| i.min(len - 1));
            self.table_state.select(Some(next));
        }
    }

    pub fn move_selection(&mut self, delta: isize, wrap: bool) {
        let len = self.filtered_indices().len();
        if len == 0 {
            self.table_state.select(None);
            return;
        }
        let current = self.table_state.selected().unwrap_or(0).min(len - 1);
        let next = if wrap {
            ((current as isize + delta).rem_euclid(len as isize)) as usize
        } else if delta >= 0 {
            current.saturating_add(delta as usize).min(len - 1)
        } else {
            current.saturating_sub(delta.unsigned_abs())
        };
        self.table_state.select(Some(next));
    }

    pub fn select_first(&mut self) {
        if self.filtered_indices().is_empty() {
            self.table_state.select(None);
        } else {
            self.table_state.select(Some(0));
        }
    }

    pub fn select_last(&mut self) {
        let len = self.filtered_indices().len();
        if len == 0 {
            self.table_state.select(None);
        } else {
            self.table_state.select(Some(len - 1));
        }
    }

    pub fn selected_item(&self) -> Option<&VersionItem> {
        let filtered = self.filtered_indices();
        let sel = self.table_state.selected()?;
        let orig_idx = *filtered.get(sel)?;
        self.versions.get(orig_idx)
    }

    pub fn resolved_short_version<'a>(&'a self, item: &'a VersionItem) -> Option<&'a str> {
        self.resolved_meta
            .get(&item.external_version_id)
            .and_then(|m| m.bundle_short_version.as_deref())
            .or(item.initial_version_string.as_deref())
    }

    /// Concise version badge attached to a download task in the Downloads tab.
    pub fn download_version_label(&self, item: &VersionItem) -> String {
        if let Some(ver) = self.resolved_short_version(item) {
            format!("v{ver} (#{})", item.external_version_id)
        } else if item.is_latest {
            format!("#{} (latest)", item.external_version_id)
        } else {
            format!("#{}", item.external_version_id)
        }
    }
}

pub fn render_version_picker_modal(f: &mut Frame, picker: &mut VersionPickerState) {
    let screen = f.area();
    if screen.width < 12 || screen.height < 5 {
        return;
    }

    let desired_w = (screen.width * 78 / 100)
        .clamp(56, 92)
        .min(screen.width.saturating_sub(2));
    let desired_h = (screen.height * 78 / 100)
        .clamp(16, 30)
        .min(screen.height.saturating_sub(2));

    let x = screen.x + screen.width.saturating_sub(desired_w) / 2;
    let y = screen.y + screen.height.saturating_sub(desired_h) / 2;
    let modal_area = Rect::new(x, y, desired_w, desired_h);

    f.render_widget(Clear, modal_area);

    let title = if picker.is_loading {
        format!(
            " Version History — {} [{}] ",
            picker.app.name,
            picker.platform.display_name()
        )
    } else {
        format!(
            " Version History — {} [{}] ({} builds) ",
            picker.app.name,
            picker.platform.display_name(),
            picker.versions.len()
        )
    };

    let block = Block::default()
        .title(title)
        .title_style(theme::title())
        .borders(Borders::ALL)
        .border_style(theme::border_active())
        .style(theme::surface());

    let inner = block.inner(modal_area);
    f.render_widget(block, modal_area);

    if inner.width < 24 || inner.height < 6 {
        let compact = if picker.is_loading {
            "Loading versions...".to_string()
        } else if let Some(ref err) = picker.error {
            format!("Error: {err}")
        } else if let Some(sel) = picker.selected_item() {
            format!("ID {} (Enter download, Esc close)", sel.external_version_id)
        } else {
            "No versions".to_string()
        };
        let p = Paragraph::new(compact)
            .style(theme::surface())
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true });
        f.render_widget(p, inner);
        return;
    }

    let chunks = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .split(inner);

    render_filter_header(f, picker, chunks[0]);
    let filtered_len = render_picker_body(f, picker, chunks[1]);
    render_picker_footer(f, picker, filtered_len, chunks[2]);
}

fn render_filter_header(f: &mut Frame, picker: &VersionPickerState, area: Rect) {
    let filter_val = picker.filter_input.value();
    let prefix = "  Filter: ";
    let line = if picker.is_filtering || !filter_val.is_empty() {
        let mut spans = vec![
            Span::styled(prefix, theme::label()),
            Span::styled(filter_val, theme::input_active()),
        ];
        if !picker.is_filtering {
            spans.push(Span::styled("  (press / to edit)", theme::label()));
        }
        Line::from(spans)
    } else {
        let storefront_ver = picker.app.version.as_deref().unwrap_or("—");
        Line::from(vec![
            Span::styled(format!("  {}", picker.app.bundle_id), theme::value()),
            Span::styled(
                format!("  ·  Storefront: v{storefront_ver}  ·  Newest first"),
                theme::label(),
            ),
        ])
    };

    let border_style = if picker.is_filtering {
        theme::border_active()
    } else {
        theme::border_dim()
    };

    let header = Paragraph::new(line).style(theme::surface()).block(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(border_style),
    );
    f.render_widget(header, area);

    if picker.is_filtering {
        let cx = (area.x + prefix.len() as u16 + picker.filter_input.visual_cursor() as u16)
            .min(area.x + area.width.saturating_sub(1));
        f.set_cursor_position((cx, area.y));
    }
}

fn render_picker_body(f: &mut Frame, picker: &mut VersionPickerState, area: Rect) -> usize {
    if picker.is_loading {
        let note = picker
            .loading_note
            .as_deref()
            .unwrap_or("Loading available versions from the App Store...");
        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(format!("  {note}"), theme::warning_style())),
        ];
        f.render_widget(Paragraph::new(lines).style(theme::surface()), area);
        return 0;
    }

    if let Some(ref err) = picker.error {
        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(format!("  {err}"), theme::error_style())),
            Line::from(""),
            Line::from(Span::styled(
                "  Press r to retry, or Esc to close.",
                theme::label(),
            )),
        ];
        f.render_widget(
            Paragraph::new(lines)
                .style(theme::surface())
                .wrap(Wrap { trim: false }),
            area,
        );
        return 0;
    }

    if picker.versions.is_empty() {
        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  No historical versions found for this app.",
                theme::label(),
            )),
        ];
        f.render_widget(Paragraph::new(lines).style(theme::surface()), area);
        return 0;
    }

    let filtered = picker.filtered_indices();
    if filtered.is_empty() {
        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                format!(
                    "  No versions match \"{}\" (press / to edit filter).",
                    picker.filter_input.value()
                ),
                theme::label(),
            )),
        ];
        f.render_widget(Paragraph::new(lines).style(theme::surface()), area);
        return 0;
    }

    let header = Row::new(vec![
        Cell::from(" #"),
        Cell::from("Version ID"),
        Cell::from("Version / Build"),
        Cell::from("Release Date"),
    ])
    .style(theme::table_header())
    .height(1);

    let rows: Vec<Row> = filtered
        .iter()
        .map(|&idx| {
            let item = &picker.versions[idx];
            let rank_cell = Cell::from(Span::styled(format!(" #{}", item.rank), theme::label()));
            let id_cell = Cell::from(Span::styled(
                item.external_version_id.clone(),
                theme::value(),
            ));

            let meta = picker.resolved_meta.get(&item.external_version_id);
            let is_resolving = picker.meta_tasks.contains_key(&item.external_version_id);
            let resolve_err = picker.resolve_errors.get(&item.external_version_id);

            let ver_line = format_version_cell(item, meta, is_resolving, resolve_err);
            let date_cell = match meta.and_then(|m| m.release_date.as_deref()) {
                Some(d) => {
                    let short = d.get(..10).unwrap_or(d).to_string();
                    Cell::from(Span::styled(short, theme::value()))
                }
                None => Cell::from(Span::styled("—", theme::label())),
            };

            Row::new(vec![rank_cell, id_cell, Cell::from(ver_line), date_cell])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(6),
            Constraint::Length(14),
            Constraint::Min(18),
            Constraint::Length(13),
        ],
    )
    .header(header)
    .style(theme::surface())
    .row_highlight_style(theme::table_selected())
    .highlight_symbol(" > ");

    f.render_stateful_widget(table, area, &mut picker.table_state);
    filtered.len()
}

fn format_version_cell(
    item: &VersionItem,
    meta: Option<&ResolvedVersionMeta>,
    is_resolving: bool,
    resolve_err: Option<&String>,
) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();

    if is_resolving {
        spans.push(Span::styled("resolving...", theme::warning_style()));
    } else if let Some(m) = meta {
        match (
            m.bundle_short_version.as_deref(),
            m.bundle_version.as_deref(),
        ) {
            (Some(short), Some(build)) if build != short => {
                spans.push(Span::styled(
                    format!("v{short}"),
                    theme::value().add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled(format!(" ({build})"), theme::label()));
            }
            (Some(short), _) => {
                spans.push(Span::styled(
                    format!("v{short}"),
                    theme::value().add_modifier(Modifier::BOLD),
                ));
            }
            (None, Some(build)) => {
                spans.push(Span::styled(format!("build {build}"), theme::value()));
            }
            (None, None) => {
                spans.push(Span::styled("resolved (no version)", theme::label()));
            }
        }
    } else if let Some(err) = resolve_err {
        spans.push(Span::styled(err.clone(), theme::error_style()));
    } else if let Some(ref initial) = item.initial_version_string {
        spans.push(Span::styled(
            format!("v{initial}"),
            theme::value().add_modifier(Modifier::BOLD),
        ));
    } else if !item.is_latest {
        spans.push(Span::styled("— (press m)", theme::label()));
    }

    if item.is_latest {
        if !spans.is_empty() {
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(
            "[latest]",
            theme::success_style().add_modifier(Modifier::BOLD),
        ));
        if meta.is_none()
            && !is_resolving
            && resolve_err.is_none()
            && item.initial_version_string.is_none()
        {
            spans.push(Span::styled(" (m: meta)", theme::label()));
        }
    }

    Line::from(spans)
}

fn render_picker_footer(
    f: &mut Frame,
    picker: &VersionPickerState,
    filtered_len: usize,
    area: Rect,
) {
    let accent = Style::default()
        .fg(theme::ACCENT)
        .add_modifier(Modifier::BOLD);

    let mut spans = if picker.is_filtering {
        vec![
            Span::styled("  Enter", accent),
            Span::styled(" apply  ", theme::label()),
            Span::styled("Esc", accent),
            Span::styled(" clear filter", theme::label()),
        ]
    } else {
        let mut s = vec![
            Span::styled("  Enter/d", accent),
            Span::styled(
                format!(" download .{}  ", picker.platform.package_extension()),
                theme::label(),
            ),
        ];
        if picker.platform.supports_ios_ota_install() {
            s.push(Span::styled("i", accent));
            s.push(Span::styled(" OTA install  ", theme::label()));
        }
        s.push(Span::styled("m", accent));
        s.push(Span::styled(" resolve  ", theme::label()));
        s.push(Span::styled("/", accent));
        s.push(Span::styled(" filter  ", theme::label()));
        s.push(Span::styled("Esc", accent));
        s.push(Span::styled(" close", theme::label()));
        s
    };

    if !picker.is_loading && filtered_len > 0 {
        let pos = picker.table_state.selected().map_or(1, |i| i + 1);
        let right = format!("[{pos}/{filtered_len}] ");
        let left_width: usize = spans.iter().map(|s| s.width()).sum();
        if (area.width as usize) > left_width + right.len() {
            let pad = (area.width as usize) - left_width - right.len();
            spans.push(Span::raw(" ".repeat(pad)));
            spans.push(Span::styled(right, theme::label()));
        }
    }

    f.render_widget(
        Paragraph::new(Line::from(spans)).style(theme::surface()),
        area,
    );
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use ipatool_core::api::versions::{ListVersionsOutput, VersionEntry};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn sample_app() -> App {
        App {
            id: 414478124,
            bundle_id: "com.tencent.xin".into(),
            name: "WeChat".into(),
            version: Some("8.0.54".into()),
            price: 0.0,
            extra: HashMap::new(),
        }
    }

    fn sample_output(latest: Option<&str>) -> ListVersionsOutput {
        ListVersionsOutput {
            app_id: 414478124,
            versions: vec![
                VersionEntry {
                    external_version_id: "810001".into(),
                    version_string: None,
                },
                VersionEntry {
                    external_version_id: "820002".into(),
                    version_string: None,
                },
                VersionEntry {
                    external_version_id: "830003".into(),
                    version_string: None,
                },
            ],
            latest_external_version_id: latest.map(String::from),
        }
    }

    #[test]
    fn items_from_output_orders_newest_first_and_marks_exact_latest() {
        let items = VersionPickerState::items_from_output(sample_output(Some("830003")));
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].rank, 1);
        assert_eq!(items[0].external_version_id, "830003");
        assert!(items[0].is_latest);
        assert_eq!(items[1].rank, 2);
        assert_eq!(items[1].external_version_id, "820002");
        assert!(!items[1].is_latest);
        assert_eq!(items[2].rank, 3);
        assert_eq!(items[2].external_version_id, "810001");
        assert!(!items[2].is_latest);

        let without_latest = VersionPickerState::items_from_output(sample_output(None));
        assert!(without_latest[0].is_latest);
        assert!(without_latest[1..].iter().all(|i| !i.is_latest));
    }

    #[test]
    fn filtering_and_navigation_work_across_id_metadata_and_bounds() {
        let mut picker = VersionPickerState::new(1, sample_app(), Platform::IPhone, true);
        picker.is_loading = false;
        picker.versions = VersionPickerState::items_from_output(sample_output(Some("830003")));
        picker.clamp_selection();
        assert_eq!(
            picker
                .selected_item()
                .map(|i| i.external_version_id.as_str()),
            Some("830003")
        );

        // Wrap upward from first -> last, and downward from last -> first.
        picker.move_selection(-1, true);
        assert_eq!(
            picker
                .selected_item()
                .map(|i| i.external_version_id.as_str()),
            Some("810001")
        );
        picker.move_selection(1, true);
        assert_eq!(
            picker
                .selected_item()
                .map(|i| i.external_version_id.as_str()),
            Some("830003")
        );

        // Page step clamps instead of wrapping.
        picker.move_selection(10, false);
        assert_eq!(
            picker
                .selected_item()
                .map(|i| i.external_version_id.as_str()),
            Some("810001")
        );
        picker.move_selection(-10, false);
        assert_eq!(
            picker
                .selected_item()
                .map(|i| i.external_version_id.as_str()),
            Some("830003")
        );

        picker.resolved_meta.insert(
            "820002".into(),
            ResolvedVersionMeta {
                bundle_short_version: Some("8.0.49".into()),
                bundle_version: Some("8049".into()),
                release_date: Some("2024-07-15T10:00:00Z".into()),
            },
        );

        assert_eq!(
            picker.download_version_label(&picker.versions[0]),
            "#830003 (latest)"
        );
        assert_eq!(
            picker.download_version_label(&picker.versions[1]),
            "v8.0.49 (#820002)"
        );
        assert_eq!(
            picker.download_version_label(&picker.versions[2]),
            "#810001"
        );

        // Filter by resolved short version, date, latest badge, and non-matching query.
        picker.filter_input = Input::new("8.0.49".into());
        picker.clamp_selection();
        assert_eq!(picker.filtered_indices(), vec![1]);
        assert_eq!(
            picker
                .selected_item()
                .map(|i| i.external_version_id.as_str()),
            Some("820002")
        );

        picker.filter_input = Input::new("2024-07".into());
        picker.clamp_selection();
        assert_eq!(picker.filtered_indices(), vec![1]);

        picker.filter_input = Input::new("LATEST".into());
        picker.clamp_selection();
        assert_eq!(picker.filtered_indices(), vec![0]);

        picker.filter_input = Input::new("nonexistent".into());
        picker.clamp_selection();
        assert!(picker.filtered_indices().is_empty());
        assert!(picker.selected_item().is_none());
    }

    #[tokio::test]
    async fn renders_version_picker_modal_across_states_and_terminal_sizes() {
        let mut picker = VersionPickerState::new(1, sample_app(), Platform::IPhone, true);
        picker.loading_note = Some("Claiming free license for WeChat...".into());

        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| render_version_picker_modal(f, &mut picker))
            .unwrap();
        let loading_screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(loading_screen.contains("Claiming free license for WeChat..."));

        // Error state
        picker.is_loading = false;
        picker.error = Some("network timeout".into());
        term.draw(|f| render_version_picker_modal(f, &mut picker))
            .unwrap();
        let err_screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(err_screen.contains("network timeout"));

        // Loaded state with resolved metadata, resolving indicator, and error badge
        picker.error = None;
        picker.versions = VersionPickerState::items_from_output(sample_output(Some("830003")));
        picker.resolved_meta.insert(
            "820002".into(),
            ResolvedVersionMeta {
                bundle_short_version: Some("8.0.49".into()),
                bundle_version: Some("8049".into()),
                release_date: Some("2024-07-15T10:00:00Z".into()),
            },
        );
        picker
            .meta_tasks
            .insert("810001".into(), tokio::spawn(std::future::pending()));
        picker.is_filtering = true;
        picker.clamp_selection();

        term.draw(|f| render_version_picker_modal(f, &mut picker))
            .unwrap();
        let loaded_screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(loaded_screen.contains("830003"));
        assert!(loaded_screen.contains("[latest]"));
        assert!(loaded_screen.contains("v8.0.49"));
        assert!(loaded_screen.contains("2024-07-15"));
        assert!(loaded_screen.contains("resolving..."));

        // Compact & ultra-small terminal fallbacks must never panic
        picker.is_filtering = false;
        for (w, h) in [(32, 9), (16, 6), (8, 3)] {
            let mut small = Terminal::new(TestBackend::new(w, h)).unwrap();
            small
                .draw(|f| render_version_picker_modal(f, &mut picker))
                .unwrap();
        }
        picker.abort_tasks();
    }
}
