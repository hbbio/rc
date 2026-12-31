#![forbid(unsafe_code)]

mod bundled_skins;
mod mouse;
mod renmov;
mod skin;

pub use mouse::{ScrollDirection, commands_for_left_click, commands_for_scroll};

use jiff::Zoned;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, Borders, Cell, Clear, List, ListItem, ListState, Paragraph, Row, Table, TableState, Wrap,
};
use rc_core::keymap::KeyContext;
use rc_core::layout::{
    FIND_DIALOG_HEIGHT, FIND_DIALOG_WIDTH, STANDARD_DIALOG_HEIGHT, STANDARD_DIALOG_WIDTH,
    ScreenRect, centered_overlay_rect, find_results_layout, hotlist_layout, listbox_dialog_layout,
    tree_layout, visible_window,
};
use rc_core::{
    ActivePanel, AppCommand, AppState, CommandLineCompletionState, CommandLineSession,
    DialogButtonFocus, DialogKind, DialogState, FileEntry, FilterDialogField, FindDialogField,
    FindNameMode, FindResultsState, FindResultsStatus, HelpSpan, HelpState, JobRecord, JobStatus,
    MenuState, NavigationMotion, NavigationTarget, PairInputField, PanelCommand,
    PanelListingFormat, PanelState, PanelViewMode, QuickCdSearchStatus, QuickViewState, Route,
    SelectionSizeState, SettingsScreenState, TerminalId, TreeLoadState, TreeState, ViewerState,
    sanitize_display_field, terminal_width, top_menus,
};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use syntect::highlighting::{
    Color as SyntectColor, FontStyle, HighlightIterator, HighlightState, Highlighter,
    Style as SyntectStyle, Theme,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};
use unicode_segmentation::UnicodeSegmentation;

use skin::{UiSkin, current_skin};
pub use skin::{
    configure_skin, configure_skin_with_search_roots, current_skin_name, list_available_skins,
    list_available_skins_with_search_roots,
};

struct HighlightResources {
    theme: Theme,
}

struct CachedHighlightResources {
    skin_name: String,
    resources: Arc<HighlightResources>,
}

static HIGHLIGHT_RESOURCES: OnceLock<Mutex<Option<CachedHighlightResources>>> = OnceLock::new();
static HIGHLIGHT_SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static VIEWER_HIGHLIGHT_CACHE: OnceLock<Mutex<Option<CachedViewerHighlight>>> = OnceLock::new();
const PANEL_SIZE_COL_WIDTH: usize = 12;
const PANEL_SIZE_VALUE_WIDTH: usize = PANEL_SIZE_COL_WIDTH - 1;
const VIEWER_HIGHLIGHT_LINES_PER_FRAME: usize = 64;
const VIEWER_HIGHLIGHT_BYTES_PER_FRAME: usize = 8 * 1024;
const VIEWER_HIGHLIGHT_TIME_PER_FRAME: Duration = Duration::from_millis(4);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ViewerHighlightKey {
    content_hash: u64,
    content_len: usize,
    path_hash: u64,
}

struct CachedViewerHighlight {
    key: ViewerHighlightKey,
    highlighted_lines: Vec<Line<'static>>,
    parse_state: ParseState,
    highlight_state: HighlightState,
    stopped: bool,
}

pub fn render(frame: &mut Frame, state: &AppState) {
    render_with_terminals(frame, state, |_, _, _, _| {});
}

/// Draw session contents inside their panel borders, beneath modal overlays.
pub fn render_with_terminals(
    frame: &mut Frame,
    state: &AppState,
    mut draw_terminal: impl FnMut(&mut Frame, TerminalId, Rect, bool),
) {
    let skin = current_skin();
    let job_counts = state.jobs_status_counts();
    let root = root_areas(frame.area(), state);

    let active_menu = match state.top_route() {
        Route::Menu(menu) => Some(menu.active_menu),
        _ => None,
    };
    if state.show_menu_bar() {
        render_menu_bar(frame, root[0], skin.as_ref(), active_menu);
    }

    if let Some(viewer) = state.active_viewer() {
        render_viewer(frame, root[1], viewer, skin.as_ref(), state);
    } else {
        let mut draw = |area, panel| {
            render_panel(frame, area, panel, skin.as_ref(), state, &mut draw_terminal);
        };
        if uses_single_panel_layout(state) {
            draw(root[1], state.active_panel);
        } else {
            let [left, right] = dual_panel_areas(root[1]);
            draw(left, ActivePanel::Left);
            draw(right, ActivePanel::Right);
        }
    }

    if let Some(session) = state.command_line_session() {
        render_command_line_status(frame, root[2], state, session, skin.as_ref());
    } else {
        let status = if state.show_debug_status() {
            format!(
                "context: {:?} | routes:{} | skin:{} | jobs q:{} r:{} ok:{} cx:{} err:{} | {}",
                state.key_context(),
                state.route_depth(),
                skin.name(),
                job_counts.queued,
                job_counts.running,
                job_counts.succeeded,
                job_counts.canceled,
                job_counts.failed,
                state.status_line
            )
        } else {
            state.status_line.clone()
        };
        let status = fit_single_line(status, root[2].width as usize);
        frame.render_widget(Paragraph::new(status), root[2]);
    }
    if state.show_button_bar() {
        render_button_bar(frame, root[3], skin.as_ref(), state);
    }

    match state.top_route() {
        Route::Dialog(dialog) => {
            render_dialog(frame, dialog, skin.as_ref(), state.renmov_preview())
        }
        Route::Jobs => render_jobs_screen(frame, state, skin.as_ref()),
        Route::Viewer(_) | Route::CommandOutput(_) => {}
        Route::FindResults(results) => {
            render_find_results_screen(frame, state, results, skin.as_ref())
        }
        Route::Tree(tree) => render_tree_screen(frame, state, tree, skin.as_ref()),
        Route::Hotlist => render_hotlist_screen(frame, state, skin.as_ref()),
        Route::Help(help) => render_help_screen(frame, state, help, skin.as_ref()),
        Route::Menu(menu) => render_menu_overlay(frame, state, menu, skin.as_ref()),
        Route::Settings(settings) => render_settings_screen(frame, settings, skin.as_ref()),
        Route::CommandLine(session) => {
            render_completion_pager(frame, root[1], session, skin.as_ref())
        }
        Route::FileManager => {}
    }
}

fn render_command_line_status(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    session: &CommandLineSession,
    skin: &UiSkin,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let model = state.command_line_model();
    let layout = command_line_prompt_layout(state, session, area.width as usize);
    let prefix = layout.prefix;
    let prefix_width = layout.prefix_width;
    let input_width = layout.input_width;
    let scroll = layout.scroll;
    let total_width = area.width as usize;
    let visible_value = display_column_slice(model.value(), scroll, input_width);
    let visible_value_width = terminal_width(&visible_value);
    let mut remaining = input_width.saturating_sub(visible_value_width);

    let base_style = skin.style("core", "_default_");
    let mut spans = vec![
        Span::styled(prefix, base_style),
        Span::styled(visible_value, base_style),
    ];
    let transient_notice = match &session.completion {
        CommandLineCompletionState::Pending(_) => Some("completing…"),
        _ => session.notice.as_deref(),
    };
    if transient_notice.is_none()
        && remaining > 0
        && let Some(suggestion) = model.autosuggestion()
        && let Some(suffix) = suggestion.strip_prefix(model.value())
    {
        let suffix = display_column_slice(suffix, 0, remaining);
        remaining = remaining.saturating_sub(terminal_width(&suffix));
        spans.push(Span::styled(suffix, base_style.add_modifier(Modifier::DIM)));
    }

    if remaining > 2
        && let Some(notice) = transient_notice
    {
        let notice = sanitize_display_field(notice);
        let notice = fit_single_line(format!("  {notice}"), remaining);
        spans.push(Span::styled(
            notice,
            base_style.fg(Color::Yellow).add_modifier(Modifier::DIM),
        ));
    }

    frame.render_widget(Paragraph::new(Line::from(spans)).style(base_style), area);
    if input_width > 0 {
        let cursor_in_input = model.visual_cursor().saturating_sub(scroll);
        let cursor_x = prefix_width
            .saturating_add(cursor_in_input)
            .min(total_width.saturating_sub(1));
        frame.set_cursor_position((area.x.saturating_add(cursor_x as u16), area.y));
    } else {
        frame.set_cursor_position((area.x.saturating_add(area.width.saturating_sub(1)), area.y));
    }
}

struct CommandLinePromptLayout {
    prefix: String,
    prefix_width: usize,
    input_width: usize,
    scroll: usize,
}

fn command_line_prompt_layout(
    state: &AppState,
    session: &CommandLineSession,
    total_width: usize,
) -> CommandLinePromptLayout {
    let model = state.command_line_model();
    let cwd = format_panel_path(
        &state.active_panel().cwd,
        state.active_panel().home_directory(),
        None,
        state.active_panel().canonical_home_directory(),
    );
    let cwd = sanitize_display_field(&cwd);
    let identity = sanitize_display_field(&session.shell.identity);
    let shell_label = model.last_exit_status().map_or_else(
        || format!("[{identity}]"),
        |status| format!("[{identity}:{status}]"),
    );
    let prefix_budget = total_width.saturating_sub(1);
    let shell_prompt = fit_shell_prompt(&shell_label, prefix_budget);
    let shell_width = terminal_width(&shell_prompt);
    let cwd_budget = prefix_budget.saturating_sub(shell_width);
    let prefix = if cwd_budget > 1 {
        format!(
            "{} {shell_prompt}",
            fit_single_line(cwd, cwd_budget.saturating_sub(1))
        )
    } else {
        shell_prompt
    };
    let prefix_width = terminal_width(&prefix).min(total_width);
    let input_width = total_width.saturating_sub(prefix_width);
    let scroll = model.visual_scroll(input_width.saturating_sub(1));
    CommandLinePromptLayout {
        prefix,
        prefix_width,
        input_width,
        scroll,
    }
}

fn fit_shell_prompt(shell_label: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if width == 1 {
        return String::from(">");
    }
    if width == 2 {
        return String::from("> ");
    }
    let suffix = " > ";
    let label = fit_single_line(shell_label, width.saturating_sub(3));
    format!("{label}{suffix}")
}

pub fn command_line_cursor_for_column(
    state: &AppState,
    column: u16,
    viewport_width: u16,
) -> Option<usize> {
    let session = state.command_line_session()?;
    let layout = command_line_prompt_layout(state, session, viewport_width as usize);
    let column = column as usize;
    if column < layout.prefix_width {
        return Some(0);
    }
    let target = layout.scroll.saturating_add(
        column
            .saturating_sub(layout.prefix_width)
            .min(layout.input_width),
    );
    Some(codepoint_for_display_column(
        state.command_line_model().value(),
        target,
    ))
}

fn codepoint_for_display_column(value: &str, target: usize) -> usize {
    let mut column = 0_usize;
    let mut codepoints = 0_usize;
    for grapheme in value.graphemes(true) {
        let width = terminal_width(grapheme);
        if target < column.saturating_add(width) {
            return codepoints;
        }
        column = column.saturating_add(width);
        codepoints = codepoints.saturating_add(grapheme.chars().count());
    }
    codepoints
}

fn display_column_slice(value: &str, start: usize, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut column = 0_usize;
    let mut output_width = 0_usize;
    let mut output = String::new();
    for grapheme in value.graphemes(true) {
        let grapheme_width = terminal_width(grapheme);
        let next_column = column.saturating_add(grapheme_width);
        if next_column <= start || column < start {
            column = next_column;
            continue;
        }
        if output_width.saturating_add(grapheme_width) > width {
            break;
        }
        output.push_str(grapheme);
        output_width = output_width.saturating_add(grapheme_width);
        column = next_column;
        if output_width >= width {
            break;
        }
    }
    output
}

fn render_completion_pager(
    frame: &mut Frame,
    panel_area: Rect,
    session: &CommandLineSession,
    skin: &UiSkin,
) {
    let Some((candidates, selected)) = session.completion_candidates() else {
        return;
    };
    if candidates.is_empty() || panel_area.width == 0 || panel_area.height == 0 {
        return;
    }
    let selected = selected.min(candidates.len() - 1);
    let selected_style = skin.style("core", "selected");
    let base_style = skin.style("core", "_default_");
    if panel_area.height <= 3 {
        let Some(candidate) = candidates.get(selected) else {
            return;
        };
        let display = sanitize_display_field(&candidate.display);
        let line = fit_single_line(
            format!("{display} ({}/{})", selected + 1, candidates.len()),
            panel_area.width as usize,
        );
        let area = Rect::new(
            panel_area.x,
            panel_area
                .y
                .saturating_add(panel_area.height.saturating_sub(1)),
            panel_area.width,
            1,
        );
        frame.render_widget(Paragraph::new(line).style(selected_style), area);
        return;
    }

    let visible_rows = candidates
        .len()
        .min(6)
        .min(panel_area.height.saturating_sub(2) as usize);
    let height = (visible_rows as u16)
        .saturating_add(2)
        .min(panel_area.height);
    let width = panel_area.width.min(88);
    let area = Rect::new(
        panel_area.x,
        panel_area
            .y
            .saturating_add(panel_area.height.saturating_sub(height)),
        width,
        height,
    );
    let first = selected
        .saturating_sub(visible_rows / 2)
        .min(candidates.len().saturating_sub(visible_rows));
    let items = candidates
        .iter()
        .skip(first)
        .take(visible_rows)
        .enumerate()
        .map(|(offset, candidate)| {
            let mut value = sanitize_display_field(&candidate.display);
            if let Some(description) = candidate.description.as_deref() {
                let description = sanitize_display_field(description);
                if !description.is_empty() {
                    value.push_str(" — ");
                    value.push_str(&description);
                }
            }
            let value = fit_single_line(value, width.saturating_sub(2) as usize);
            let style = if first + offset == selected {
                selected_style
            } else {
                base_style
            };
            ListItem::new(value).style(style)
        })
        .collect::<Vec<_>>();
    let title = fit_single_line(
        format!("Completions {}/{}", selected + 1, candidates.len()),
        width.saturating_sub(2) as usize,
    );
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_set(skin.panel_border_set())
                .border_style(selected_style)
                .style(base_style),
        )
        .style(base_style);
    frame.render_widget(Clear, area);
    frame.render_widget(list, area);
    render_border_title(frame, area, TitlePosition::TopLeft, &title);
}

fn root_areas(area: Rect, state: &AppState) -> [Rect; 4] {
    Layout::vertical([
        Constraint::Length(u16::from(state.show_menu_bar())),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(u16::from(state.show_button_bar())),
    ])
    .areas(area)
}

fn panel_content_areas(inner: Rect) -> [Rect; 2] {
    Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner)
}

fn panel_display_format(app: &AppState, panel: ActivePanel) -> PanelListingFormat {
    let configured = app.panel_listing_format(panel);
    if configured == PanelListingFormat::Long
        && app.panel_view_mode(panel.other()) != PanelViewMode::Listing
    {
        PanelListingFormat::Full
    } else {
        configured
    }
}

fn uses_single_panel_layout(state: &AppState) -> bool {
    let panels = [ActivePanel::Left, ActivePanel::Right];
    panels
        .into_iter()
        .all(|panel| state.panel_view_mode(panel) == PanelViewMode::Listing)
        && panels
            .into_iter()
            .any(|panel| state.panel_listing_format(panel) == PanelListingFormat::Long)
}

/// Terminal panes always share the screen with a listing, even in Long mode.
/// Use this rectangle for PTY sizes and mouse hit testing as well as drawing.
pub fn terminal_body(viewport: Rect, state: &AppState, panel: ActivePanel) -> Rect {
    let area = dual_panel_areas(root_areas(viewport, state)[1])[panel.index()];
    Block::bordered().inner(area)
}

fn dual_panel_areas(area: Rect) -> [Rect; 2] {
    let areas = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);
    [areas[0], areas[1]]
}

fn render_menu_bar(frame: &mut Frame, area: Rect, skin: &UiSkin, active_menu: Option<usize>) {
    let menu_style = skin.style("menu", "_default_");
    let hot_style = skin.style("menu", "menuhot");
    let mut spans: Vec<Span<'_>> = vec![Span::raw(" ")];
    for (index, item) in top_menus().iter().map(|menu| menu.title).enumerate() {
        if active_menu == Some(index) {
            spans.push(Span::styled(item, hot_style));
            spans.push(Span::raw("  "));
            continue;
        }
        let mut chars = item.chars();
        let first = chars.next().unwrap_or_default().to_string();
        let rest: String = chars.collect();
        spans.push(Span::styled(first, hot_style));
        spans.push(Span::styled(rest, menu_style));
        spans.push(Span::raw("  "));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(menu_style), area);
}

fn render_button_bar(frame: &mut Frame, area: Rect, skin: &UiSkin, state: &AppState) {
    let hotkey_style = skin.style("buttonbar", "hotkey");
    let button_style = skin.style("buttonbar", "button");
    if state.focused_terminal().is_some() {
        let key = state
            .keybinding_primary_label(KeyContext::Terminal, AppCommand::SwitchPanel)
            .unwrap_or("Ctrl-]");
        let hint = Line::from(vec![
            Span::raw(" "),
            Span::styled(key, hotkey_style),
            Span::raw("  Return to files     "),
            Span::styled("Shift-PgUp/PgDn", hotkey_style),
            Span::raw("  Scroll terminal"),
        ]);
        frame.render_widget(Paragraph::new(hint).style(button_style), area);
        return;
    }
    if matches!(state.top_route(), Route::CommandLine(_)) {
        render_command_line_button_bar(frame, area, hotkey_style, button_style, state);
        return;
    }
    let (context, fallback_labels): (KeyContext, [&str; 10]) = match state.top_route() {
        Route::FindResults(results) => {
            let pause_label = if matches!(results.status, FindResultsStatus::Paused) {
                "Continue"
            } else {
                "Pause"
            };
            (
                KeyContext::FindResults,
                [
                    "Help",
                    "",
                    "",
                    "Again",
                    "Panelize",
                    pause_label,
                    "",
                    "",
                    "",
                    "Close",
                ],
            )
        }
        Route::Help(_) => (
            KeyContext::Help,
            ["Help", "Index", "Prev", "", "", "", "", "", "", "Quit"],
        ),
        _ => (
            KeyContext::FileManager,
            [
                "Help", "Menu", "View", "Edit", "Copy", "RenMov", "Mkdir", "Delete", "PullDn",
                "Quit",
            ],
        ),
    };

    let mut spans: Vec<Span<'_>> = Vec::new();
    for (index, fallback_label) in fallback_labels.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" ", button_style));
        }
        let function_key = (index + 1) as u8;
        let label = match state.function_key_command(context, function_key) {
            Some(command) => button_bar_command_label(state, command).unwrap_or(""),
            None => fallback_label,
        };
        spans.push(Span::styled(format!("F{function_key}"), hotkey_style));
        spans.push(Span::styled(label, button_style));
    }

    frame.render_widget(Paragraph::new(Line::from(spans)).style(button_style), area);
}

fn render_command_line_button_bar(
    frame: &mut Frame,
    area: Rect,
    hotkey_style: Style,
    button_style: Style,
    state: &AppState,
) {
    let primary = |context, command, fallback: &str| {
        state
            .keybinding_primary_label(context, command)
            .unwrap_or(fallback)
            .to_string()
    };
    let selected = state
        .keybinding_labels(KeyContext::FileManager, AppCommand::PutCurrentSelected)
        .and_then(|labels| {
            labels
                .iter()
                .find(|label| label.as_str() == "Alt-Enter")
                .or_else(|| labels.first())
        })
        .cloned()
        .unwrap_or_else(|| String::from("Alt-Enter"));
    let mut hints = vec![
        (
            primary(KeyContext::FileManager, AppCommand::OpenHelp, "F1"),
            "Help",
        ),
        (String::from("Tab"), "Complete"),
        (String::from("Enter"), "Run"),
        (selected, "File"),
        (
            state
                .xmap_keybinding_label(AppCommand::PutCurrentTagged)
                .unwrap_or_else(|| String::from("Ctrl-X t")),
            "Tagged",
        ),
        (
            state
                .xmap_keybinding_label(AppCommand::PutOtherTagged)
                .unwrap_or_else(|| String::from("Ctrl-X Ctrl-T")),
            "Other",
        ),
        (
            primary(
                KeyContext::FileManager,
                AppCommand::PutCurrentFullSelected,
                "Ctrl-Shift-Enter",
            ),
            "Path",
        ),
        (String::from("Up/Down"), "History"),
        (String::from("Esc"), "Close"),
    ];
    let close = hints.pop().expect("command-line hints include close");
    let close_width = terminal_width(&close.0) + close.1.len();
    let available = usize::from(area.width);
    let mut visible = Vec::new();
    let mut used = 0_usize;
    for hint in hints {
        let separator = usize::from(!visible.is_empty());
        let hint_width = terminal_width(&hint.0) + hint.1.len();
        let close_separator = 1;
        if used
            .saturating_add(separator)
            .saturating_add(hint_width)
            .saturating_add(close_separator)
            .saturating_add(close_width)
            <= available
        {
            used = used.saturating_add(separator).saturating_add(hint_width);
            visible.push(hint);
        }
    }
    visible.push(close);

    let mut spans = Vec::new();
    for (index, (shortcut, label)) in visible.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" ", button_style));
        }
        spans.push(Span::styled(shortcut, hotkey_style));
        spans.push(Span::styled(label, button_style));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(button_style), area);
}

fn button_bar_command_label(state: &AppState, command: AppCommand) -> Option<&'static str> {
    match command {
        AppCommand::OpenHelp => Some("Help"),
        AppCommand::OpenUserMenu => Some("Menu"),
        AppCommand::OpenEntry => Some("Open"),
        AppCommand::ViewEntry => Some("View"),
        AppCommand::EditEntry => Some("Edit"),
        AppCommand::Copy => Some("Copy"),
        AppCommand::Move => Some("RenMov"),
        AppCommand::OpenConfirmDialog => Some("Rename"),
        AppCommand::OpenInputDialog => Some("Mkdir"),
        AppCommand::Delete => Some("Delete"),
        AppCommand::OpenMenuBar => Some("PullDn"),
        AppCommand::Quit | AppCommand::CloseHelp => Some("Quit"),
        AppCommand::FindResultsAgain => Some("Again"),
        AppCommand::FindResultsPanelize => Some("Panelize"),
        AppCommand::FindResultsTogglePause => {
            if matches!(
                state.top_route(),
                Route::FindResults(results)
                    if matches!(results.status, FindResultsStatus::Paused)
            ) {
                Some("Continue")
            } else {
                Some("Pause")
            }
        }
        AppCommand::CloseFindResults => Some("Close"),
        AppCommand::HelpIndex => Some("Index"),
        AppCommand::HelpBack => Some("Prev"),
        _ => None,
    }
}

fn keybinding_primary_or(
    state: &AppState,
    context: KeyContext,
    command: AppCommand,
    fallback: &str,
) -> String {
    state
        .keybinding_primary_label(context, command)
        .map_or_else(|| fallback.to_string(), ToString::to_string)
}

fn keybinding_joined_or(
    state: &AppState,
    context: KeyContext,
    command: AppCommand,
    fallback: &str,
    limit: usize,
) -> String {
    state
        .keybinding_joined_label(context, command, "/", limit)
        .unwrap_or_else(|| fallback.to_string())
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PanelToplineTitles {
    path: String,
    summary: String,
}

const PANEL_TOPLINE_GAP_WIDTH: usize = 1;
const MIN_USEFUL_PANEL_TITLE_WIDTH: usize = 4;

fn panel_topline_titles(panel: &PanelState, format: PanelListingFormat) -> PanelToplineTitles {
    panel_topline_titles_with_home(panel, format, panel.home_directory())
}

fn panel_topline_titles_with_home(
    panel: &PanelState,
    format: PanelListingFormat,
    home: Option<&Path>,
) -> PanelToplineTitles {
    let mut summary = vec![
        format.title_label().to_string(),
        format!("sort:{}", panel.sort_label()),
    ];
    if panel.filter().is_active() {
        summary.push(format!("filter:{}", panel.filter().display_pattern()));
    }
    if panel.filename_encoding != rc_core::FilenameEncoding::Utf8 {
        summary.push(panel.filename_encoding.label().into());
    }
    if panel.is_panelized() {
        summary.push(String::from("panelize"));
    }
    if let Some(location) = panel.archive_location() {
        let label = location.format().map_or("Archive", |format| format.label());
        summary.push(format!("{label} read-only"));
    }
    if let Some(path) = panel.mounted_location() {
        summary.push(format!("{} read-only", path.mount().label()));
    }
    let tagged_count = panel.tagged_count();
    if tagged_count > 0 {
        summary.push(format!("tagged:{tagged_count}"));
    }
    if panel.loading {
        summary.push(String::from("loading..."));
    }

    PanelToplineTitles {
        path: format_panel_path_with_encoding(
            &panel.cwd,
            home,
            panel.canonical_cwd(),
            panel.canonical_home_directory(),
            panel.filename_encoding,
        ),
        summary: summary.join(" | "),
    }
}

fn format_panel_path(
    path: &Path,
    home: Option<&Path>,
    canonical_path: Option<&Path>,
    canonical_home: Option<&Path>,
) -> String {
    format_panel_path_with_encoding(
        path,
        home,
        canonical_path,
        canonical_home,
        rc_core::FilenameEncoding::Utf8,
    )
}

fn format_panel_path_with_encoding(
    path: &Path,
    home: Option<&Path>,
    canonical_path: Option<&Path>,
    canonical_home: Option<&Path>,
    encoding: rc_core::FilenameEncoding,
) -> String {
    let relative = home
        .filter(|home| !home.is_empty())
        .and_then(|home| path.strip_prefix(home).ok())
        .map(Path::to_path_buf)
        .or_else(|| {
            let canonical_path = canonical_path?;
            let canonical_home = canonical_home.filter(|home| !home.is_empty())?;
            canonical_path
                .strip_prefix(canonical_home)
                .ok()
                .map(Path::to_path_buf)
        });

    match relative {
        Some(relative) if relative.is_empty() => String::from("~"),
        Some(relative) => format!("~/{}", encoding.decode(relative.as_os_str())),
        None => encoding.decode(path.as_os_str()),
    }
}

fn fit_panel_topline_titles(titles: PanelToplineTitles, width: usize) -> PanelToplineTitles {
    let path = sanitize_single_line(&titles.path);
    let summary = sanitize_single_line(&titles.summary);
    let path_width = terminal_width(&path);
    let summary_width = terminal_width(&summary);

    if summary_width == 0 {
        return PanelToplineTitles {
            path: fit_single_line(path, width),
            summary,
        };
    }
    if path_width == 0 {
        return PanelToplineTitles {
            path,
            summary: fit_single_line(summary, width),
        };
    }
    if path_width
        .saturating_add(PANEL_TOPLINE_GAP_WIDTH)
        .saturating_add(summary_width)
        <= width
    {
        return PanelToplineTitles { path, summary };
    }

    let available = width.saturating_sub(PANEL_TOPLINE_GAP_WIDTH);
    let minimum_path_width = path_width.min(MIN_USEFUL_PANEL_TITLE_WIDTH);
    let minimum_summary_width = summary_width.min(MIN_USEFUL_PANEL_TITLE_WIDTH);
    if available < minimum_path_width.saturating_add(minimum_summary_width) {
        return PanelToplineTitles {
            path: fit_single_line(path, width),
            summary: String::new(),
        };
    }

    // Preserve at least one third of constrained toplines for the path while allowing a short
    // summary to use only the width it needs. This keeps both sides useful without overlap.
    let reserved_path_width = path_width.min(MIN_USEFUL_PANEL_TITLE_WIDTH.max(available / 3));
    let summary_budget = summary_width.min(available.saturating_sub(reserved_path_width));
    let path_budget = available.saturating_sub(summary_budget);
    PanelToplineTitles {
        path: fit_single_line(path, path_budget),
        summary: fit_single_line(summary, summary_budget),
    }
}

enum TitlePosition {
    TopLeft,
    TopRight,
    BottomLeft,
}

// Block titles size their rectangle with Line::width(), which misses the cell
// Ratatui paints for halfwidth sound marks. Write directly over the styled border.
fn render_border_title<'a>(
    frame: &mut Frame,
    area: Rect,
    position: TitlePosition,
    title: impl Into<Span<'a>>,
) {
    let title = title.into();
    if area.height == 0 || area.width <= 2 || title.content.is_empty() {
        return;
    }
    let width = area.width - 2;
    let left = area.x + 1;
    let (x, y) = match position {
        TitlePosition::TopLeft => (left, area.y),
        TitlePosition::TopRight => {
            let cells = terminal_width(&title.content).min(usize::from(width)) as u16;
            (area.right() - 1 - cells, area.y)
        }
        TitlePosition::BottomLeft if area.height > 1 => (left, area.bottom() - 1),
        TitlePosition::BottomLeft => return,
    };
    frame
        .buffer_mut()
        .set_span(x, y, &title, area.right() - 1 - x);
}

fn render_panel_topline_titles(frame: &mut Frame, area: Rect, titles: PanelToplineTitles) {
    let titles = fit_panel_topline_titles(titles, usize::from(area.width.saturating_sub(2)));
    render_border_title(frame, area, TitlePosition::TopLeft, &titles.path);
    render_border_title(frame, area, TitlePosition::TopRight, &titles.summary);
}

fn fit_single_line(text: impl AsRef<str>, width: usize) -> String {
    if width == 0 {
        return String::new();
    }

    let sanitized = sanitize_single_line(text.as_ref());
    if terminal_width(&sanitized) <= width {
        return sanitized;
    }

    if width <= 3 {
        return ".".repeat(width);
    }

    let prefix_width = width - 3;
    let mut truncated = String::new();
    let mut truncated_width = 0_usize;
    for grapheme in sanitized.graphemes(true) {
        let grapheme_width = terminal_width(grapheme);
        if truncated_width.saturating_add(grapheme_width) > prefix_width {
            break;
        }
        truncated.push_str(grapheme);
        truncated_width = truncated_width.saturating_add(grapheme_width);
    }
    truncated.push_str("...");
    debug_assert!(terminal_width(&truncated) <= width);
    truncated
}

fn sanitize_single_line(text: &str) -> String {
    text.chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .collect()
}

fn panel_block(skin: &UiSkin) -> Block<'static> {
    let base = skin.style("core", "_default_");
    Block::bordered()
        .border_set(skin.panel_border_set())
        .border_style(base)
        .style(base)
}

fn render_panel(
    frame: &mut Frame,
    area: Rect,
    panel_id: ActivePanel,
    skin: &UiSkin,
    app: &AppState,
    draw_terminal: &mut impl FnMut(&mut Frame, TerminalId, Rect, bool),
) {
    match app.panel_view_mode(panel_id) {
        PanelViewMode::Terminal(id) => {
            let focused = app.focused_terminal() == Some(id);
            let (context, fallback, target) = if focused {
                (KeyContext::Terminal, "Ctrl-]", "files")
            } else {
                (KeyContext::FileManager, "Tab", "focus")
            };
            let key = app
                .keybinding_primary_label(context, AppCommand::SwitchPanel)
                .unwrap_or(fallback);
            let title = app.terminal_title(panel_id).unwrap_or("Terminal");
            let block = panel_block(skin);
            let inner = block.inner(area);
            frame.render_widget(block, area);
            let width = usize::from(area.width.saturating_sub(2));
            let mut title = Span::raw(fit_single_line(format!(" {title} "), width));
            if focused {
                title = title.style(Modifier::BOLD);
            }
            render_border_title(frame, area, TitlePosition::TopLeft, title);
            render_border_title(
                frame,
                area,
                TitlePosition::BottomLeft,
                fit_single_line(format!(" {key} {target} "), width),
            );
            draw_terminal(frame, id, inner, focused);
            return;
        }
        PanelViewMode::Info => {
            render_info_panel(frame, area, panel_id, skin, app);
            return;
        }
        PanelViewMode::QuickView => {
            render_quick_view_panel(frame, area, panel_id, skin, app);
            return;
        }
        PanelViewMode::Listing => {}
    }

    let panel = &app.panels[panel_id.index()];
    let active = app.active_panel == panel_id && app.focused_terminal().is_none();
    let format = panel_display_format(app, panel_id);
    let block = panel_block(skin);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    render_panel_topline_titles(frame, area, panel_topline_titles(panel, format));

    let panel_layout = panel_content_areas(inner);

    if panel.entries.is_empty() {
        let placeholder = if panel.loading {
            "<loading...>"
        } else {
            "<empty>"
        };
        frame.render_widget(
            Paragraph::new(placeholder)
                .style(skin.style("core", "_default_"))
                .alignment(Alignment::Left),
            panel_layout[0],
        );
    } else {
        match format {
            PanelListingFormat::Full => {
                render_full_panel_entries(frame, panel_layout[0], panel, active, skin)
            }
            PanelListingFormat::Brief => {
                render_brief_panel_entries(frame, panel_layout[0], panel, active, skin)
            }
            PanelListingFormat::Long => {
                render_long_panel_entries(frame, panel_layout[0], panel, active, skin)
            }
            PanelListingFormat::User => render_user_panel_entries(
                frame,
                panel_layout[0],
                panel,
                active,
                skin,
                &app.user_listing_format(panel_id),
            ),
        }
    }

    let selected_summary = if app.show_panel_totals() {
        panel_selection_summary(app.selection_size_state(panel_id))
    } else {
        String::new()
    };
    let disk_summary = panel_disk_summary(panel, app);
    let footer_style = if active {
        skin.style("core", "selected")
    } else {
        skin.style("core", "_default_")
    };
    let footer_layout = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Fill(1), Constraint::Length(22)])
        .split(panel_layout[1]);
    frame.render_widget(
        Paragraph::new(selected_summary).style(footer_style),
        footer_layout[0],
    );
    frame.render_widget(
        Paragraph::new(disk_summary)
            .style(footer_style)
            .alignment(Alignment::Right),
        footer_layout[1],
    );
}

fn render_full_panel_entries(
    frame: &mut Frame,
    area: Rect,
    panel: &PanelState,
    active: bool,
    skin: &UiSkin,
) {
    let viewport_rows = area.height.saturating_sub(1).max(1) as usize;
    let (window_start, window_end) = panel.visible_window(viewport_rows, 1);
    let selected_row = panel
        .cursor
        .saturating_sub(window_start)
        .min(window_end.saturating_sub(window_start).saturating_sub(1));
    let rows: Vec<Row<'_>> = panel
        .entries
        .iter()
        .skip(window_start)
        .take(window_end.saturating_sub(window_start))
        .map(|entry| {
            Row::new(vec![
                Cell::from(panel_entry_display_label(panel, entry)),
                Cell::from(format!(
                    "{:>width$} ",
                    panel_entry_size_label(entry),
                    width = PANEL_SIZE_VALUE_WIDTH
                )),
                Cell::from(format_modified(entry.modified)),
            ])
            .style(panel_entry_style(panel, entry, false, skin))
        })
        .collect();
    let header = Row::new(vec![
        Cell::from("Name"),
        Cell::from("Size"),
        Cell::from("Modify time"),
    ])
    .style(skin.style("core", "header"));

    let table = Table::new(
        rows,
        [
            Constraint::Fill(1),
            Constraint::Length(PANEL_SIZE_COL_WIDTH as u16),
            Constraint::Length(12),
        ],
    )
    .header(header)
    .style(skin.style("core", "_default_"))
    .row_highlight_style(panel_selection_style(panel, active, skin))
    .column_spacing(1);

    let mut table_state = TableState::default();
    table_state.select(Some(selected_row));
    frame.render_stateful_widget(table, area, &mut table_state);
}

const BRIEF_MIN_COLUMN_WIDTH: u16 = 16;
const BRIEF_MAX_COLUMNS: usize = 9;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct BriefGrid {
    entry_count: usize,
    columns: usize,
    rows: usize,
}

impl BriefGrid {
    fn new(entry_count: usize, width: u16) -> Self {
        let columns = usize::from((width / BRIEF_MIN_COLUMN_WIDTH).max(1)).min(BRIEF_MAX_COLUMNS);
        Self {
            entry_count,
            columns,
            rows: entry_count.div_ceil(columns),
        }
    }

    fn index_at(self, column: usize, row: usize) -> Option<usize> {
        if column >= self.columns || row >= self.rows {
            return None;
        }
        let index = column.checked_mul(self.rows)?.checked_add(row)?;
        (index < self.entry_count).then_some(index)
    }

    fn column_widths(self) -> Vec<Constraint> {
        vec![Constraint::Ratio(1, self.columns as u32); self.columns]
    }

    fn left_of(self, cursor: usize) -> Option<usize> {
        if self.rows == 0 {
            return None;
        }
        let row = cursor % self.rows;
        let column = (cursor / self.rows).checked_sub(1)?;
        self.index_at(column, row)
    }

    fn right_of(self, cursor: usize) -> Option<usize> {
        if self.rows == 0 {
            return None;
        }
        let row = cursor % self.rows;
        let column = (cursor / self.rows).checked_add(1)?;
        self.index_at(column, row)
    }
}

/// Resolves viewport-dependent Left/Right movement in a responsive Brief grid.
pub fn resolve_file_manager_navigation(
    state: &AppState,
    command: AppCommand,
    viewport_width: u16,
) -> AppCommand {
    let AppCommand::Navigate(
        NavigationTarget::FileManager,
        motion @ (NavigationMotion::Left | NavigationMotion::Right),
    ) = command
    else {
        return command;
    };
    let panel = state.active_panel;
    if state.panel_view_mode(panel) != PanelViewMode::Listing
        || state.panel_listing_format(panel) != PanelListingFormat::Brief
    {
        return command;
    }

    let viewport = Rect::new(0, 0, viewport_width, 1);
    let panel_width = if uses_single_panel_layout(state) {
        viewport_width
    } else {
        dual_panel_areas(viewport)[panel.index()].width
    };
    let listing_width = panel_width.saturating_sub(2);
    let panel_state = &state.panels[panel.index()];
    let grid = BriefGrid::new(panel_state.entries.len(), listing_width);
    let target = match motion {
        NavigationMotion::Left => grid.left_of(panel_state.cursor),
        NavigationMotion::Right => grid.right_of(panel_state.cursor),
        _ => unreachable!("only horizontal motions are accepted above"),
    };

    target.map_or(command, |index| {
        AppCommand::Panel(panel, PanelCommand::SelectAt(index))
    })
}

fn render_brief_panel_entries(
    frame: &mut Frame,
    area: Rect,
    panel: &PanelState,
    active: bool,
    skin: &UiSkin,
) {
    let grid = BriefGrid::new(panel.entries.len(), area.width);
    let columns = grid.columns;
    let viewport_rows = usize::from(area.height.max(1));
    let (window_start, window_end) = panel.visible_window(viewport_rows, grid.columns);
    let cell_width = usize::from(area.width)
        .saturating_sub(columns.saturating_sub(1))
        .checked_div(columns)
        .unwrap_or(0);
    let rows = (window_start..window_end).map(|row_index| {
        let cells = (0..columns).map(|column| {
            let Some(entry_index) = grid.index_at(column, row_index) else {
                return Cell::from(String::new());
            };
            let Some(entry) = panel.entries.get(entry_index) else {
                return Cell::from(String::new());
            };
            Cell::from(fit_single_line(
                panel_entry_display_label(panel, entry),
                cell_width,
            ))
            .style(panel_entry_style(
                panel,
                entry,
                active && entry_index == panel.cursor,
                skin,
            ))
        });
        Row::new(cells)
    });
    frame.render_widget(
        Table::new(rows, grid.column_widths())
            .style(skin.style("core", "_default_"))
            .column_spacing(1),
        area,
    );
}

fn render_long_panel_entries(
    frame: &mut Frame,
    area: Rect,
    panel: &PanelState,
    active: bool,
    skin: &UiSkin,
) {
    let viewport_rows = area.height.saturating_sub(1).max(1) as usize;
    let (window_start, window_end) = panel.visible_window(viewport_rows, 1);
    let selected_row = panel
        .cursor
        .saturating_sub(window_start)
        .min(window_end.saturating_sub(window_start).saturating_sub(1));
    let rows = panel
        .entries
        .iter()
        .skip(window_start)
        .take(window_end.saturating_sub(window_start))
        .map(|entry| {
            Row::new(vec![
                Cell::from(format_file_mode(entry)),
                Cell::from(optional_number(entry.metadata.hard_links)),
                Cell::from(optional_number(entry.metadata.user_id)),
                Cell::from(optional_number(entry.metadata.group_id)),
                Cell::from(panel_entry_size_label(entry)),
                Cell::from(format_modified(entry.modified)),
                Cell::from(panel_entry_display_label(panel, entry)),
            ])
            .style(panel_entry_style(panel, entry, false, skin))
        });
    let header = Row::new(vec![
        "Mode",
        "Links",
        "UID",
        "GID",
        "Size",
        "Modify time",
        "Name",
    ])
    .style(skin.style("core", "header"));
    let table = Table::new(
        rows,
        [
            Constraint::Length(10),
            Constraint::Length(5),
            Constraint::Length(6),
            Constraint::Length(6),
            Constraint::Length(PANEL_SIZE_COL_WIDTH as u16),
            Constraint::Length(12),
            Constraint::Fill(1),
        ],
    )
    .header(header)
    .style(skin.style("core", "_default_"))
    .row_highlight_style(panel_selection_style(panel, active, skin))
    .column_spacing(1);

    let mut table_state = TableState::default();
    table_state.select(Some(selected_row));
    frame.render_stateful_widget(table, area, &mut table_state);
}

fn render_user_panel_entries(
    frame: &mut Frame,
    area: Rect,
    panel: &PanelState,
    active: bool,
    skin: &UiSkin,
    format: &rc_core::UserListingFormat,
) {
    use rc_core::ListingField;
    let (start, end) = panel.visible_window(usize::from(area.height.saturating_sub(1).max(1)), 1);
    let rows = panel.entries[start..end].iter().map(|entry| {
        Row::new(format.columns.iter().map(|column| {
            Cell::from(match column.field {
                ListingField::Name => panel_entry_display_label(panel, entry),
                ListingField::Size => panel_entry_size_label(entry),
                ListingField::Modified => format_modified(entry.modified),
                ListingField::Permissions => format_file_mode(entry),
                ListingField::Links => optional_number(entry.metadata.hard_links),
                ListingField::User => optional_number(entry.metadata.user_id),
                ListingField::Group => optional_number(entry.metadata.group_id),
                ListingField::Inode => optional_number(entry.metadata.inode),
            })
        }))
        .style(panel_entry_style(panel, entry, false, skin))
    });
    let widths = format
        .columns
        .iter()
        .map(|column| column.width.map_or(Constraint::Fill(1), Constraint::Length));
    let table = Table::new(rows, widths)
        .header(
            Row::new(format.columns.iter().map(|c| c.field.label()))
                .style(skin.style("core", "header")),
        )
        .style(skin.style("core", "_default_"))
        .row_highlight_style(panel_selection_style(panel, active, skin))
        .column_spacing(1);
    let mut state = TableState::default();
    state.select(Some(
        panel
            .cursor
            .saturating_sub(start)
            .min(end.saturating_sub(start).saturating_sub(1)),
    ));
    frame.render_stateful_widget(table, area, &mut state);
}

fn panel_entry_display_label(panel: &PanelState, entry: &FileEntry) -> String {
    let marker = if !entry.is_parent() && panel.is_tagged(&entry.path) {
        "*"
    } else {
        " "
    };
    let label = if entry.is_parent() {
        String::from("/..")
    } else if entry.is_dir() {
        format!("/{}/", entry.name)
    } else {
        entry.name.clone()
    };
    format!("{marker}{label}")
}

fn panel_entry_style(
    panel: &PanelState,
    entry: &FileEntry,
    selected: bool,
    skin: &UiSkin,
) -> Style {
    let tagged = !entry.is_parent() && panel.is_tagged(&entry.path);
    let mut style = if tagged {
        skin.style("core", "marked")
    } else {
        skin.style("core", "_default_")
    };
    if !tagged && let Some(group) = panel.file_highlight_group(entry) {
        style = style.patch(skin.style("filehighlight", group));
    }
    if selected {
        style = style.patch(if tagged {
            skin.style("core", "markselect")
        } else {
            skin.style("core", "selected")
        });
    }
    style
}

fn panel_selection_style(panel: &PanelState, active: bool, skin: &UiSkin) -> Style {
    if !active {
        return skin.style("core", "_default_");
    }
    let selected_tagged = panel
        .selected_entry()
        .is_some_and(|entry| !entry.is_parent() && panel.is_tagged(&entry.path));
    if selected_tagged {
        skin.style("core", "markselect")
    } else {
        skin.style("core", "selected")
    }
}

fn optional_number(value: Option<impl ToString>) -> String {
    value.map_or_else(|| String::from("-"), |value| value.to_string())
}

fn format_file_mode(entry: &FileEntry) -> String {
    let Some(mode) = entry.metadata.mode else {
        return String::from("??????????");
    };
    let mut output = String::with_capacity(10);
    output.push(if entry.is_dir() { 'd' } else { '-' });
    output.push(if mode & 0o400 != 0 { 'r' } else { '-' });
    output.push(if mode & 0o200 != 0 { 'w' } else { '-' });
    output.push(special_execute_bit(mode, 0o100, 0o4000, 's', 'S'));
    output.push(if mode & 0o040 != 0 { 'r' } else { '-' });
    output.push(if mode & 0o020 != 0 { 'w' } else { '-' });
    output.push(special_execute_bit(mode, 0o010, 0o2000, 's', 'S'));
    output.push(if mode & 0o004 != 0 { 'r' } else { '-' });
    output.push(if mode & 0o002 != 0 { 'w' } else { '-' });
    output.push(special_execute_bit(mode, 0o001, 0o1000, 't', 'T'));
    output
}

fn special_execute_bit(
    mode: u32,
    execute_bit: u32,
    special_bit: u32,
    special_execute: char,
    special_no_execute: char,
) -> char {
    match (mode & execute_bit != 0, mode & special_bit != 0) {
        (true, true) => special_execute,
        (false, true) => special_no_execute,
        (true, false) => 'x',
        (false, false) => '-',
    }
}

fn render_info_panel(
    frame: &mut Frame,
    area: Rect,
    panel_id: ActivePanel,
    skin: &UiSkin,
    app: &AppState,
) {
    let source_id = panel_id.other();
    let source = &app.panels[source_id.index()];
    let title = format!("Info | {} panel selection", source_id.label());
    let block = panel_block(skin);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let title = fit_single_line(title, usize::from(area.width.saturating_sub(2)));
    render_border_title(frame, area, TitlePosition::TopLeft, &title);

    let mut rows = vec![
        format!("Directory: {}", source.cwd.to_string_lossy()),
        format!("Sort: {}", source.sort_label()),
        format!("Filter: {}", source.filter().display_pattern()),
        format!("Tagged: {}", source.tagged_count()),
        String::new(),
    ];
    match source.selected_entry() {
        Some(entry) => {
            let entry_type = if entry.is_parent() {
                "parent directory"
            } else if entry.is_dir() {
                "directory"
            } else {
                "file"
            };
            rows.extend([
                format!("Name: {}", entry.name),
                format!("Type: {entry_type}"),
                format!("Path: {}", entry.path.to_string_lossy()),
                format!("Mode: {}", format_file_mode(entry)),
                format!("Links: {}", optional_number(entry.metadata.hard_links)),
                format!("UID: {}", optional_number(entry.metadata.user_id)),
                format!("GID: {}", optional_number(entry.metadata.group_id)),
                format!("Inode: {}", optional_number(entry.metadata.inode)),
                format!(
                    "Size: {} ({} bytes)",
                    format_human_size(entry.size),
                    entry.size
                ),
                format!("Modified: {}", format_modified(entry.modified)),
                format!("Accessed: {}", format_modified(entry.metadata.accessed)),
                format!("Changed: {}", format_modified(entry.metadata.changed)),
            ]);
        }
        None if source.loading => rows.push(String::from("Selection: loading...")),
        None => rows.push(String::from("Selection: <none>")),
    }
    rows.push(String::new());
    rows.push(format!("Filesystem: {}", panel_disk_summary(source, app)));

    let width = inner.width as usize;
    let lines: Vec<Line<'_>> = rows
        .into_iter()
        .map(|row| Line::raw(fit_single_line(row, width)))
        .collect();
    frame.render_widget(
        Paragraph::new(lines).style(skin.style("core", "_default_")),
        inner,
    );
}

fn render_quick_view_panel(
    frame: &mut Frame,
    area: Rect,
    panel_id: ActivePanel,
    skin: &UiSkin,
    app: &AppState,
) {
    let state = app.quick_view_state(panel_id);
    let title = match state.path() {
        Some(path) => format!("Quick view | {}", path.to_string_lossy()),
        None => format!("Quick view | {} panel selection", panel_id.other().label()),
    };
    let mut surface_style = skin.style("viewer", "_default_");
    if surface_style.fg.is_none() && surface_style.bg.is_none() {
        surface_style = viewer_theme_surface_style().unwrap_or_default();
    }
    let block = panel_block(skin).style(surface_style);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let title = fit_single_line(title, usize::from(area.width.saturating_sub(2)));
    render_border_title(frame, area, TitlePosition::TopLeft, &title);

    let placeholder = |message: String| {
        Paragraph::new(message)
            .style(surface_style)
            .wrap(Wrap { trim: false })
    };
    match state {
        QuickViewState::Empty => {
            frame.render_widget(placeholder(String::from("<no selection>")), inner);
        }
        QuickViewState::Directory { path } => {
            frame.render_widget(
                placeholder(format!(
                    "<directory>\n{}\n\nSelect a regular file to preview its contents.",
                    path.to_string_lossy()
                )),
                inner,
            );
        }
        QuickViewState::Loading { .. } => {
            frame.render_widget(placeholder(String::from("<loading preview...>")), inner);
        }
        QuickViewState::Failed { error, .. } => {
            frame.render_widget(
                placeholder(format!(
                    "<preview unavailable>\n{}",
                    sanitize_single_line(error)
                )),
                inner,
            );
        }
        QuickViewState::Ready(viewer) => {
            let visible_lines = inner.height.max(1) as usize;
            let content = viewer_window(viewer, visible_lines, inner.width as usize);
            let mut paragraph = Paragraph::new(content).style(surface_style);
            if viewer.wrap && !viewer.hex_mode {
                paragraph = paragraph.wrap(Wrap { trim: false });
            }
            frame.render_widget(paragraph, inner);
        }
    }
}

fn render_viewer(
    frame: &mut Frame,
    area: Rect,
    viewer: &ViewerState,
    skin: &UiSkin,
    state: &AppState,
) {
    frame.render_widget(Clear, area);
    let visible_lines = area.height.saturating_sub(2).max(1) as usize;
    let content_width = area.width.saturating_sub(2) as usize;
    let title = fit_single_line(
        format!(
            "{} | {} {}/{} | wrap:{}",
            viewer.title(),
            if viewer.hex_mode { "row" } else { "line" },
            viewer.current_line_number(),
            viewer.line_count(),
            if viewer.wrap { "on" } else { "off" }
        ),
        area.width.saturating_sub(2) as usize,
    );
    let content = viewer_window(viewer, visible_lines, content_width);
    let mut surface_style = skin.style("viewer", "_default_");
    if surface_style.fg.is_none() && surface_style.bg.is_none() {
        surface_style = viewer_theme_surface_style().unwrap_or_default();
    }
    let border = Block::default()
        .borders(Borders::ALL)
        .border_set(skin.panel_border_set())
        .border_style(skin.style("core", "selected"))
        .style(surface_style);
    let inner = border.inner(area);
    frame.render_widget(border, area);
    render_border_title(frame, area, TitlePosition::TopLeft, &title);
    let updated_on_disk = viewer.updated_on_disk();
    if updated_on_disk || viewer.change_detection_unavailable() {
        let context = if viewer.hex_mode {
            KeyContext::ViewerHex
        } else {
            KeyContext::Viewer
        };
        let mut notice = String::from(if updated_on_disk {
            "Updated on disk"
        } else {
            "Automatic change detection unavailable"
        });
        if let Some(key) = state.keybinding_primary_label(context, AppCommand::ViewerRefresh) {
            notice.push_str(&format!(", press {key} to refresh"));
        }
        if updated_on_disk
            && let Some(key) =
                state.keybinding_primary_label(context, AppCommand::ViewerCopyContents)
        {
            notice.push_str(&format!(", {key} to copy"));
        }
        let notice = fit_single_line(notice, content_width);
        render_border_title(frame, area, TitlePosition::BottomLeft, &notice);
    }
    let mut paragraph = Paragraph::new(content).style(surface_style);
    if viewer.wrap && !viewer.hex_mode {
        paragraph = paragraph.wrap(Wrap { trim: false });
    }
    frame.render_widget(paragraph, inner);
}

fn viewer_window(viewer: &ViewerState, visible_lines: usize, width: usize) -> Text<'static> {
    if viewer.hex_mode {
        hex_viewer_window(viewer, visible_lines, width)
    } else {
        highlighted_viewer_window(viewer, visible_lines)
            .unwrap_or_else(|| plain_viewer_window(viewer, visible_lines, width))
    }
}

fn highlighted_viewer_window(viewer: &ViewerState, visible_lines: usize) -> Option<Text<'static>> {
    let resources = highlight_resources()?;
    let cache_lock = viewer_highlight_cache();
    let mut cache_guard = cache_lock.lock().ok()?;
    let key = viewer_highlight_key(viewer);

    if cache_guard.as_ref().is_none_or(|cached| cached.key != key) {
        *cache_guard = Some(CachedViewerHighlight::new(viewer, resources.as_ref()));
    }
    let cache = cache_guard.as_mut()?;
    let total_lines = viewer.line_count();
    let start = viewer.scroll.min(total_lines.saturating_sub(1));
    let end = start.saturating_add(visible_lines.max(1)).min(total_lines);
    cache.highlight_towards(viewer, end, resources.as_ref());
    cache
        .highlighted_lines
        .get(start..end)
        .map(|lines| Text::from(lines.to_vec()))
}

fn highlight_resources() -> Option<Arc<HighlightResources>> {
    let skin = current_skin();
    let skin_name = skin.name().to_string();
    let cache = HIGHLIGHT_RESOURCES.get_or_init(|| Mutex::new(None));
    let mut cache_guard = cache.lock().ok()?;
    if cache_guard
        .as_ref()
        .is_none_or(|cached| cached.skin_name != skin_name)
    {
        let resources = Arc::new(build_highlight_resources_for_skin(skin.as_ref())?);
        *cache_guard = Some(CachedHighlightResources {
            skin_name,
            resources: Arc::clone(&resources),
        });
        if let Ok(mut viewer_cache) = viewer_highlight_cache().lock() {
            *viewer_cache = None;
        }
        return Some(resources);
    }
    cache_guard
        .as_ref()
        .map(|cached| Arc::clone(&cached.resources))
}

fn build_highlight_resources_for_skin(skin: &UiSkin) -> Option<HighlightResources> {
    let themes = syntect::highlighting::ThemeSet::load_defaults();
    let mut theme = themes
        .themes
        .get("base16-ocean.dark")
        .cloned()
        .or_else(|| themes.themes.values().next().cloned())?;

    let viewer_style = skin.style("viewer", "_default_");
    if let Some(foreground) = viewer_style.fg.and_then(syntect_color_from_ratatui) {
        theme.settings.foreground = Some(foreground);
    }
    if let Some(background) = viewer_style.bg.and_then(syntect_color_from_ratatui) {
        theme.settings.background = Some(background);
    }
    for scope in &mut theme.scopes {
        // Keep syntax foreground accents, but let the viewer surface own the background.
        scope.style.background = None;
    }

    Some(HighlightResources { theme })
}

fn highlight_syntax_set() -> &'static SyntaxSet {
    HIGHLIGHT_SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_nonewlines)
}

fn viewer_syntax<'a>(syntax_set: &'a SyntaxSet, viewer: &ViewerState) -> &'a SyntaxReference {
    let path = viewer.path();
    syntax_set
        .find_syntax_by_extension(
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(""),
        )
        .or_else(|| {
            syntax_set.find_syntax_by_extension(
                path.extension().and_then(|ext| ext.to_str()).unwrap_or(""),
            )
        })
        .or_else(|| {
            // Use the loaded snapshot; syntax detection must not reopen the file on the UI thread.
            viewer
                .text_line(0)
                .filter(|line| line.len() <= VIEWER_HIGHLIGHT_BYTES_PER_FRAME)
                .and_then(|line| syntax_set.find_syntax_by_first_line(line))
        })
        .unwrap_or_else(|| syntax_set.find_syntax_plain_text())
}

fn viewer_theme_surface_style() -> Option<Style> {
    let resources = highlight_resources()?;
    let mut style = Style::default();

    if let Some(background) = resources.theme.settings.background {
        style = style.bg(Color::Rgb(background.r, background.g, background.b));
    }
    if let Some(foreground) = resources.theme.settings.foreground {
        style = style.fg(Color::Rgb(foreground.r, foreground.g, foreground.b));
    }

    Some(style)
}

fn viewer_highlight_key(viewer: &ViewerState) -> ViewerHighlightKey {
    ViewerHighlightKey {
        content_hash: viewer.content_fingerprint(),
        content_len: viewer.content().len(),
        path_hash: viewer.path_fingerprint(),
    }
}

fn viewer_highlight_cache() -> &'static Mutex<Option<CachedViewerHighlight>> {
    VIEWER_HIGHLIGHT_CACHE.get_or_init(|| Mutex::new(None))
}

impl CachedViewerHighlight {
    fn new(viewer: &ViewerState, resources: &HighlightResources) -> Self {
        let syntax_set = highlight_syntax_set();
        let syntax = viewer_syntax(syntax_set, viewer);
        let highlighter = Highlighter::new(&resources.theme);
        let highlight_state = HighlightState::new(&highlighter, ScopeStack::new());

        Self {
            key: viewer_highlight_key(viewer),
            highlighted_lines: Vec::new(),
            parse_state: ParseState::new(syntax),
            highlight_state,
            stopped: false,
        }
    }

    fn highlight_towards(
        &mut self,
        viewer: &ViewerState,
        end: usize,
        resources: &HighlightResources,
    ) {
        if self.stopped || self.highlighted_lines.len() >= end {
            return;
        }
        let started = Instant::now();
        let end = end.min(
            self.highlighted_lines
                .len()
                .saturating_add(VIEWER_HIGHLIGHT_LINES_PER_FRAME),
        );
        let mut remaining_bytes = VIEWER_HIGHLIGHT_BYTES_PER_FRAME;
        let syntax_set = highlight_syntax_set();
        let highlighter = Highlighter::new(&resources.theme);
        while self.highlighted_lines.len() < end
            && started.elapsed() < VIEWER_HIGHLIGHT_TIME_PER_FRAME
        {
            let index = self.highlighted_lines.len();
            let Some(line) = viewer.text_line(index) else {
                return;
            };
            // Sanitization can expand each tab to four bytes. Never feed an
            // oversized line to the parser or resume with an invalid parse state.
            if line.len() > VIEWER_HIGHLIGHT_BYTES_PER_FRAME {
                self.stopped = true;
                return;
            }
            let raw_line = sanitize_text_line(line);
            if raw_line.len() > VIEWER_HIGHLIGHT_BYTES_PER_FRAME {
                self.stopped = true;
                return;
            }
            if raw_line.len() > remaining_bytes {
                return;
            }
            remaining_bytes -= raw_line.len();
            let Ok(operations) = self.parse_state.parse_line(raw_line.as_str(), syntax_set) else {
                self.stopped = true;
                return;
            };
            let spans: Vec<Span<'static>> = HighlightIterator::new(
                &mut self.highlight_state,
                &operations[..],
                raw_line.as_str(),
                &highlighter,
            )
            .map(|(style, text)| Span::styled(text.to_string(), syntect_style(style)))
            .collect();
            self.highlighted_lines.push(Line::from(spans));
        }
    }
}

fn plain_viewer_window(viewer: &ViewerState, visible_lines: usize, width: usize) -> Text<'static> {
    let total_lines = viewer.line_count();
    let start = viewer.scroll.min(total_lines.saturating_sub(1));
    let end = start.saturating_add(visible_lines.max(1)).min(total_lines);

    let lines: Vec<Line<'static>> = (start..end)
        .filter_map(|index| viewer.text_line(index))
        .map(|line| pad_line_to_width(sanitize_text_line(line), width))
        .collect();
    Text::from(lines)
}

fn hex_viewer_window(viewer: &ViewerState, visible_lines: usize, width: usize) -> Text<'static> {
    let total_rows = viewer.line_count();
    let start = viewer.scroll.min(total_rows.saturating_sub(1));
    let end = start.saturating_add(visible_lines.max(1)).min(total_rows);
    let lines: Vec<Line<'static>> = (start..end)
        .filter_map(|row| viewer.hex_line(row))
        .map(|line| pad_line_to_width(line, width))
        .collect();
    Text::from(lines)
}

fn sanitize_text_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for ch in line.chars() {
        if ch == '\t' {
            out.push_str("    ");
        } else if ch.is_control() {
            out.push('.');
        } else {
            out.push(ch);
        }
    }
    out
}

fn pad_line_to_width(mut line: String, width: usize) -> Line<'static> {
    let len = terminal_width(&line);
    if len < width {
        line.push_str(&" ".repeat(width - len));
    }
    Line::from(line)
}

fn syntect_style(style: SyntectStyle) -> Style {
    let mut ratatui_style = Style::default().fg(Color::Rgb(
        style.foreground.r,
        style.foreground.g,
        style.foreground.b,
    ));

    if style.font_style.contains(FontStyle::BOLD) {
        ratatui_style = ratatui_style.add_modifier(Modifier::BOLD);
    }
    if style.font_style.contains(FontStyle::ITALIC) {
        ratatui_style = ratatui_style.add_modifier(Modifier::ITALIC);
    }
    if style.font_style.contains(FontStyle::UNDERLINE) {
        ratatui_style = ratatui_style.add_modifier(Modifier::UNDERLINED);
    }

    ratatui_style
}

fn syntect_color_from_ratatui(color: Color) -> Option<SyntectColor> {
    let (r, g, b) = match color {
        Color::Reset => return None,
        Color::Black => (0, 0, 0),
        Color::Red => (128, 0, 0),
        Color::Green => (0, 128, 0),
        Color::Yellow => (128, 128, 0),
        Color::Blue => (0, 0, 128),
        Color::Magenta => (128, 0, 128),
        Color::Cyan => (0, 128, 128),
        Color::Gray => (192, 192, 192),
        Color::DarkGray => (128, 128, 128),
        Color::LightRed => (255, 0, 0),
        Color::LightGreen => (0, 255, 0),
        Color::LightYellow => (255, 255, 0),
        Color::LightBlue => (0, 0, 255),
        Color::LightMagenta => (255, 0, 255),
        Color::LightCyan => (0, 255, 255),
        Color::White => (255, 255, 255),
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(index) => indexed_color_rgb(index),
    };

    Some(SyntectColor { r, g, b, a: 0xFF })
}

fn indexed_color_rgb(index: u8) -> (u8, u8, u8) {
    const ANSI_16: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (128, 0, 0),
        (0, 128, 0),
        (128, 128, 0),
        (0, 0, 128),
        (128, 0, 128),
        (0, 128, 128),
        (192, 192, 192),
        (128, 128, 128),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (0, 0, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];

    match index {
        0..=15 => ANSI_16[index as usize],
        16..=231 => {
            let level = [0, 95, 135, 175, 215, 255];
            let offset = index - 16;
            let red = level[(offset / 36) as usize];
            let green = level[((offset % 36) / 6) as usize];
            let blue = level[(offset % 6) as usize];
            (red, green, blue)
        }
        232..=255 => {
            let gray = 8u8.saturating_add((index - 232).saturating_mul(10));
            (gray, gray, gray)
        }
    }
}

fn render_dialog_block(frame: &mut Frame, area: Rect, skin: &UiSkin, title: &str) -> Rect {
    let style = skin.style("dialog", "_default_");
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(skin.dialog_border_set())
        .border_style(style)
        .style(style);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    render_border_title(frame, area, TitlePosition::TopLeft, title);
    inner
}

fn render_dialog(
    frame: &mut Frame,
    dialog: &DialogState,
    skin: &UiSkin,
    preview: Option<rc_core::RenMovPreview>,
) {
    let (width, height) = if matches!(&dialog.kind, DialogKind::Find(_) | DialogKind::QuickCd(_)) {
        (FIND_DIALOG_WIDTH, FIND_DIALOG_HEIGHT)
    } else {
        (STANDARD_DIALOG_WIDTH, STANDARD_DIALOG_HEIGHT)
    };
    let area = centered_rect(frame.area(), width, height);
    frame.render_widget(Clear, area);

    let inner = render_dialog_block(frame, area, skin, &dialog.title);
    match &dialog.kind {
        DialogKind::Confirm(confirm) => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2),
                    Constraint::Length(2),
                    Constraint::Length(1),
                ])
                .split(inner);

            frame.render_widget(
                Paragraph::new(confirm.message.as_str())
                    .style(skin.style("dialog", "_default_"))
                    .wrap(Wrap { trim: false })
                    .alignment(Alignment::Center),
                layout[0],
            );

            let ok_style = if confirm.focus == DialogButtonFocus::Ok {
                skin.style("dialog", "dfocus")
            } else {
                skin.style("dialog", "_default_")
            };
            let cancel_style = if confirm.focus == DialogButtonFocus::Cancel {
                skin.style("dialog", "dfocus")
            } else {
                skin.style("dialog", "_default_")
            };

            let buttons = Line::from(vec![
                Span::styled(" [ OK ] ", ok_style),
                Span::raw("  "),
                Span::styled(" [ Cancel ] ", cancel_style),
            ]);
            frame.render_widget(
                Paragraph::new(buttons).alignment(Alignment::Center),
                layout[1],
            );

            frame.render_widget(
                Paragraph::new("Enter accept | Tab switch | Esc cancel")
                    .style(skin.style("core", "disabled"))
                    .alignment(Alignment::Center),
                layout[2],
            );
        }
        DialogKind::Input(input) => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Length(3),
                    Constraint::Length(1),
                ])
                .split(inner);

            frame.render_widget(
                Paragraph::new(input.prompt.as_str()).style(skin.style("dialog", "_default_")),
                layout[0],
            );

            // Single-line inputs edit at the end. Keep the trailing argument
            // visible when a command outgrows the field, including wide text.
            let width = usize::from(layout[1].width.saturating_sub(2));
            let columns = terminal_width(&input.value);
            let value = if columns > width && width > 0 {
                let tail = display_column_slice(&input.value, columns - width + 1, width - 1);
                format!("…{tail}")
            } else {
                input.value.clone()
            };
            frame.render_widget(
                Paragraph::new(value).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_set(skin.panel_border_set())
                        .border_style(skin.style("dialog", "dfocus"))
                        .style(skin.style("core", "input")),
                ),
                layout[1],
            );

            frame.render_widget(
                Paragraph::new("Type text | Enter accept | Backspace delete | Esc cancel")
                    .style(skin.style("core", "disabled")),
                layout[2],
            );
        }
        DialogKind::QuickCd(quick_cd) => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Length(3),
                    Constraint::Min(3),
                    Constraint::Length(2),
                ])
                .split(inner);
            frame.render_widget(
                Paragraph::new("Path or substring:").style(skin.style("dialog", "_default_")),
                layout[0],
            );
            frame.render_widget(
                Paragraph::new(quick_cd.value.as_str()).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_set(skin.panel_border_set())
                        .border_style(skin.style("dialog", "dfocus"))
                        .style(skin.style("core", "input")),
                ),
                layout[1],
            );

            let list_area = layout[2];
            let item_width = list_area.width.saturating_sub(3) as usize;
            let viewport_rows = list_area.height.max(1) as usize;
            let (window_start, window_end) =
                visible_window(quick_cd.suggestions.len(), quick_cd.selected, viewport_rows);
            let items: Vec<ListItem<'_>> = if quick_cd.suggestions.is_empty() {
                vec![ListItem::new(match &quick_cd.search_status {
                    QuickCdSearchStatus::Idle => {
                        "Type to search the current directory, home, and filesystem root"
                    }
                    QuickCdSearchStatus::Searching { .. } => "<searching for directories...>",
                    QuickCdSearchStatus::Complete { .. } => "<no matching directories>",
                    QuickCdSearchStatus::Failed(_) => "<directory search unavailable>",
                })]
            } else {
                quick_cd
                    .suggestions
                    .iter()
                    .skip(window_start)
                    .take(window_end.saturating_sub(window_start))
                    .map(|suggestion| {
                        ListItem::new(fit_single_line(&suggestion.display, item_width))
                    })
                    .collect()
            };
            let list = List::new(items)
                .style(skin.style("dialog", "_default_"))
                .highlight_style(skin.style("dialog", "dfocus"))
                .highlight_symbol(">> ");
            let mut state = ListState::default();
            if !quick_cd.suggestions.is_empty() {
                state.select(Some(
                    quick_cd
                        .selected
                        .saturating_sub(window_start)
                        .min(window_end.saturating_sub(window_start).saturating_sub(1)),
                ));
            }
            frame.render_stateful_widget(list, list_area, &mut state);

            let search_summary = match &quick_cd.search_status {
                QuickCdSearchStatus::Idle => String::from("Enter path or search text"),
                QuickCdSearchStatus::Searching {
                    visited_directories,
                    skipped_directories,
                } => {
                    format!("Searching: {visited_directories} dirs, {skipped_directories} skipped")
                }
                QuickCdSearchStatus::Complete {
                    visited_directories,
                    skipped_directories,
                    truncated,
                } => format!(
                    "{} match(es) · {visited_directories} dirs, {skipped_directories} skipped{}",
                    quick_cd.suggestions.len(),
                    if *truncated { " · bounded" } else { "" }
                ),
                QuickCdSearchStatus::Failed(error) => format!("Search failed: {error}"),
            };
            frame.render_widget(
                Paragraph::new(format!(
                    "{search_summary}\nUp/Down choose | Enter open | Esc cancel"
                ))
                .style(skin.style("core", "disabled"))
                .wrap(Wrap { trim: false }),
                layout[3],
            );
        }
        DialogKind::PairInput(input) => {
            renmov::render_pair_input(frame, inner, skin, input, preview.as_ref());
        }
        DialogKind::Listbox(listbox) => {
            let footer_height = if listbox.footer_hint.is_some() { 2 } else { 1 };
            let overlay = listbox_dialog_layout(frame_area(frame), footer_height);
            let list_area = terminal_rect(overlay.list);
            let footer_area = terminal_rect(overlay.footer);

            let items: Vec<ListItem<'_>> = if listbox.items.is_empty() {
                vec![ListItem::new("<empty>")]
            } else {
                let viewport_rows = list_area.height.max(1) as usize;
                let (window_start, window_end) =
                    visible_window(listbox.items.len(), listbox.selected, viewport_rows);
                let item_width = list_area.width.saturating_sub(3) as usize;
                listbox
                    .items
                    .iter()
                    .skip(window_start)
                    .take(window_end.saturating_sub(window_start))
                    .map(|item| ListItem::new(fit_single_line(item, item_width)))
                    .collect()
            };
            let list = List::new(items)
                .style(skin.style("dialog", "_default_"))
                .highlight_style(skin.style("dialog", "dfocus"))
                .highlight_symbol(">> ");

            let mut state = ListState::default();
            if !listbox.items.is_empty() {
                let viewport_rows = list_area.height.max(1) as usize;
                let (window_start, window_end) =
                    visible_window(listbox.items.len(), listbox.selected, viewport_rows);
                let selected_row = listbox
                    .selected
                    .saturating_sub(window_start)
                    .min(window_end.saturating_sub(window_start).saturating_sub(1));
                state.select(Some(selected_row));
            }
            frame.render_stateful_widget(list, list_area, &mut state);

            frame.render_widget(
                Paragraph::new(
                    listbox
                        .footer_hint
                        .as_deref()
                        .unwrap_or("Up/Down move | Enter accept | Esc cancel"),
                )
                .style(skin.style("core", "disabled"))
                .wrap(Wrap { trim: false }),
                footer_area,
            );
        }
        DialogKind::Find(find) => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(7), Constraint::Length(2)])
                .split(inner);
            let normal = skin.style("dialog", "_default_");
            let focused = skin.style("dialog", "dfocus");
            let input = skin.style("core", "input");
            let row = |field: FindDialogField, label: &str, value: String| {
                let is_focused = find.focus == field;
                Line::from(vec![
                    Span::styled(if is_focused { "> " } else { "  " }, focused),
                    Span::styled(
                        format!("{label:<21}"),
                        if is_focused { focused } else { normal },
                    ),
                    Span::styled(value, if is_focused { focused } else { input }),
                ])
            };
            let rows = vec![
                row(
                    FindDialogField::StartDirectory,
                    "Starting directory",
                    find.start_directory.clone(),
                ),
                row(
                    FindDialogField::FilenamePattern,
                    "Filename pattern",
                    if find.filename_pattern.is_empty() {
                        String::from("<all files>")
                    } else {
                        find.filename_pattern.clone()
                    },
                ),
                row(
                    FindDialogField::NameMode,
                    "Pattern mode",
                    find.name_mode.label().to_string(),
                ),
                row(
                    FindDialogField::CaseSensitive,
                    "Case sensitive",
                    checkbox_label(find.case_sensitive),
                ),
                row(
                    FindDialogField::ContentPattern,
                    "Containing text",
                    if find.content_pattern.is_empty() {
                        String::from("<disabled>")
                    } else {
                        find.content_pattern.clone()
                    },
                ),
                row(
                    FindDialogField::WholeWord,
                    "Whole words",
                    checkbox_label(find.whole_word),
                ),
                row(
                    FindDialogField::IgnoredDirectories,
                    "Ignore dirs (comma)",
                    if find.ignored_directories.is_empty() {
                        String::from("<none>")
                    } else {
                        find.ignored_directories.clone()
                    },
                ),
            ];
            frame.render_widget(Paragraph::new(rows).style(normal), layout[0]);
            frame.render_widget(
                Paragraph::new(
                    "Tab/Up/Down field | Space toggle | F2 tree picker\nEnter search | Esc cancel | Empty filename matches all",
                )
                .style(skin.style("core", "disabled")),
                layout[1],
            );
        }
        DialogKind::Filter(filter) => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(2)])
                .split(inner);
            let normal = skin.style("dialog", "_default_");
            let focused = skin.style("dialog", "dfocus");
            let input = skin.style("core", "input");
            let row = |field: FilterDialogField, label: &str, value: String| {
                let is_focused = filter.focus == field;
                Line::from(vec![
                    Span::styled(if is_focused { "> " } else { "  " }, focused),
                    Span::styled(
                        format!("{label:<17}"),
                        if is_focused { focused } else { normal },
                    ),
                    Span::styled(value, if is_focused { focused } else { input }),
                ])
            };
            let pattern = if filter.pattern.is_empty() {
                String::from(if filter.require_pattern {
                    "<required>"
                } else {
                    "<disabled>"
                })
            } else {
                filter.pattern.clone()
            };
            let mode = match filter.name_mode {
                FindNameMode::Glob => "shell pattern",
                FindNameMode::Regex => "regular expression",
            };
            let rows = vec![
                row(FilterDialogField::Pattern, "Pattern", pattern),
                row(
                    FilterDialogField::FilesOnly,
                    "Files only",
                    checkbox_label(filter.files_only),
                ),
                row(
                    FilterDialogField::NameMode,
                    "Pattern mode",
                    mode.to_string(),
                ),
                row(
                    FilterDialogField::CaseSensitive,
                    "Case sensitive",
                    checkbox_label(filter.case_sensitive),
                ),
            ];
            frame.render_widget(Paragraph::new(rows).style(normal), layout[0]);
            frame.render_widget(
                Paragraph::new(if filter.require_pattern {
                    "Tab/Up/Down field | Space toggle\nEnter apply | Esc cancel | Pattern required"
                } else {
                    "Tab/Up/Down field | Space toggle\nEnter apply | Esc cancel | Empty pattern disables"
                })
                .style(skin.style("core", "disabled")),
                layout[1],
            );
        }
    }
}

fn checkbox_label(checked: bool) -> String {
    if checked {
        String::from("[x]")
    } else {
        String::from("[ ]")
    }
}

fn render_jobs_screen(frame: &mut Frame, state: &AppState, skin: &UiSkin) {
    let (width, height) = state.jobs_dialog_size();
    let area = centered_rect(frame.area(), width, height);
    frame.render_widget(Clear, area);

    let inner = render_dialog_block(frame, area, skin, "Jobs");

    let header = Row::new(vec![
        Cell::from("id"),
        Cell::from("kind"),
        Cell::from("status"),
        Cell::from("progress"),
        Cell::from("current"),
        Cell::from("error"),
    ])
    .style(skin.style("core", "header"));

    let rows: Vec<Row<'_>> = if state.jobs.jobs().is_empty() {
        vec![Row::new(vec![
            Cell::from("-"),
            Cell::from("-"),
            Cell::from("empty"),
            Cell::from("-"),
            Cell::from("-"),
            Cell::from("-"),
        ])]
    } else {
        state.jobs.jobs().iter().map(job_row).collect()
    };

    let cancel = state
        .keybinding_joined_label(KeyContext::Jobs, AppCommand::CancelJob, " / ", 1)
        .unwrap_or_else(|| String::from("Alt-J"));
    let close = state
        .keybinding_joined_label(KeyContext::Jobs, AppCommand::CloseJobsScreen, " / ", 2)
        .unwrap_or_else(|| String::from("Esc/q"));
    let table = Table::new(
        rows,
        [
            Constraint::Length(5),
            Constraint::Length(8),
            Constraint::Length(10),
            Constraint::Length(20),
            Constraint::Length(20),
            Constraint::Min(10),
        ],
    )
    .header(header)
    .style(skin.style("dialog", "_default_"))
    .row_highlight_style(skin.style("core", "selected"))
    .highlight_symbol(">> ");
    let [hints, inner] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);
    let shortcuts = format!("Up/Down select | Enter output | {cancel} cancel | {close} close");
    frame.render_widget(Paragraph::new(shortcuts), hints);

    let mut table_state = TableState::default();
    if !state.jobs.jobs().is_empty() {
        table_state.select(Some(state.jobs_cursor));
    }
    frame.render_stateful_widget(table, inner, &mut table_state);
}

fn render_find_results_screen(
    frame: &mut Frame,
    app: &AppState,
    results: &FindResultsState,
    skin: &UiSkin,
) {
    let screen_layout = find_results_layout(frame_area(frame));
    let area = terminal_rect(screen_layout.outer);
    frame.render_widget(Clear, area);

    let mut title_flags = vec![results.status.label()];
    if results
        .report
        .as_ref()
        .is_some_and(|report| report.truncated)
    {
        title_flags.push("limit reached");
    }
    if results
        .report
        .as_ref()
        .is_some_and(|report| report.issue_count > 0)
    {
        title_flags.push("read errors");
    }
    let title = format!(
        "Find results: '{}' ({}) | {}",
        results.spec.display_pattern(),
        results.entries.len(),
        title_flags.join(", ")
    );
    render_dialog_block(frame, area, skin, &title);

    let summary_area = terminal_rect(screen_layout.header);
    let list_area = terminal_rect(screen_layout.list);
    let footer_area = terminal_rect(screen_layout.footer);

    let mut summary = vec![Line::from(format!(
        "Root: {} | {} | {}",
        results.spec.start_dir.to_string_lossy(),
        results.spec.name_mode.label(),
        if results.spec.case_sensitive {
            "case-sensitive"
        } else {
            "case-insensitive"
        }
    ))];
    let detail = match (&results.status, results.report.as_ref()) {
        (FindResultsStatus::Failed(message), _) => format!("Error: {message}"),
        (_, Some(report)) if report.issue_count > 0 => {
            let first = report.issues.first().map_or_else(
                || String::from("details unavailable"),
                |issue| {
                    format!(
                        "{}: {} ({})",
                        issue.kind.label(),
                        issue.message,
                        issue.path.to_string_lossy()
                    )
                },
            );
            format!("Skipped {} item(s); {first}", report.issue_count)
        }
        (_, Some(report)) if report.truncated => {
            format!(
                "Stopped at the configured {}-result limit",
                report.matched_entries
            )
        }
        _ => String::new(),
    };
    summary.push(Line::from(detail));
    frame.render_widget(
        Paragraph::new(summary).style(skin.style("dialog", "_default_")),
        summary_area,
    );

    let items: Vec<ListItem<'_>> = if results.entries.is_empty() {
        if results.is_active() {
            vec![ListItem::new("<searching...>")]
        } else {
            vec![ListItem::new("<no matches>")]
        }
    } else {
        let viewport_rows = list_area.height.max(1) as usize;
        let (window_start, window_end) =
            visible_window(results.entries.len(), results.cursor, viewport_rows);
        results
            .entries
            .iter()
            .skip(window_start)
            .take(window_end.saturating_sub(window_start))
            .map(|entry| {
                let mut label = entry
                    .path
                    .strip_prefix(&results.spec.start_dir)
                    .unwrap_or(&entry.path)
                    .to_string_lossy()
                    .into_owned();
                if entry.is_dir && !label.ends_with('/') {
                    label.push('/');
                }
                ListItem::new(label)
            })
            .collect()
    };
    let list = List::new(items)
        .style(skin.style("dialog", "_default_"))
        .highlight_style(skin.style("core", "selected"))
        .highlight_symbol(">> ");
    let mut state = ListState::default();
    if !results.entries.is_empty() {
        let viewport_rows = list_area.height.max(1) as usize;
        let (window_start, window_end) =
            visible_window(results.entries.len(), results.cursor, viewport_rows);
        let selected_row = results
            .cursor
            .saturating_sub(window_start)
            .min(window_end.saturating_sub(window_start).saturating_sub(1));
        state.select(Some(selected_row));
    }
    frame.render_stateful_widget(list, list_area, &mut state);

    let open = app
        .keybinding_primary_label(KeyContext::FindResults, AppCommand::FindResultsOpenEntry)
        .unwrap_or("Enter")
        .to_string();
    let panelize = app
        .keybinding_primary_label(KeyContext::FindResults, AppCommand::FindResultsPanelize)
        .unwrap_or("F5")
        .to_string();
    let again = app
        .keybinding_primary_label(KeyContext::FindResults, AppCommand::FindResultsAgain)
        .unwrap_or("F4")
        .to_string();
    let pause = app
        .keybinding_primary_label(KeyContext::FindResults, AppCommand::FindResultsTogglePause)
        .unwrap_or("F6")
        .to_string();
    let cancel = app
        .keybinding_joined_label(KeyContext::FindResults, AppCommand::CancelJob, " / ", 1)
        .unwrap_or_else(|| String::from("Alt-J"));
    let close = app
        .keybinding_joined_label(
            KeyContext::FindResults,
            AppCommand::CloseFindResults,
            " / ",
            2,
        )
        .unwrap_or_else(|| String::from("Esc/q"));
    frame.render_widget(
        Paragraph::new(format!(
            "{open} locate | {again} again | {panelize} panelize | {pause} pause/continue\nUp/Down/PgUp/PgDn move | {cancel} cancel exact search | {close} close"
        ))
        .style(skin.style("core", "disabled")),
        footer_area,
    );
}

fn render_tree_screen(frame: &mut Frame, app: &AppState, tree: &TreeState, skin: &UiSkin) {
    let screen_layout = tree_layout(frame_area(frame));
    let area = terminal_rect(screen_layout.outer);
    frame.render_widget(Clear, area);

    let state_label = match tree.load_state() {
        TreeLoadState::Loading => String::from(" | loading..."),
        TreeLoadState::Ready(summary) => {
            let mut labels = Vec::new();
            if summary.depth_limit_reached {
                labels.push("depth limit");
            }
            if summary.entry_limit_reached {
                labels.push("entry limit");
            }
            if summary.skipped_items > 0 {
                labels.push("read errors");
            }
            if labels.is_empty() {
                String::new()
            } else {
                format!(" | {}", labels.join(", "))
            }
        }
        TreeLoadState::Canceled => String::from(" | canceled"),
        TreeLoadState::Failed(_) => String::from(" | failed"),
    };
    let title = format!(
        "Directory tree ({}){state_label} | {}",
        tree.entries().len(),
        tree.navigation_mode().label()
    );
    render_dialog_block(frame, area, skin, &title);

    let root_area = terminal_rect(screen_layout.header);
    let list_area = terminal_rect(screen_layout.list);
    let footer_area = terminal_rect(screen_layout.footer);

    let mut root = format!("Root: {}", tree.root().to_string_lossy());
    match tree.load_state() {
        TreeLoadState::Ready(summary) if summary.skipped_items > 0 => {
            root.push_str(&format!(
                " | skipped {} unreadable item(s)",
                summary.skipped_items
            ));
        }
        TreeLoadState::Failed(message) => root.push_str(&format!(" | Error: {message}")),
        _ => {}
    }
    let root = fit_single_line(root, root_area.width as usize);
    frame.render_widget(
        Paragraph::new(root).style(skin.style("dialog", "_default_")),
        root_area,
    );

    let visible_count = tree.visible_entry_count();
    let visible_cursor = tree.visible_cursor();
    let items: Vec<ListItem<'_>> = if visible_count == 0 {
        vec![ListItem::new("<empty tree>")]
    } else {
        let viewport_rows = list_area.height.max(1) as usize;
        let (window_start, window_end) =
            visible_window(visible_count, visible_cursor, viewport_rows);
        tree.visible_entries()
            .skip(window_start)
            .take(window_end.saturating_sub(window_start))
            .map(|entry| {
                let name = if entry.depth == 0 {
                    entry.path.to_string_lossy().into_owned()
                } else {
                    let leaf = path_leaf_label(&entry.path);
                    format!("{}{leaf}/", "  ".repeat(entry.depth))
                };
                ListItem::new(name)
            })
            .collect()
    };
    let list = List::new(items)
        .style(skin.style("dialog", "_default_"))
        .highlight_style(skin.style("core", "selected"))
        .highlight_symbol(">> ");
    let mut state = ListState::default();
    if visible_count > 0 {
        let viewport_rows = list_area.height.max(1) as usize;
        let (window_start, window_end) =
            visible_window(visible_count, visible_cursor, viewport_rows);
        let selected_row = visible_cursor
            .saturating_sub(window_start)
            .min(window_end.saturating_sub(window_start).saturating_sub(1));
        state.select(Some(selected_row));
    }
    frame.render_stateful_widget(list, list_area, &mut state);

    let open = app
        .keybinding_primary_label(KeyContext::Tree, AppCommand::TreeOpenEntry)
        .unwrap_or("Enter")
        .to_string();
    let close = app
        .keybinding_joined_label(KeyContext::Tree, AppCommand::CloseTree, " / ", 2)
        .unwrap_or_else(|| String::from("Esc/q"));
    let rescan = app
        .keybinding_primary_label(KeyContext::Tree, AppCommand::TreeRescan)
        .unwrap_or("F2");
    let forget = app
        .keybinding_primary_label(KeyContext::Tree, AppCommand::TreeForget)
        .unwrap_or("F3");
    let mode = app
        .keybinding_primary_label(KeyContext::Tree, AppCommand::TreeToggleNavigation)
        .unwrap_or("F4");
    let copy = app
        .keybinding_primary_label(KeyContext::Tree, AppCommand::TreeCopy)
        .unwrap_or("F5");
    let move_directory = app
        .keybinding_primary_label(KeyContext::Tree, AppCommand::TreeMove)
        .unwrap_or("F6");
    let mkdir = app
        .keybinding_primary_label(KeyContext::Tree, AppCommand::TreeMkdir)
        .unwrap_or("F7");
    let delete = app
        .keybinding_primary_label(KeyContext::Tree, AppCommand::TreeDelete)
        .unwrap_or("F8");
    let search_next = app
        .keybinding_primary_label(KeyContext::Tree, AppCommand::TreeSearchNext)
        .unwrap_or("C-s");
    let search = if tree.search_query().is_empty() {
        String::from("Search: <empty>")
    } else {
        format!("Search: {}", tree.search_query())
    };
    let footer_width = footer_area.width as usize;
    let action_hints = fit_single_line(
        format!(
            "{rescan} scan | {forget} forget | {mode} mode | {copy} copy | {move_directory} move | {mkdir} mkdir | {delete} delete"
        ),
        footer_width,
    );
    let navigation_hints = fit_single_line(
        format!(
            "{search} | arrows navigate | {search_next} next | Backspace edit | {open} open | {close} close"
        ),
        footer_width,
    );
    frame.render_widget(
        Paragraph::new(vec![Line::from(action_hints), Line::from(navigation_hints)])
            .style(skin.style("core", "disabled")),
        footer_area,
    );
}

fn render_hotlist_screen(frame: &mut Frame, app: &AppState, skin: &UiSkin) {
    let screen_layout = hotlist_layout(frame_area(frame));
    let area = terminal_rect(screen_layout.outer);
    frame.render_widget(Clear, area);

    let hotlist = app.hotlist();
    let title = format!("Directory hotlist ({})", hotlist.len());
    render_dialog_block(frame, area, skin, &title);

    let list_area = terminal_rect(screen_layout.list);
    let footer_area = terminal_rect(screen_layout.footer);

    let items: Vec<ListItem<'_>> = if hotlist.is_empty() {
        vec![ListItem::new("<empty hotlist>")]
    } else {
        let viewport_rows = list_area.height.max(1) as usize;
        let viewport_width = list_area.width.saturating_sub(3) as usize;
        let (window_start, window_end) =
            visible_window(hotlist.len(), app.hotlist_cursor, viewport_rows);
        hotlist
            .iter()
            .skip(window_start)
            .take(window_end.saturating_sub(window_start))
            .map(|entry| {
                ListItem::new(fit_single_line(
                    format!("{}  —  {}", entry.label, entry.path.to_string_lossy()),
                    viewport_width,
                ))
            })
            .collect()
    };
    let list = List::new(items)
        .style(skin.style("dialog", "_default_"))
        .highlight_style(skin.style("core", "selected"))
        .highlight_symbol(">> ");

    let mut state = ListState::default();
    if !hotlist.is_empty() {
        let viewport_rows = list_area.height.max(1) as usize;
        let (window_start, window_end) =
            visible_window(hotlist.len(), app.hotlist_cursor, viewport_rows);
        let selected_row = app
            .hotlist_cursor
            .saturating_sub(window_start)
            .min(window_end.saturating_sub(window_start).saturating_sub(1));
        state.select(Some(selected_row));
    }
    frame.render_stateful_widget(list, list_area, &mut state);

    let open = app
        .keybinding_primary_label(KeyContext::Hotlist, AppCommand::HotlistOpenEntry)
        .unwrap_or("Enter")
        .to_string();
    let add = app
        .keybinding_primary_label(KeyContext::Hotlist, AppCommand::HotlistAddCurrentDirectory)
        .unwrap_or("a")
        .to_string();
    let edit = app
        .keybinding_joined_label(
            KeyContext::Hotlist,
            AppCommand::HotlistEditSelected,
            " / ",
            2,
        )
        .unwrap_or_else(|| String::from("e / F4"));
    let remove = app
        .keybinding_joined_label(
            KeyContext::Hotlist,
            AppCommand::HotlistRemoveSelected,
            " / ",
            2,
        )
        .unwrap_or_else(|| String::from("d/delete"));
    let close = app
        .keybinding_joined_label(KeyContext::Hotlist, AppCommand::CloseHotlist, " / ", 2)
        .unwrap_or_else(|| String::from("Esc/q"));
    frame.render_widget(
        Paragraph::new(format!(
            "{open} open | {add} add | {edit} edit | {remove} remove | {close} close"
        ))
        .style(skin.style("core", "disabled")),
        footer_area,
    );
}

fn render_menu_overlay(frame: &mut Frame, state: &AppState, menu: &MenuState, skin: &UiSkin) {
    let layout = state.menu_popup_layout(menu, frame_area(frame));
    let popup = terminal_rect(layout.outer);
    if popup.width == 0 || popup.height < 2 {
        return;
    }

    frame.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(skin.dialog_border_set())
        .border_style(skin.style("menu", "_default_"))
        .style(skin.style("menu", "_default_"));
    let inner = terminal_rect(layout.list);
    frame.render_widget(block, popup);

    // Reserve one column for the list highlight symbol.
    let content_width = inner.width.saturating_sub(1) as usize;
    let items: Vec<ListItem<'_>> = menu
        .active_entries()
        .iter()
        .skip(layout.first_entry)
        .take(usize::from(inner.height))
        .map(|entry| {
            if !entry.selectable && entry.label.is_empty() {
                let line = "-".repeat(content_width.max(1));
                return ListItem::new(line);
            }

            let entry_style = if entry.is_implemented() {
                skin.style("menu", "_default_")
            } else {
                skin.style("menu", "menuinactive")
            };
            let shortcut = state.menu_entry_shortcut_label(entry);
            if shortcut.is_empty() {
                return ListItem::new(entry.label).style(entry_style);
            }

            let label_width = terminal_width(entry.label);
            let shortcut_width = terminal_width(&shortcut);
            let spacing = content_width
                .saturating_sub(label_width.saturating_add(shortcut_width))
                .max(1);
            ListItem::new(format!(
                "{}{}{}",
                entry.label,
                " ".repeat(spacing),
                shortcut
            ))
            .style(entry_style)
        })
        .collect();
    let list = List::new(items)
        .style(skin.style("menu", "_default_"))
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(" ");
    let mut state = ListState::default();
    if !menu.active_entries().is_empty() {
        state.select(Some(menu.selected_entry - layout.first_entry));
    }
    frame.render_stateful_widget(list, inner, &mut state);
}

fn render_settings_screen(frame: &mut Frame, settings: &SettingsScreenState, skin: &UiSkin) {
    let area = centered_rect(frame.area(), 82, 20);
    frame.render_widget(Clear, area);

    let inner = render_dialog_block(frame, area, skin, &format!("Options - {}", settings.title));

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(inner);

    let items: Vec<ListItem<'_>> = if settings.entries.is_empty() {
        vec![ListItem::new("<empty>")]
    } else {
        settings
            .entries
            .iter()
            .map(|item| ListItem::new(item.text()))
            .collect()
    };
    let list = List::new(items)
        .style(skin.style("dialog", "_default_"))
        .highlight_style(skin.style("dialog", "dfocus"))
        .highlight_symbol(">> ");
    let mut state = ListState::default();
    if !settings.entries.is_empty() {
        state.select(Some(settings.selected_entry));
    }
    frame.render_stateful_widget(list, layout[0], &mut state);

    frame.render_widget(
        Paragraph::new("Up/Down move | Enter apply | Esc close")
            .style(skin.style("core", "disabled")),
        layout[1],
    );
}

fn render_help_screen(frame: &mut Frame, app: &AppState, help: &HelpState, skin: &UiSkin) {
    let (width, height) = app.help_dialog_size();
    let area = centered_rect(frame.area(), width, height);
    frame.render_widget(Clear, area);

    let title = format!("Help - {}", help.current_title());
    let inner = render_dialog_block(frame, area, skin, &title);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(inner);

    let base_style = skin.style("dialog", "_default_");
    let link_style = skin.style("menu", "menuhot");
    let selected_link_style = skin.style("dialog", "dfocus");
    let selected_link = help.selected_link();
    let lines: Vec<Line<'_>> = help
        .lines()
        .iter()
        .map(|line| {
            let spans = line
                .spans
                .iter()
                .map(|span| match span {
                    HelpSpan::Text(text) => Span::styled(text.as_str(), base_style),
                    HelpSpan::Link { label, link_index } => {
                        let style = if selected_link == Some(*link_index) {
                            selected_link_style
                        } else {
                            link_style
                        };
                        Span::styled(label.as_str(), style)
                    }
                })
                .collect::<Vec<_>>();
            Line::from(spans)
        })
        .collect();
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .style(base_style)
            .scroll((help.scroll() as u16, 0))
            .wrap(Wrap { trim: false }),
        layout[0],
    );

    let link_cycle = keybinding_joined_or(
        app,
        KeyContext::Help,
        AppCommand::HelpLinkNext,
        "Tab/Shift-Tab",
        2,
    );
    let follow = keybinding_joined_or(
        app,
        KeyContext::Help,
        AppCommand::HelpFollowLink,
        "Enter",
        2,
    );
    let index = keybinding_joined_or(app, KeyContext::Help, AppCommand::HelpIndex, "F2/c", 2);
    let back = keybinding_joined_or(app, KeyContext::Help, AppCommand::HelpBack, "F3/Left", 3);
    let node_cycle = format!(
        "{}/{}",
        keybinding_primary_or(app, KeyContext::Help, AppCommand::HelpNodeNext, "n"),
        keybinding_primary_or(app, KeyContext::Help, AppCommand::HelpNodePrev, "p")
    );
    let close = keybinding_joined_or(app, KeyContext::Help, AppCommand::CloseHelp, "Esc/F10", 2);

    frame.render_widget(
        Paragraph::new(format!(
            "{link_cycle} link | {follow} follow | {index} index | {back} back | {node_cycle} node | {close} close"
        ))
        .style(skin.style("core", "disabled")),
        layout[1],
    );
}

fn panel_entry_size_label(entry: &FileEntry) -> String {
    if entry.is_parent() {
        return String::from("UP--DIR");
    }
    format_human_size_compact(entry.size)
}

fn panel_selection_summary(state: &SelectionSizeState) -> String {
    match state {
        SelectionSizeState::Empty => String::new(),
        SelectionSizeState::Calculating { selected_items } => {
            format!(
                "Calculating size of {selected_items} {}...",
                item_label(*selected_items)
            )
        }
        SelectionSizeState::Ready {
            selected_items,
            apparent_bytes,
            unreadable_entries: 0,
        } => format!(
            "{} in {selected_items} {}",
            format_human_size(*apparent_bytes),
            item_label(*selected_items)
        ),
        SelectionSizeState::Ready {
            selected_items,
            apparent_bytes,
            unreadable_entries,
        } => format!(
            "{} in {selected_items} {} (partial: {unreadable_entries} unreadable)",
            format_human_size(*apparent_bytes),
            item_label(*selected_items)
        ),
        SelectionSizeState::Failed {
            selected_items,
            error,
        } => format!(
            "Size unavailable for {selected_items} {}: {error}",
            item_label(*selected_items)
        ),
    }
}

fn item_label(count: usize) -> &'static str {
    if count == 1 { "item" } else { "items" }
}

fn panel_disk_summary(panel: &PanelState, _app: &AppState) -> String {
    let Some(disk_usage) = panel.disk_usage else {
        return String::from("- / - (-%)");
    };
    let free = disk_usage.free_bytes;
    let total = disk_usage.total_bytes;
    if total == 0 {
        return String::from("0b / 0b (0%)");
    }
    let percent = free.saturating_mul(100) / total;
    format!(
        "{} / {} ({}%)",
        format_human_size(free),
        format_human_size(total),
        percent
    )
}

fn format_modified(modified: Option<SystemTime>) -> String {
    modified
        .and_then(|time| {
            let local = Zoned::try_from(time).ok()?;
            let format = if SystemTime::now()
                .duration_since(time)
                .is_ok_and(|age| age > Duration::from_hours(365 * 24))
            {
                "%b %Y"
            } else {
                "%b %e %H:%M"
            };
            Some(local.strftime(format).to_string())
        })
        .unwrap_or_default()
}

fn format_human_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["b", "kb", "Mb", "Gb", "Tb", "Pb"];
    format_human_size_with_units(bytes, &UNITS)
}

fn format_human_size_compact(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["", "k", "M", "G", "T", "P"];
    format_human_size_with_units(bytes, &UNITS)
}

fn format_human_size_with_units(bytes: u64, units: &[&str; 6]) -> String {
    if bytes == 0 {
        return format!("0{}", units[0]);
    }

    let mut value = bytes as f64;
    let mut unit_index = 0usize;
    while value >= 1024.0 && unit_index < units.len() - 1 {
        value /= 1024.0;
        unit_index += 1;
    }

    if unit_index == 0 {
        format!("{bytes}{}", units[0])
    } else if unit_index == 1 && value >= 10.0 {
        format!("{}{}", value.round() as u64, units[unit_index])
    } else {
        format!(
            "{}{}",
            trim_trailing_decimal(format!("{value:.2}")),
            units[unit_index]
        )
    }
}

fn trim_trailing_decimal(mut value: String) -> String {
    while value.ends_with('0') {
        value.pop();
    }
    if value.ends_with('.') {
        value.pop();
    }
    value
}

fn path_leaf_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn job_row(job: &JobRecord) -> Row<'_> {
    let status = match job.status {
        JobStatus::Queued => "queued",
        JobStatus::Running => "running",
        JobStatus::Succeeded => "ok",
        JobStatus::Canceled => "canceled",
        JobStatus::Failed => "failed",
    };
    let progress = job
        .progress
        .as_ref()
        .map(|progress| {
            format!(
                "{}% {}/{}",
                progress.percent(),
                progress.items_done,
                progress.items_total
            )
        })
        .unwrap_or_else(|| String::from("-"));
    let current = job
        .progress
        .as_ref()
        .and_then(|progress| progress.current_path.as_deref())
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("-"));
    let error = job
        .last_error
        .as_ref()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| String::from("-"));

    Row::new(vec![
        Cell::from(job.id.to_string()),
        Cell::from(job.kind.label()),
        Cell::from(status),
        Cell::from(progress),
        Cell::from(current),
        Cell::from(error),
    ])
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    terminal_rect(centered_overlay_rect(screen_rect(area), width, height))
}

fn screen_rect(area: Rect) -> ScreenRect {
    ScreenRect::new(area.x, area.y, area.width, area.height)
}

fn frame_area(frame: &Frame<'_>) -> ScreenRect {
    screen_rect(frame.area())
}

fn terminal_rect(area: ScreenRect) -> Rect {
    Rect::new(area.x, area.y, area.width, area.height)
}

#[cfg(test)]
mod tests {
    mod mouse_tests;

    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::{Buffer, Cell, CellWidth};
    use rc_core::{
        AppCommand, AppState, BackgroundEvent, FileEntryKind, FileEntryMetadata, JobError,
        JobEvent, JobRequest, PanelCommand, WorkerCommand, build_tree_ready_event,
        execute_worker_job, measure_selection_size, refresh_panel_event,
    };
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn render_to_buffer(state: &AppState, width: u16, height: u16) -> Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("test backend should initialize");
        terminal
            .draw(|frame| render(frame, state))
            .expect("render should succeed");
        terminal.backend().buffer().clone()
    }

    fn render_to_text(state: &AppState, width: u16, height: u16) -> String {
        let buffer = render_to_buffer(state, width, height);
        buffer_to_text(&buffer)
    }

    #[cfg(unix)]
    fn open_command_line_for_test(app: &mut AppState) {
        app.open_command_line();
        let request = app
            .take_pending_shell_resolution_request()
            .expect("shell resolution should be queued");
        app.handle_shell_resolution_response(rc_core::resolve_shell_request_blocking(request));
        assert!(app.command_line_session().is_some());
    }

    fn render_panel_topline(titles: PanelToplineTitles, interior_width: u16) -> Buffer {
        let backend = TestBackend::new(interior_width.saturating_add(2), 2);
        let mut terminal = Terminal::new(backend).expect("test backend should initialize");
        terminal
            .draw(|frame| {
                let area = frame.area();
                frame.render_widget(Block::default().borders(Borders::ALL), area);
                render_panel_topline_titles(frame, area, titles.clone());
            })
            .expect("topline should render");
        terminal.backend().buffer().clone()
    }

    fn buffer_to_text(buffer: &Buffer) -> String {
        let area = buffer.area;
        let mut out = String::new();
        for y in 0..area.height {
            for x in 0..area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn first_cell_for_text<'a>(buffer: &'a Buffer, text: &str) -> Option<&'a Cell> {
        let area = buffer.area;
        for y in 0..area.height {
            let mut row = String::new();
            for x in 0..area.width {
                row.push_str(buffer[(x, y)].symbol());
            }
            if let Some(column) = row.find(text) {
                return Some(&buffer[(column as u16, y)]);
            }
        }
        None
    }

    fn drain_background(state: &mut AppState) {
        loop {
            let mut progressed = false;

            let worker_commands = state.take_pending_worker_commands();
            if !worker_commands.is_empty() {
                progressed = true;
            }
            for command in worker_commands {
                match command {
                    WorkerCommand::Run(job) => {
                        let job = *job;
                        let job_id = job.id;
                        let (event_tx, event_rx) = mpsc::channel();
                        match &job.request {
                            JobRequest::ProbeFileType { .. }
                            | JobRequest::LoadActionViewer { .. } => {
                                let (background_tx, background_rx) = std::sync::mpsc::channel();
                                if matches!(job.request, JobRequest::ProbeFileType { .. }) {
                                    rc_core::execute_file_type_probe(
                                        job,
                                        &event_tx,
                                        &background_tx,
                                    );
                                } else {
                                    rc_core::execute_action_viewer(job, &event_tx, &background_tx);
                                }
                                for event in background_rx.try_iter() {
                                    state.handle_background_event(event);
                                }
                            }
                            JobRequest::RefreshPanel {
                                panel,
                                cwd,
                                source,
                                sort_mode,
                                filename_encoding,
                                filter,
                                show_hidden_files,
                                cached_panelized_entries,
                                home_directory,
                                request_id,
                            } => {
                                let _ = event_tx.send(JobEvent::Started { id: job_id });
                                let cancel_flag = job.cancel_flag();
                                state.handle_background_event(refresh_panel_event(
                                    rc_core::PanelRefreshStreamRequest {
                                        panel: *panel,
                                        cwd: cwd.clone(),
                                        source: source.clone(),
                                        sort_mode: *sort_mode,
                                        filename_encoding: *filename_encoding,
                                        filter: filter.clone(),
                                        show_hidden_files: *show_hidden_files,
                                        cached_panelized_entries: cached_panelized_entries.clone(),
                                        home_directory: home_directory.clone(),
                                        request_id: *request_id,
                                    },
                                    cancel_flag.as_ref(),
                                ));
                                let _ = event_tx.send(JobEvent::Finished {
                                    id: job_id,
                                    result: Ok(()),
                                });
                            }
                            JobRequest::LoadViewer { path } => {
                                let _ = event_tx.send(JobEvent::Started { id: job_id });
                                let viewer_result = rc_core::ViewerState::open(path.clone())
                                    .map_err(|error| error.to_string());
                                state.handle_background_event(BackgroundEvent::ViewerLoaded {
                                    path: path.clone(),
                                    result: viewer_result.clone(),
                                });
                                let result =
                                    viewer_result.map(|_| ()).map_err(JobError::from_message);
                                let _ = event_tx.send(JobEvent::Finished { id: job_id, result });
                            }
                            JobRequest::QuickCdSearch { spec, request_id } => {
                                let _ = event_tx.send(JobEvent::Started { id: job_id });
                                let cancel_flag = job.cancel_flag();
                                let result = rc_core::run_quick_cd_search(
                                    spec,
                                    cancel_flag.as_ref(),
                                    |snapshot| {
                                        state.handle_background_event(
                                            BackgroundEvent::QuickCdSearchUpdated {
                                                request_id: *request_id,
                                                snapshot,
                                            },
                                        );
                                        true
                                    },
                                )
                                .map(|_| ())
                                .map_err(|error| JobError::from_message(error.to_string()));
                                let _ = event_tx.send(JobEvent::Finished { id: job_id, result });
                            }
                            JobRequest::LoadQuickView {
                                panel,
                                path,
                                request_id,
                            } => {
                                let _ = event_tx.send(JobEvent::Started { id: job_id });
                                let viewer_result = rc_core::ViewerState::open(path.clone())
                                    .map_err(|error| error.to_string());
                                state.handle_background_event(BackgroundEvent::QuickViewLoaded {
                                    panel: *panel,
                                    path: path.clone(),
                                    request_id: *request_id,
                                    result: viewer_result.clone(),
                                });
                                let result =
                                    viewer_result.map(|_| ()).map_err(JobError::from_message);
                                let _ = event_tx.send(JobEvent::Finished { id: job_id, result });
                            }
                            JobRequest::MeasureSelection {
                                panel,
                                paths,
                                request_id,
                            } => {
                                let _ = event_tx.send(JobEvent::Started { id: job_id });
                                let cancel_flag = job.cancel_flag();
                                let result = measure_selection_size(paths, cancel_flag.as_ref())
                                    .map(|report| {
                                        state.handle_background_event(
                                            BackgroundEvent::SelectionSizeMeasured {
                                                panel: *panel,
                                                request_id: *request_id,
                                                report,
                                            },
                                        );
                                    })
                                    .map_err(|error| {
                                        if error.kind() == std::io::ErrorKind::Interrupted {
                                            JobError::canceled()
                                        } else {
                                            JobError::from_io(error)
                                        }
                                    });
                                let _ = event_tx.send(JobEvent::Finished { id: job_id, result });
                            }
                            JobRequest::BuildTree {
                                root,
                                max_depth,
                                max_entries,
                            } => {
                                let _ = event_tx.send(JobEvent::Started { id: job_id });
                                let cancel_flag = job.cancel_flag();
                                let result = build_tree_ready_event(
                                    job_id,
                                    root.clone(),
                                    *max_depth,
                                    *max_entries,
                                    cancel_flag.as_ref(),
                                )
                                .map(|event| state.handle_background_event(event))
                                .map_err(JobError::from_io);
                                let _ = event_tx.send(JobEvent::Finished { id: job_id, result });
                            }
                            _ => {
                                execute_worker_job(job, &event_tx);
                            }
                        }
                        for event in event_rx.try_iter() {
                            state.handle_job_event(event);
                        }
                    }
                    WorkerCommand::Cancel(_) | WorkerCommand::Shutdown => {}
                }
            }

            if !progressed {
                break;
            }
        }
    }

    fn app_with_loaded_panels(root: std::path::PathBuf) -> AppState {
        let mut app = AppState::new(root).expect("app should initialize");
        app.refresh_panels();
        drain_background(&mut app);
        app
    }

    fn temp_root(label: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time should be monotonic")
            .as_nanos();
        let path = env::temp_dir().join(format!("rc-ui-test-{label}-{stamp}"));
        fs::create_dir_all(&path).expect("temp root should be creatable");
        path
    }

    #[test]
    fn render_draws_complete_find_form() {
        let root = temp_root("find-form");
        let mut app = app_with_loaded_panels(root.clone());
        app.apply(AppCommand::OpenFindDialog)
            .expect("find dialog should open");

        let rendered = render_to_text(&app, 120, 40);
        assert!(rendered.contains("Find file"));
        assert!(rendered.contains("Starting directory"));
        assert!(rendered.contains("Filename pattern"));
        assert!(rendered.contains("Pattern mode"));
        assert!(rendered.contains("Case sensitive"));
        assert!(rendered.contains("Containing text"));
        assert!(rendered.contains("Whole words"));
        assert!(rendered.contains("Ignore dirs (comma)"));
        assert!(rendered.contains("F2 tree picker"));

        fs::remove_dir_all(&root).expect("temp root should be removable");
    }

    #[test]
    #[cfg(unix)]
    fn run_in_pane_shows_the_end_of_a_long_command() {
        let mut app = AppState::new(env::current_dir().unwrap()).unwrap();
        app.apply(AppCommand::RunInPane).unwrap();
        app.paste_run_in_pane(&format!("tool {} --last", "界".repeat(35)));
        let rendered = render_to_text(&app, 90, 24);
        assert!(rendered.contains("Run in right pane"));
        assert!(rendered.contains('…'));
        assert!(rendered.contains("--last"));
    }

    #[test]
    fn render_draws_pair_input_fields_and_values() {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).expect("test backend should initialize");
        let dialog =
            DialogState::pair_input("Edit entry", "Name:", "Documentation", "Path:", "/tmp/docs");
        terminal
            .draw(|frame| render_dialog(frame, &dialog, current_skin().as_ref(), None))
            .expect("dialog should render");
        let rendered = buffer_to_text(terminal.backend().buffer());
        assert!(rendered.contains("Edit entry"));
        assert!(rendered.contains("Name:"));
        assert!(rendered.contains("Documentation"));
        assert!(rendered.contains("Path:"));
        assert!(rendered.contains("/tmp/docs"));
        assert!(rendered.contains("Tab next field"));
    }

    #[test]
    fn renmov_preview_tracks_edits_and_the_destination_toggle() {
        use rc_core::keymap::{KeyChord, KeyCode};
        let root = temp_root("renmov");
        let file = root.join("demo.txt");
        fs::write(&file, "content").unwrap();
        let mut app = app_with_loaded_panels(root.clone());
        let panel = app.active_panel_mut();
        panel.cursor = panel
            .entries
            .iter()
            .position(|entry| entry.path == file)
            .unwrap();
        app.panels[ActivePanel::Right.index()].cwd = root.join("other");
        app.apply(AppCommand::Move).unwrap();
        assert!(render_to_text(&app, 100, 28).contains("Enter Move"));
        app.apply(AppCommand::DialogFocusNext).unwrap();
        let buffer = render_to_buffer(&app, 100, 28);
        let pos = buffer
            .area
            .positions()
            .find(|pos| {
                buffer[*pos].symbol() == "d"
                    && buffer[*pos].modifier.contains(Modifier::REVERSED)
                    && buffer[(pos.x + 1, pos.y)].symbol() == "e"
            })
            .expect("selected stem");
        assert!(
            !buffer[(pos.x + 4, pos.y)]
                .modifier
                .contains(Modifier::REVERSED)
        );
        app.apply(AppCommand::DialogInputChar('x')).unwrap();
        let rendered = render_to_text(&app, 100, 28);
        assert!(rendered.contains("Enter Rename"));
        assert!(rendered.contains("Keep original directory"));
        assert!(rendered.contains("x.txt"));
        assert!(app.handle_renmov_key(KeyChord::new(KeyCode::F(6))));
        let rendered = render_to_text(&app, 100, 28);
        assert!(rendered.contains("Enter Move & rename"));
        assert!(rendered.contains(&format!("other{}x.txt", std::path::MAIN_SEPARATOR)));
        app.apply(AppCommand::DialogInputChar('/')).unwrap();
        assert!(render_to_text(&app, 100, 28).contains("Enter a name without a directory"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn render_draws_quick_cd_query_ranked_results_and_search_state() {
        let backend = TestBackend::new(110, 32);
        let mut terminal = Terminal::new(backend).expect("test backend should initialize");
        let mut dialog = DialogState::quick_cd("project");
        let DialogKind::QuickCd(quick_cd) = &mut dialog.kind else {
            panic!("quick-cd dialog should be constructed");
        };
        quick_cd.apply_search_snapshot(rc_core::QuickCdSearchSnapshot {
            suggestions: vec![
                rc_core::QuickCdSuggestion {
                    path: "/work/project".into(),
                    display: String::from("./project"),
                },
                rc_core::QuickCdSuggestion {
                    path: "/home/user/archive-project".into(),
                    display: String::from("~/archive-project"),
                },
            ],
            visited_directories: 418,
            skipped_directories: 3,
            truncated: true,
            complete: true,
        });
        quick_cd.selected = 1;

        terminal
            .draw(|frame| render_dialog(frame, &dialog, current_skin().as_ref(), None))
            .expect("dialog should render");
        let rendered = buffer_to_text(terminal.backend().buffer());
        assert!(rendered.contains("Quick cd"));
        assert!(rendered.contains("Path or substring:"));
        assert!(rendered.contains("project"));
        assert!(rendered.contains("./project"));
        assert!(rendered.contains("~/archive-project"));
        assert!(rendered.contains("2 match(es) · 418 dirs, 3 skipped · bounded"));
        assert!(rendered.contains("Up/Down choose"));
    }

    #[test]
    fn render_hotlist_shows_labels_paths_and_crud_hints() {
        let root = temp_root("hotlist");
        let docs = std::path::PathBuf::from("/tmp/docs");
        let mut app = app_with_loaded_panels(root.clone());
        app.settings_mut().configuration.hotlist = vec![
            rc_core::HotlistEntry::new("Documentation", docs.clone()),
            rc_core::HotlistEntry::new("Injected\nlabel", "/tmp".into()),
        ];
        app.apply(AppCommand::OpenHotlist)
            .expect("hotlist should open");

        let rendered = render_to_text(&app, 120, 40);
        assert!(rendered.contains("Directory hotlist (2)"));
        assert!(rendered.contains("Documentation"));
        assert!(rendered.contains(docs.to_string_lossy().as_ref()));
        assert!(rendered.contains("Injected label"));
        assert!(rendered.contains("add"));
        assert!(rendered.contains("edit"));
        assert!(rendered.contains("remove"));

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn render_panelize_presets_shows_names_and_management_hints() {
        let root = temp_root("panelize-presets");
        let mut app = app_with_loaded_panels(root.clone());
        app.apply(AppCommand::OpenPanelizeDialog)
            .expect("panelize dialog should open");

        let rendered = render_to_text(&app, 100, 30);
        assert!(rendered.contains("External panelize"));
        assert!(rendered.contains("All files"));
        assert!(rendered.contains("Tab command"));
        assert!(rendered.contains("F2 add"));
        assert!(rendered.contains("F4 edit"));
        assert!(rendered.contains("F8 remove"));

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn render_find_results_surfaces_partial_and_truncated_state() {
        let root = temp_root("find-results");
        let mut app = app_with_loaded_panels(root.clone());
        app.apply(AppCommand::OpenFindDialog)
            .expect("find dialog should open");
        for character in "*.rs".chars() {
            app.apply(AppCommand::DialogInputChar(character))
                .expect("find input should succeed");
        }
        app.apply(AppCommand::DialogAccept)
            .expect("find should start");
        let job_id = app.jobs.last_job().expect("find job should exist").id;
        app.handle_background_event(BackgroundEvent::FindEntriesChunk {
            job_id,
            entries: vec![rc_core::FindResultEntry {
                path: root.join("match.rs"),
                is_dir: false,
            }],
        });
        app.handle_background_event(BackgroundEvent::FindCompleted {
            job_id,
            report: rc_core::FindSearchReport {
                matched_entries: 1,
                issue_count: 1,
                issues: vec![rc_core::FindSearchIssue {
                    kind: rc_core::FindSearchIssueKind::ReadDirectory,
                    path: root.join("denied"),
                    message: String::from("permission denied"),
                }],
                truncated: true,
                ..rc_core::FindSearchReport::default()
            },
        });

        let rendered = render_to_text(&app, 120, 40);
        assert!(rendered.contains("partial, limit reached, read errors"));
        assert!(rendered.contains("permission denied"));
        assert!(rendered.contains("match.rs"));
        assert!(rendered.contains("again"));
        assert!(rendered.contains("pause/continue"));

        fs::remove_dir_all(&root).expect("temp root should be removable");
    }

    #[test]
    fn human_size_format_matches_expected_style() {
        assert_eq!(format_human_size(24 * 1024), "24kb");
        assert_eq!(
            format_human_size((5.11_f64 * 1024.0 * 1024.0) as u64),
            "5.11Mb"
        );
        assert_eq!(format_human_size(1_342_177_280), "1.25Gb");
        assert_eq!(format_human_size_compact(24 * 1024), "24k");
        assert_eq!(
            format_human_size_compact((5.11_f64 * 1024.0 * 1024.0) as u64),
            "5.11M"
        );
        assert_eq!(format_human_size_compact(1_342_177_280), "1.25G");
    }

    #[test]
    fn format_modified_uses_year_for_entries_older_than_one_year() {
        let old = SystemTime::now()
            .checked_sub(Duration::from_hours(366 * 24))
            .expect("old timestamp should be representable");
        let old_local = Zoned::try_from(old).unwrap();
        assert_eq!(
            format_modified(Some(old)),
            old_local.strftime("%b %Y").to_string()
        );

        let recent = SystemTime::now()
            .checked_sub(Duration::from_mins(1))
            .expect("recent timestamp should be representable");
        let recent_local = Zoned::try_from(recent).unwrap();
        assert_eq!(
            format_modified(Some(recent)),
            recent_local.strftime("%b %e %H:%M").to_string()
        );
    }

    #[test]
    fn render_draws_file_manager_panels() {
        let root = temp_root("panels");
        fs::write(root.join("entry.txt"), "demo").expect("file should be creatable");
        let app = app_with_loaded_panels(root.clone());
        let frame = render_to_text(&app, 100, 30);
        assert!(
            frame.contains("context: FileManager"),
            "frame should include file manager context header"
        );
        assert!(
            frame.contains("entry.txt"),
            "frame should include panel entry names"
        );
        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn render_user_listing_respects_column_order_and_handles_narrow_panels() {
        let root = temp_root("user-listing");
        fs::write(root.join("payload.txt"), "hello").unwrap();
        let mut app = app_with_loaded_panels(root.clone());
        let mut settings = app.settings().clone();
        settings.panel_options.listing_formats[0] = PanelListingFormat::User;
        settings.panel_options.user_listing_formats[0] = "inode:10 name size:8".into();
        app.replace_settings(settings);
        let rendered = render_to_text(&app, 160, 24);
        let header = rendered.lines().find(|l| l.contains("Inode")).unwrap();
        assert!(header.find("Inode") < header.find("Name"));
        assert!(header.find("Name") < header.find("Size"));
        assert!(rendered.contains("payload.txt"));
        for width in [1, 2, 10, 30] {
            let _ = render_to_text(&app, width, 6);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn panel_footer_reports_recursive_size_for_a_tagged_directory() {
        let root = temp_root("recursive-selected-total");
        let selected = root.join("selected");
        fs::create_dir_all(selected.join("nested")).expect("nested directory should be creatable");
        fs::write(selected.join("nested/payload"), vec![0_u8; 3 * 1024])
            .expect("payload should be writable");
        let mut app = app_with_loaded_panels(root.clone());
        app.active_panel_mut().cursor = app
            .active_panel()
            .entries
            .iter()
            .position(|entry| entry.path == selected)
            .expect("selected directory should be listed");

        app.apply(AppCommand::ToggleTag)
            .expect("directory should be taggable");
        let calculating = render_to_text(&app, 120, 24);
        assert!(calculating.contains("Calculating size of 1 item..."));

        drain_background(&mut app);
        let measured = render_to_text(&app, 120, 24);
        assert!(measured.contains("3kb in 1 item"));

        fs::remove_dir_all(root).expect("temporary root should be removable");
    }

    #[test]
    fn render_group_selection_explains_its_required_pattern() {
        let root = temp_root("group-selection-dialog");
        let mut app = app_with_loaded_panels(root.clone());
        for command in [AppCommand::SelectGroup, AppCommand::UnselectGroup] {
            app.apply(command).unwrap();
            app.apply(AppCommand::DialogBackspace).unwrap();
            let dialog_frame = render_to_text(&app, 100, 30);
            assert!(dialog_frame.contains("<required>"));
            assert!(dialog_frame.contains("Pattern required"));
            assert!(!dialog_frame.contains("Empty pattern disables"));
            app.apply(AppCommand::DialogCancel).unwrap();
        }
        app.apply(AppCommand::OpenPanelFilter).unwrap();
        let filter_frame = render_to_text(&app, 100, 30);
        assert!(filter_frame.contains("<disabled>"));
        assert!(filter_frame.contains("Empty pattern disables"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn render_draws_filter_form_and_marks_the_filtered_panel_title() {
        let root = temp_root("filter-dialog");
        fs::write(root.join("main.rs"), "fn main() {}").expect("fixture should be creatable");
        let mut app = app_with_loaded_panels(root.clone());
        app.apply(AppCommand::Panel(
            ActivePanel::Left,
            PanelCommand::OpenFilter,
        ))
        .expect("filter dialog should open");
        for character in "*.rs".chars() {
            app.apply(AppCommand::DialogInputChar(character))
                .expect("filter input should succeed");
        }

        let dialog_frame = render_to_text(&app, 100, 30);
        assert!(dialog_frame.contains("Pattern"));
        assert!(dialog_frame.contains("*.rs"));
        assert!(dialog_frame.contains("Files only"));
        assert!(dialog_frame.contains("shell pattern"));

        app.apply(AppCommand::DialogAccept)
            .expect("filter should apply");
        drain_background(&mut app);
        let panel_frame = render_to_text(&app, 120, 30);
        assert!(panel_frame.contains("filter:*.rs"));

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn brief_listing_uses_multiple_responsive_name_columns() {
        let root = temp_root("brief-listing");
        for name in ["alpha", "bravo", "charlie", "delta"] {
            fs::write(root.join(name), name).expect("file should be creatable");
        }
        let mut app = app_with_loaded_panels(root.clone());
        app.apply(AppCommand::Panel(
            ActivePanel::Left,
            PanelCommand::OpenListingFormat,
        ))
        .expect("listing format dialog should open");
        app.apply(AppCommand::DialogListboxSelectAt(1))
            .expect("brief format should be selected");
        app.apply(AppCommand::DialogAccept)
            .expect("brief format should be applied");

        let frame = render_to_text(&app, 120, 24);
        assert!(frame.contains("brief | sort:name asc"));
        assert!(
            frame.lines().any(|line| {
                ["alpha", "bravo", "charlie", "delta"]
                    .into_iter()
                    .filter(|name| line.contains(name))
                    .count()
                    >= 2
            }),
            "brief format should place multiple names on one row"
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn brief_grid_moves_between_existing_cells_on_the_same_visual_row() {
        let grid = BriefGrid::new(13, 58);

        assert_eq!(grid.columns, 3);
        assert_eq!(grid.rows, 5);
        assert_eq!(grid.right_of(0), Some(5));
        assert_eq!(grid.right_of(5), Some(10));
        assert_eq!(grid.right_of(10), None);
        assert_eq!(grid.left_of(10), Some(5));
        assert_eq!(grid.right_of(4), Some(9));
        assert_eq!(grid.right_of(9), None, "the last column has no row four");
    }

    #[test]
    fn long_listing_uses_full_width_metadata_columns() {
        let root = temp_root("long-listing");
        fs::write(root.join("entry.txt"), "demo").expect("file should be creatable");
        let other = root.join("other");
        fs::create_dir_all(&other).expect("other panel directory should be creatable");
        fs::write(other.join("right-only.txt"), "hidden")
            .expect("other panel file should be creatable");
        let mut app = app_with_loaded_panels(root.clone());
        app.panels[ActivePanel::Right.index()].cwd = other;
        app.panels[ActivePanel::Right.index()]
            .refresh()
            .expect("other panel should refresh");
        app.apply(AppCommand::Panel(
            ActivePanel::Left,
            PanelCommand::OpenListingFormat,
        ))
        .expect("listing format dialog should open");
        app.apply(AppCommand::DialogListboxSelectAt(2))
            .expect("long format should be selected");
        app.apply(AppCommand::DialogAccept)
            .expect("long format should be applied");

        let frame = render_to_text(&app, 120, 24);
        assert!(frame.contains("long | sort:name asc"));
        assert!(frame.lines().any(|line| {
            ["Mode", "Links", "UID", "GID", "Modify time", "Name"]
                .into_iter()
                .all(|label| line.contains(label))
        }));
        assert!(frame.contains("entry.txt"));
        assert!(
            !frame.contains("right-only.txt"),
            "long format should allocate the content area to one panel"
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn file_mode_formatter_handles_special_execute_bits() {
        let entry = FileEntry {
            name: String::from("tool"),
            path: "tool".into(),
            kind: FileEntryKind::File,
            size: 0,
            modified: None,
            metadata: FileEntryMetadata {
                mode: Some(0o104751),
                ..FileEntryMetadata::default()
            },
        };

        assert_eq!(format_file_mode(&entry), "-rwsr-x--x");
    }

    #[test]
    fn file_highlighting_preserves_tagged_and_selected_colors() {
        let root = temp_root("file-highlight-colors");
        fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
        let mut app = app_with_loaded_panels(root.clone());
        app.set_configuration_files(rc_core::ConfigurationFiles {
            user_directory: Some(root.clone()),
            system_directories: vec![],
        });
        let index = app
            .active_panel()
            .entries
            .iter()
            .position(|entry| entry.name == "main.rs")
            .unwrap();
        app.active_panel_mut().cursor = index;
        let entry = app.active_panel().entries[index].clone();
        let skin = current_skin();
        let normal = skin
            .style("core", "_default_")
            .patch(skin.style("filehighlight", "source"));
        assert_eq!(
            panel_entry_style(app.active_panel(), &entry, false, &skin),
            normal
        );
        assert_eq!(
            panel_entry_style(app.active_panel(), &entry, true, &skin),
            normal.patch(skin.style("core", "selected"))
        );
        app.active_panel_mut().toggle_tag_on_cursor();
        let tagged = skin.style("core", "marked");
        assert_eq!(
            panel_entry_style(app.active_panel(), &entry, false, &skin),
            tagged
        );
        assert_eq!(
            panel_entry_style(app.active_panel(), &entry, true, &skin),
            tagged.patch(skin.style("core", "markselect"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn quit_warning_includes_hidden_terminal_panes_on_narrow_screens() {
        let mut app = AppState::new(env::current_dir().unwrap()).unwrap();
        app.terminal_started(ActivePanel::Right, "Shell").unwrap();
        app.apply(AppCommand::Panel(
            ActivePanel::Right,
            PanelCommand::SetView(PanelViewMode::Listing),
        ))
        .unwrap();
        app.apply(AppCommand::Quit).unwrap();

        for width in [80, 40] {
            let frame = render_to_text(&app, width, 24);
            assert!(frame.contains("terminal panes"), "{frame}");
            assert!(frame.contains("hidden ones?"), "{frame}");
            assert!(frame.contains("[ Cancel ]"), "{frame}");
        }
    }

    #[test]
    fn terminal_frame_matches_listing_colors_across_skins_and_focus_changes() {
        let mut app = AppState::new(env::current_dir().unwrap()).unwrap();
        app.terminal_started(ActivePanel::Right, "Shell").unwrap();
        let mut terminal = Terminal::new(TestBackend::new(80, 9)).unwrap();
        let [left, right] = dual_panel_areas(Rect::new(0, 0, 80, 8));
        let body = Block::bordered().inner(right);
        for &(name, source) in bundled_skins::BUNDLED_SKINS {
            let skin = UiSkin::from_ini(name, source).unwrap();
            app.focus_terminal();
            for focused in [true, false] {
                terminal
                    .draw(|frame| {
                        for (area, panel) in
                            [(left, ActivePanel::Left), (right, ActivePanel::Right)]
                        {
                            render_panel(frame, area, panel, &skin, &app, &mut |_, _, _, _| {});
                        }
                        render_button_bar(frame, Rect::new(0, 8, 80, 1), &skin, &app);
                    })
                    .unwrap();
                let buffer = terminal.backend().buffer();
                let listing = &buffer[(left.x, left.y)];
                for pos in right.positions().filter(|&pos| !body.contains(pos)) {
                    let cell = &buffer[pos];
                    assert_eq!(
                        (cell.fg, cell.bg),
                        (listing.fg, listing.bg),
                        "{name} at {pos:?}, focused={focused}"
                    );
                }
                let title = &buffer[(right.x + 2, right.y)];
                assert_eq!(title.symbol(), "S");
                assert_eq!(
                    title.modifier.contains(Modifier::BOLD),
                    focused || listing.modifier.contains(Modifier::BOLD),
                    "{name}"
                );
                if focused {
                    let button = skin.style("buttonbar", "button");
                    let key = button.patch(skin.style("buttonbar", "hotkey"));
                    for (label, style) in [
                        ("Ctrl-]  Return", key),
                        ("Shift-PgUp", key),
                        ("Return", button),
                    ] {
                        let cell = first_cell_for_text(buffer, label).unwrap();
                        assert_eq!(
                            cell.style(),
                            Cell::default().set_style(style).style(),
                            "{name}: {label}"
                        );
                    }
                }
                app.focus_listing();
            }
        }
    }

    #[test]
    fn render_info_panel_tracks_the_other_panel_selection() {
        let root = temp_root("info-panel");
        fs::write(root.join("entry.txt"), "demo").expect("file should be creatable");
        let mut app = app_with_loaded_panels(root.clone());
        app.active_panel = ActivePanel::Right;
        app.move_cursor(1);
        app.apply(AppCommand::Panel(
            ActivePanel::Left,
            PanelCommand::SetView(PanelViewMode::Info),
        ))
        .expect("left info panel should open");

        let frame = render_to_text(&app, 120, 30);
        assert!(frame.contains("Info | right panel selection"));
        assert!(frame.contains("Name: entry.txt"));
        assert!(frame.contains("Type: file"));
        assert!(frame.contains("Size: 4b (4 bytes)"));

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    fn assert_title_visible(buffer: &Buffer, title: &str) {
        // Compare graphemes at their painted positions, skipping continuation cells.
        let found = buffer.area.positions().any(|pos| {
            let mut x = pos.x;
            title.graphemes(true).all(|symbol| {
                if x >= buffer.area.right() || buffer[(x, pos.y)].symbol() != symbol {
                    return false;
                }
                x += symbol.cell_width();
                true
            })
        });
        assert!(found, "missing title {title:?}");
    }

    #[test]
    fn bottom_title_respects_border_corners_and_single_row_panels() {
        let mut terminal = Terminal::new(TestBackend::new(12, 6)).unwrap();
        terminal
            .draw(|frame| {
                for area in [Rect::new(2, 1, 6, 3), Rect::new(2, 4, 6, 1)] {
                    frame.render_widget(Block::default().borders(Borders::ALL), area);
                    render_border_title(frame, area, TitlePosition::TopLeft, "top");
                    render_border_title(frame, area, TitlePosition::BottomLeft, "aﾊﾟxy");
                }
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(2, 3)].symbol(), "└");
        assert_eq!(buffer[(6, 3)].symbol(), "x");
        assert_eq!(buffer[(7, 3)].symbol(), "┘");
        assert_eq!(buffer[(3, 4)].symbol(), "t");
    }

    #[test]
    fn quick_view_preserves_kana_title() {
        let root = temp_root("quick-kana");
        let path = root.join("aｶﾞx");
        fs::write(&path, "preview").unwrap();
        let mut app = app_with_loaded_panels(root.clone());
        let source = &mut app.panels[ActivePanel::Right.index()];
        source.cursor = source.entries.iter().position(|e| e.path == path).unwrap();
        app.apply(AppCommand::Panel(
            ActivePanel::Left,
            PanelCommand::SetView(PanelViewMode::QuickView),
        ))
        .unwrap();
        drain_background(&mut app);
        let title = format!("Quick view | {}", path.display());
        let width = 300.max(2 * (title.cell_width() + 2));
        let buffer = render_to_buffer(&app, width, 24);
        fs::remove_dir_all(root).unwrap();
        assert_title_visible(&buffer, &title);
    }

    #[test]
    fn viewer_preserves_kana_title() {
        let root = temp_root("viewer-kana");
        let path = root.join("aﾊﾟx");
        fs::write(&path, "preview").unwrap();
        let mut app = app_with_loaded_panels(root.clone());
        let panel = app.active_panel_mut();
        panel.cursor = panel.entries.iter().position(|e| e.path == path).unwrap();
        app.apply(AppCommand::ViewEntry).unwrap();
        drain_background(&mut app);
        let buffer = render_to_buffer(&app, 240, 24);
        fs::remove_dir_all(root).unwrap();
        assert_title_visible(
            &buffer,
            &format!("{} | line 1/1 | wrap:off", path.display()),
        );
    }

    #[test]
    fn find_results_preserves_kana_title() {
        let root = temp_root("find-kana");
        let mut app = app_with_loaded_panels(root.clone());
        app.apply(AppCommand::OpenFindDialog).unwrap();
        for ch in "aｶﾞx".chars() {
            app.apply(AppCommand::DialogInputChar(ch)).unwrap();
        }
        app.apply(AppCommand::DialogAccept).unwrap();
        let job_id = app.jobs.last_job().unwrap().id;
        app.handle_background_event(BackgroundEvent::FindCompleted {
            job_id,
            report: rc_core::FindSearchReport::default(),
        });
        let buffer = render_to_buffer(&app, 120, 40);
        fs::remove_dir_all(root).unwrap();
        assert_title_visible(&buffer, "Find results: 'aｶﾞx' (0) | completed");
    }

    #[test]
    fn render_quick_view_panel_uses_background_loaded_content() {
        let root = temp_root("quick-view-panel");
        let preview_path = root.join("preview.txt");
        fs::write(&preview_path, "quick-view-payload\nsecond line\n")
            .expect("preview file should be creatable");
        let mut app = app_with_loaded_panels(root.clone());
        app.apply(AppCommand::Panel(
            ActivePanel::Right,
            PanelCommand::OpenListingFormat,
        ))
        .expect("right listing format should open");
        app.apply(AppCommand::DialogListboxSelectAt(2))
            .expect("long format should be selected");
        app.apply(AppCommand::DialogAccept)
            .expect("long format should be applied");
        app.panels[ActivePanel::Right.index()].cursor = app.panels[ActivePanel::Right.index()]
            .entries
            .iter()
            .position(|entry| entry.path == preview_path)
            .expect("preview file should be listed");
        app.apply(AppCommand::Panel(
            ActivePanel::Left,
            PanelCommand::SetView(PanelViewMode::QuickView),
        ))
        .expect("quick view should open");

        let loading_frame = render_to_text(&app, 100, 24);
        assert!(loading_frame.contains("<loading preview...>"));

        drain_background(&mut app);
        let loaded_frame = render_to_text(&app, 100, 24);
        assert!(loaded_frame.contains("Quick view"));
        assert!(loaded_frame.contains("preview.txt"));
        assert!(loaded_frame.contains("quick-view-payload"));
        assert!(
            loaded_frame.contains("full | sort:name asc"),
            "quick view should retain a split layout even when its source requested long format"
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn fit_single_line_sanitizes_and_truncates() {
        assert_eq!(fit_single_line("abc\ndef", 20), "abc def");
        assert_eq!(fit_single_line("abcdefg", 6), "abc...");
        assert_eq!(fit_single_line("abcdefg", 2), "..");
        assert_eq!(fit_single_line("你好世界", 5), "你...");
        assert_eq!(
            fit_single_line("e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}", 5),
            "e\u{301}e\u{301}..."
        );
        assert!(
            terminal_width(&fit_single_line("你好世界", 5)) <= 5,
            "truncated output should fit requested terminal width"
        );
    }

    #[test]
    fn panel_topline_shortens_home_paths_with_tilde() {
        let home = PathBuf::from("home").join("alice");
        let relative = PathBuf::from("projects").join("rc");
        let descendant = home.join(&relative);
        let mut panel = PanelState::new(descendant.clone()).expect("panel should initialize");

        let descendant_titles =
            panel_topline_titles_with_home(&panel, PanelListingFormat::Full, Some(&home));
        assert_eq!(
            descendant_titles.path,
            format!("~/{}", relative.to_string_lossy())
        );

        panel.cwd = home.clone();
        let home_titles =
            panel_topline_titles_with_home(&panel, PanelListingFormat::Full, Some(&home));
        assert_eq!(home_titles.path, "~");

        let lookalike = PathBuf::from("home").join("alice-backup");
        assert_eq!(
            format_panel_path(&lookalike, Some(&home), None, None),
            lookalike.to_string_lossy()
        );
        assert_eq!(
            format_panel_path(&descendant, None, None, None),
            descendant.to_string_lossy()
        );
    }

    #[cfg(unix)]
    #[test]
    fn panel_topline_normalizes_filesystem_equivalent_home_aliases() {
        let root = temp_root("topline-home-alias");
        let home = root.join("Users").join("henri");
        let sibling = root.join("Users").join("henri-backup");
        let relative = PathBuf::from("projects").join("rc");
        fs::create_dir_all(home.join(&relative)).expect("home fixture should be creatable");
        fs::create_dir_all(&sibling).expect("sibling fixture should be creatable");
        let home_alias = root.join("home-alias");
        std::os::unix::fs::symlink(&home, &home_alias).expect("home alias should be creatable");
        let canonical_home = fs::canonicalize(&home).expect("home should canonicalize");
        let canonical_alias =
            fs::canonicalize(&home_alias).expect("home alias should canonicalize");
        let alias_descendant = home_alias.join(&relative);
        let canonical_descendant =
            fs::canonicalize(&alias_descendant).expect("alias descendant should canonicalize");
        let canonical_sibling = fs::canonicalize(&sibling).expect("sibling should canonicalize");

        assert_eq!(
            format_panel_path(&home_alias, Some(&home), None, None),
            home_alias.to_string_lossy(),
            "an invalidated identity must not be recomputed by rendering"
        );
        assert_eq!(
            format_panel_path(
                &home_alias,
                Some(&home),
                Some(&canonical_alias),
                Some(&canonical_home),
            ),
            "~"
        );
        assert_eq!(
            format_panel_path(
                &alias_descendant,
                Some(&home),
                Some(&canonical_descendant),
                Some(&canonical_home),
            ),
            format!("~/{}", relative.to_string_lossy())
        );
        assert_eq!(
            format_panel_path(
                &sibling,
                Some(&home),
                Some(&canonical_sibling),
                Some(&canonical_home),
            ),
            sibling.to_string_lossy(),
            "a canonically normalized sibling must not be abbreviated"
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn panel_topline_normalizes_case_variant_home_paths() {
        let root = temp_root("topline-home-case");
        let home = root.join("Users").join("henri");
        let relative = PathBuf::from("Projects").join("rc");
        fs::create_dir_all(home.join(&relative)).expect("home fixture should be creatable");
        let case_variant = root.join("users").join("HENRI").join("projects").join("RC");

        // Case-sensitive APFS volumes are valid too; this behavior applies only when the
        // alternate spelling resolves to the same filesystem object.
        if !case_variant
            .try_exists()
            .expect("case-variant path should be testable")
        {
            fs::remove_dir_all(root).expect("temp root should be removable");
            return;
        }

        let canonical_home = fs::canonicalize(&home).expect("home should canonicalize");
        let canonical_case_variant =
            fs::canonicalize(&case_variant).expect("case variant should canonicalize");
        assert_eq!(
            format_panel_path(
                &case_variant,
                Some(&home),
                Some(&canonical_case_variant),
                Some(&canonical_home),
            ),
            format!("~/{}", relative.to_string_lossy())
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[cfg(windows)]
    #[test]
    fn panel_topline_normalizes_verbatim_windows_paths() {
        let root = temp_root("topline-home-verbatim");
        let home = root.join("Users").join("Henri");
        let relative = PathBuf::from("Projects").join("rc");
        let descendant = home.join(&relative);
        fs::create_dir_all(&descendant).expect("home fixture should be creatable");
        let case_variant = root.join("users").join("HENRI").join("projects").join("RC");
        let verbatim_descendant = fs::canonicalize(&case_variant)
            .expect("Windows path should have a canonical representation");
        let canonical_home = fs::canonicalize(&home).expect("home should canonicalize");

        assert_eq!(
            format_panel_path(
                &verbatim_descendant,
                Some(&home),
                Some(&verbatim_descendant),
                Some(&canonical_home),
            ),
            format!("~/{}", relative.to_string_lossy())
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn panel_topline_omits_zero_tags_and_includes_nonzero_tags() {
        let root = temp_root("topline-tags");
        let entry_path = root.join("entry.txt");
        fs::write(&entry_path, "demo").expect("file should be creatable");
        let mut app = app_with_loaded_panels(root.clone());
        let format = app.panel_listing_format(app.active_panel);

        let untagged_titles = panel_topline_titles(app.active_panel(), format);
        assert!(
            !untagged_titles.summary.contains("tagged:"),
            "zero tags should not consume topline space: {}",
            untagged_titles.summary
        );

        let entry_cursor = app
            .active_panel()
            .entries
            .iter()
            .position(|entry| entry.path == entry_path)
            .expect("fixture should be listed");
        app.active_panel_mut().cursor = entry_cursor;
        assert!(app.active_panel_mut().toggle_tag_on_cursor());

        let tagged_titles = panel_topline_titles(app.active_panel(), format);
        assert!(
            tagged_titles.summary.contains("tagged:1"),
            "nonzero tag counts should remain visible: {}",
            tagged_titles.summary
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn panel_topline_titles_fit_every_constrained_width_without_overlap() {
        let samples = [
            PanelToplineTitles {
                path: String::from("~/projects/a-very-long-directory/rust-commander"),
                summary: String::from(
                    "full | sort:name asc | filter:*.rs | panelize | tagged:12 | loading...",
                ),
            },
            PanelToplineTitles {
                path: String::from("~/資料/非常に長いディレクトリ名"),
                summary: String::from("brief | sort:extension desc | tagged:2"),
            },
        ];

        for titles in samples {
            for width in 0..=128 {
                let fitted = fit_panel_topline_titles(titles.clone(), width);
                let path_width = terminal_width(&fitted.path);
                let summary_width = terminal_width(&fitted.summary);
                let gap_width = usize::from(!fitted.path.is_empty() && !fitted.summary.is_empty());
                assert!(
                    path_width + gap_width + summary_width <= width,
                    "titles overlap at width {width}: {fitted:?}"
                );
            }
        }

        let constrained = PanelToplineTitles {
            path: String::from("~/a/long/path"),
            summary: String::from("full | sort:name asc"),
        };
        assert!(
            fit_panel_topline_titles(constrained.clone(), 8)
                .summary
                .is_empty(),
            "the path should win when both sides cannot remain useful"
        );
        let first_split = fit_panel_topline_titles(constrained, 9);
        assert!(!first_split.path.is_empty());
        assert!(!first_split.summary.is_empty());
    }

    #[test]
    fn panel_topline_preserves_halfwidth_kana_and_trailing_text() {
        for (path, summary, last_path_column) in [("~/aｶﾞx", "", 6), ("aﾊﾟx", "bｶﾞy", 4)]
        {
            let titles = PanelToplineTitles {
                path: path.into(),
                summary: summary.into(),
            };
            let buffer = render_panel_topline(titles, 28);
            assert_eq!(buffer[(last_path_column, 0)].symbol(), "x", "{path}");
            assert_eq!(buffer[(last_path_column + 1, 0)].symbol(), "─");
            if !summary.is_empty() {
                assert_eq!(buffer[(25, 0)].symbol(), "b");
                assert_eq!(buffer[(28, 0)].symbol(), "y");
            }
            assert_eq!(buffer[(29, 0)].symbol(), "┐");
        }
    }

    #[test]
    fn panel_topline_renders_path_left_and_summary_right_at_every_width() {
        let titles = PanelToplineTitles {
            path: String::from("~/work/a-long-path"),
            summary: String::from("full | sort:name asc | tagged:12"),
        };

        for interior_width in 0..=64_u16 {
            let fitted = fit_panel_topline_titles(titles.clone(), usize::from(interior_width));
            let buffer = render_panel_topline(titles.clone(), interior_width);
            let text = buffer_to_text(&buffer);
            let rendered = text.lines().next().expect("top border");
            assert_eq!(
                terminal_width(rendered),
                usize::from(interior_width) + 2,
                "rendered border width changed at interior width {interior_width}: {rendered:?}"
            );
            assert!(
                rendered.starts_with(&format!("┌{}", fitted.path)),
                "path is not left aligned at interior width {interior_width}: {rendered:?}"
            );
            assert!(
                rendered.ends_with(&format!("{}┐", fitted.summary)),
                "summary is not right aligned at interior width {interior_width}: {rendered:?}"
            );
            if !fitted.path.is_empty() && !fitted.summary.is_empty() {
                let between = rendered
                    .strip_prefix(&format!("┌{}", fitted.path))
                    .and_then(|line| line.strip_suffix(&format!("{}┐", fitted.summary)))
                    .expect("aligned titles should leave the border between them");
                assert!(
                    terminal_width(between) >= PANEL_TOPLINE_GAP_WIDTH,
                    "titles touch at interior width {interior_width}: {rendered:?}"
                );
            }
        }
    }

    #[test]
    fn render_status_line_sanitizes_newlines_and_clips_width() {
        let root = temp_root("status-clamp");
        let mut app = app_with_loaded_panels(root.clone());
        app.settings_mut().layout.show_debug_status = false;
        app.set_status(format!("line1\nline2 {}", "x".repeat(200)));

        let frame = render_to_text(&app, 40, 12);
        let lines: Vec<&str> = frame.lines().collect();
        let status_line = lines[lines.len().saturating_sub(2)];

        assert!(
            status_line.contains("line1 line2"),
            "status should replace newlines with spaces"
        );
        assert!(
            status_line.trim_end().ends_with("..."),
            "long status should be clipped to one line with ellipsis"
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[cfg(unix)]
    #[test]
    fn panel_topline_marks_panelize_panels() {
        let root = temp_root("panelize-title");
        fs::write(root.join("entry.txt"), "demo").expect("file should be creatable");
        let mut app = app_with_loaded_panels(root.clone());
        app.apply(AppCommand::OpenPanelizeDialog)
            .expect("panelize dialog should open");
        app.apply(AppCommand::DialogAccept)
            .expect("default panelize preset should run");
        drain_background(&mut app);

        let titles = panel_topline_titles(
            app.active_panel(),
            app.panel_listing_format(app.active_panel),
        );
        assert!(
            titles.summary.contains("panelize"),
            "panel topline should indicate panelize mode"
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn render_tree_reports_depth_truncation() {
        let root = temp_root("tree-depth-limit");
        fs::create_dir_all(root.join("branch").join("deep"))
            .expect("tree fixture should be creatable");
        let mut app = app_with_loaded_panels(root.clone());
        app.settings_mut().advanced.tree_max_depth = 1;
        app.apply(AppCommand::OpenTree)
            .expect("tree route should open");
        drain_background(&mut app);

        let frame = render_to_text(&app, 120, 40);
        assert!(
            frame.contains("Directory tree (2) | depth limit"),
            "{frame}"
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn render_tree_switches_between_dynamic_and_static_views() {
        let root = temp_root("tree-navigation-mode");
        fs::create_dir_all(root.join("alpha").join("deep"))
            .expect("tree fixture should be creatable");
        fs::create_dir_all(root.join("beta")).expect("tree fixture should be creatable");
        let mut app = app_with_loaded_panels(root.clone());
        app.apply(AppCommand::OpenTree)
            .expect("tree route should open");
        drain_background(&mut app);

        let dynamic = render_to_text(&app, 120, 40);
        assert!(dynamic.contains("| dynamic"), "{dynamic}");
        assert!(dynamic.contains("alpha/"), "{dynamic}");
        assert!(dynamic.contains("beta/"), "{dynamic}");
        assert!(!dynamic.contains("deep/"), "{dynamic}");

        app.apply(AppCommand::TreeToggleNavigation)
            .expect("tree navigation should toggle");
        app.apply(AppCommand::TreeSearchAppend('d'))
            .expect("tree search should update");
        let static_view = render_to_text(&app, 120, 40);
        assert!(static_view.contains("| static"), "{static_view}");
        assert!(static_view.contains("deep/"), "{static_view}");
        assert!(static_view.contains("Search: d"), "{static_view}");

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn render_draws_viewer_hex_mode() {
        let root = temp_root("viewer-hex");
        let file_path = root.join("bin.dat");
        fs::write(
            &file_path,
            b"0123456789abcdef0123456789abcdef0123456789abcdef",
        )
        .expect("file should be creatable");

        let mut app = app_with_loaded_panels(root.clone());
        let index = app
            .active_panel()
            .entries
            .iter()
            .position(|entry| entry.path == file_path)
            .expect("file should be listed");
        app.active_panel_mut().cursor = index;
        app.apply(AppCommand::ViewEntry)
            .expect("viewer command should succeed");
        drain_background(&mut app);
        app.apply(AppCommand::ViewerToggleHex)
            .expect("hex mode should toggle");

        let frame = render_to_text(&app, 120, 40);
        assert!(
            frame.contains("context: ViewerHex"),
            "frame should show viewer hex key context"
        );
        assert!(
            frame.contains("00000000"),
            "frame should render hex offsets"
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn viewer_highlight_key_tracks_path_and_content_fingerprints() {
        let root = temp_root("viewer-highlight-key");
        let first_path = root.join("first.txt");
        let second_path = root.join("second.txt");
        let third_path = root.join("third.txt");
        fs::write(&first_path, "abc").expect("first fixture should be writable");
        fs::write(&second_path, "abc").expect("second fixture should be writable");
        fs::write(&third_path, "xyz").expect("third fixture should be writable");

        let first_viewer = rc_core::ViewerState::open(first_path.clone())
            .expect("first viewer fixture should open");
        let second_viewer = rc_core::ViewerState::open(second_path.clone())
            .expect("second viewer fixture should open");
        let third_viewer = rc_core::ViewerState::open(third_path.clone())
            .expect("third viewer fixture should open");
        let first_key = viewer_highlight_key(&first_viewer);
        let second_key = viewer_highlight_key(&second_viewer);
        let third_key = viewer_highlight_key(&third_viewer);
        assert_ne!(
            first_key, second_key,
            "cache key should differ for identical content at different paths"
        );
        assert_ne!(
            first_key, third_key,
            "cache key should differ for different content with the same byte length"
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn viewer_highlight_cache_populates_lines_incrementally() {
        let root = temp_root("viewer-highlight-incremental");
        let file_path = root.join("viewer.rs");
        let content = (0..200)
            .map(|index| format!("fn line_{index}() {{}}\n"))
            .collect::<String>();
        fs::write(&file_path, content).expect("viewer fixture should be writable");

        let viewer = rc_core::ViewerState::open(file_path).expect("viewer fixture should open");
        let resources = build_highlight_resources_for_skin(current_skin().as_ref())
            .expect("highlight resources should initialize");
        let mut cache = CachedViewerHighlight::new(&viewer, &resources);
        assert_eq!(
            cache.highlighted_lines.len(),
            0,
            "cache should start without precomputed highlighted lines"
        );
        while cache.highlighted_lines.len() < 5 {
            cache.highlight_towards(&viewer, 5, &resources);
            assert!(!cache.stopped);
        }
        assert_eq!(
            cache.highlighted_lines.len(),
            5,
            "highlighting should compute only the first requested window"
        );
        assert!(
            cache.highlighted_lines.len() < viewer.line_count(),
            "first window highlight should not eagerly process the entire file"
        );

        while cache.highlighted_lines.len() < 9 {
            cache.highlight_towards(&viewer, 9, &resources);
            assert!(!cache.stopped);
        }
        assert_eq!(
            cache.highlighted_lines.len(),
            9,
            "expanding the window should append only newly visible highlights"
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn viewer_end_renders_plain_text_before_highlighting_catches_up() {
        let root = temp_root("viewer-end-budget");
        let path = root.join("large.rs");
        let content: String = (0..10_000)
            .map(|index| format!("fn line_{index}() {{}}\n"))
            .collect();
        fs::write(&path, content).unwrap();
        let mut viewer = ViewerState::open(path).unwrap();
        viewer.move_end();
        let window = viewer_window(&viewer, 20, 80);
        assert_eq!(window, plain_viewer_window(&viewer, 20, 80));
        assert!(window.lines[0].to_string().contains("line_9999"));
        let guard = viewer_highlight_cache().lock().unwrap();
        assert!(
            guard.as_ref().unwrap().highlighted_lines.len() <= VIEWER_HIGHLIGHT_LINES_PER_FRAME
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn budgeted_highlighting_preserves_multiline_parse_state() {
        use syntect::easy::HighlightLines;

        let root = temp_root("viewer-multiline-budget");
        let path = root.join("multiline.rs");
        let content = format!(
            "/*\n{}*/\nfn after_comment() {{}}\n",
            "inside comment\n".repeat(150)
        );
        fs::write(&path, &content).unwrap();
        let viewer = ViewerState::open(path).unwrap();
        let resources = build_highlight_resources_for_skin(current_skin().as_ref()).unwrap();
        let mut cache = CachedViewerHighlight::new(&viewer, &resources);
        while cache.highlighted_lines.len() < viewer.line_count() {
            let before = cache.highlighted_lines.len();
            cache.highlight_towards(&viewer, viewer.line_count(), &resources);
            assert!(!cache.stopped);
            assert!(cache.highlighted_lines.len() - before <= VIEWER_HIGHLIGHT_LINES_PER_FRAME);
        }
        let syntax_set = highlight_syntax_set();
        let mut reference =
            HighlightLines::new(viewer_syntax(syntax_set, &viewer), &resources.theme);
        for (index, line) in content.lines().enumerate() {
            let spans: Vec<_> = reference
                .highlight_line(line, syntax_set)
                .unwrap()
                .into_iter()
                .map(|(style, text)| Span::styled(text.to_string(), syntect_style(style)))
                .collect();
            assert_eq!(cache.highlighted_lines[index], Line::from(spans));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn oversized_lines_stop_highlighting_without_retrying_invalid_state() {
        let root = temp_root("viewer-oversized-line");
        let path = root.join("long.rs");
        fs::write(
            &path,
            format!(
                "{}\nfn after() {{}}",
                "x".repeat(VIEWER_HIGHLIGHT_BYTES_PER_FRAME + 1)
            ),
        )
        .unwrap();
        let viewer = ViewerState::open(path).unwrap();
        let resources = build_highlight_resources_for_skin(current_skin().as_ref()).unwrap();
        let mut cache = CachedViewerHighlight::new(&viewer, &resources);
        cache.highlight_towards(&viewer, 2, &resources);
        assert!(cache.stopped);
        assert!(cache.highlighted_lines.is_empty());
        cache.highlight_towards(&viewer, 2, &resources);
        assert!(cache.highlighted_lines.is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn render_draws_help_overlay() {
        let root = temp_root("help");
        let mut app = AppState::new(root.clone()).expect("app should initialize");
        app.apply(AppCommand::OpenHelp)
            .expect("help route should open");

        let frame = render_to_text(&app, 120, 40);
        assert!(
            frame.contains("Help - File Manager"),
            "frame should include help title"
        );
        assert!(
            frame.contains("Tab/Shift-Tab"),
            "frame should include help viewer hint line"
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn file_manager_button_bar_keeps_f2_and_f9_semantically_distinct() {
        let root = temp_root("file-manager-button-bar");
        let mut app = AppState::new(root.clone()).expect("app should initialize");
        let keymap =
            rc_core::keymap::Keymap::bundled_mc_default().expect("bundled keymap should parse");
        app.set_keybinding_hints_from_keymap(&keymap);

        let frame = render_to_text(&app, 120, 40);
        assert_eq!(frame.matches("F2Menu").count(), 1, "{frame}");
        assert_eq!(frame.matches("F9PullDn").count(), 1, "{frame}");
        assert!(!frame.contains("F9Menu"), "{frame}");

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn file_manager_button_bar_labels_the_command_bound_to_each_function_key() {
        let root = temp_root("remapped-file-manager-button-bar");
        let mut app = AppState::new(root.clone()).expect("app should initialize");
        let keymap = rc_core::keymap::Keymap::parse(
            r#"
[filemanager]
OpenConfirmDialog = f2
"#,
        )
        .expect("custom keymap should parse");
        app.set_keybinding_hints_from_keymap(&keymap);

        let frame = render_to_text(&app, 120, 40);
        assert!(frame.contains("F2Rename"), "{frame}");
        assert!(!frame.contains("F2Menu"), "{frame}");

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[cfg(unix)]
    #[test]
    fn command_line_button_bar_shows_only_operational_hints() {
        let root = temp_root("command-line-button-bar");
        let mut app = AppState::new(root.clone()).expect("app should initialize");
        let keymap =
            rc_core::keymap::Keymap::bundled_mc_default().expect("bundled keymap should parse");
        app.set_keybinding_hints_from_keymap(&keymap);
        open_command_line_for_test(&mut app);

        let frame = render_to_text(&app, 160, 24);
        for hint in [
            "F1Help",
            "TabComplete",
            "EnterRun",
            "Alt-EnterFile",
            "Ctrl-x tTagged",
            "Ctrl-x Ctrl-tOther",
            "Ctrl-Shift-EnterPath",
            "Up/DownHistory",
            "EscClose",
        ] {
            assert!(frame.contains(hint), "missing {hint:?}\n{frame}");
        }
        for irrelevant in ["F3View", "F4Edit", "F5Copy", "F10Quit"] {
            assert!(
                !frame.contains(irrelevant),
                "shell mode retained {irrelevant:?}\n{frame}"
            );
        }

        let narrow_frame = render_to_text(&app, 60, 24);
        for essential in [
            "F1Help",
            "TabComplete",
            "EnterRun",
            "Alt-EnterFile",
            "EscClose",
        ] {
            assert!(
                narrow_frame.contains(essential),
                "narrow shell mode omitted {essential:?}\n{narrow_frame}"
            );
        }
        assert!(!narrow_frame.contains("F4Edit"), "{narrow_frame}");

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn render_draws_menu_overlay() {
        let root = temp_root("menu");
        let mut app = AppState::new(root.clone()).expect("app should initialize");
        app.apply(AppCommand::OpenMenuBarAt(1))
            .expect("menu route should open");

        let frame = render_to_text(&app, 120, 40);
        assert!(
            frame.contains("File"),
            "frame should include active menu title"
        );
        assert_eq!(
            frame.matches("File").count(),
            2,
            "menu title should appear in top menu and status, not be repeated in popup title"
        );
        assert!(
            frame.contains("Copy"),
            "frame should include menu entry labels"
        );
        assert!(
            frame.contains("F10"),
            "function-key shortcuts should keep all digits\n{frame}"
        );
        assert!(
            frame.contains("M-c"),
            "meta-key shortcuts should keep trailing characters\n{frame}"
        );

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[test]
    fn remote_links_render_as_available_menu_actions() {
        let root = temp_root("menu-remote-links");
        let mut app = AppState::new(root.clone()).expect("app should initialize");
        app.apply(AppCommand::OpenMenuBarAt(0))
            .expect("menu route should open");

        let buffer = render_to_buffer(&app, 120, 40);
        let enabled_cell = first_cell_for_text(&buffer, "Listing format...")
            .expect("implemented menu entry should render");
        for label in ["FTP link...", "Shell link...", "SFTP link..."] {
            let cell =
                first_cell_for_text(&buffer, label).expect("remote link menu entry should render");
            assert_eq!(cell.fg, enabled_cell.fg, "{label} must appear available");
            assert_eq!(cell.bg, enabled_cell.bg, "{label} must appear available");
        }

        fs::remove_dir_all(root).expect("temp root should be removable");
    }

    #[cfg(unix)]
    #[test]
    fn command_line_cursor_stays_visible_at_every_constrained_width() {
        use rc_core::CommandLineInput;

        let root = env::current_dir().expect("cwd");
        let mut app = AppState::new(root).expect("app");
        open_command_line_for_test(&mut app);
        app.handle_command_line_input(CommandLineInput::Paste(String::from(
            "printf 'wide: 你好 e\u{301}' and-a-very-long-tail",
        )))
        .expect("paste");

        for width in 1..=120 {
            let backend = TestBackend::new(width, 8);
            let mut terminal = Terminal::new(backend).expect("terminal");
            terminal.draw(|frame| render(frame, &app)).expect("render");
            let cursor = terminal.get_cursor_position().expect("cursor");
            assert!(cursor.x < width, "cursor escaped width {width}: {cursor:?}");
            assert!(cursor.y < 8, "cursor escaped height at width {width}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn command_line_sanitizes_shell_and_completion_display_fields() {
        use rc_core::{
            CommandLineInput, CompletionCandidate, CompletionEdit, CompletionIntent,
            CompletionOutcome, CompletionProvider, CompletionResponse, Settings, ShellDialect,
            ShellHistoryMode, ShellSettings,
        };

        let root = env::current_dir().expect("cwd");
        let mut app = AppState::new(root).expect("app");
        let settings = Settings {
            shell: ShellSettings::custom(
                "evil\u{1b}[31m-shell",
                ShellDialect::Posix,
                None,
                ShellHistoryMode::Session,
            )
            .expect("custom shell"),
            ..Settings::default()
        };
        app.replace_settings(settings);
        open_command_line_for_test(&mut app);
        app.handle_command_line_input(CommandLineInput::Complete(CompletionIntent::Forward))
            .expect("completion request");
        let request = app
            .take_pending_completion_requests()
            .pop()
            .expect("request");
        app.handle_completion_response(CompletionResponse {
            activation_id: request.activation_id,
            request_id: request.request_id,
            buffer_revision: request.buffer_revision,
            original_buffer: request.buffer,
            outcome: CompletionOutcome::Candidates {
                provider: CompletionProvider::Generic,
                candidates: vec![CompletionCandidate {
                    edit: CompletionEdit {
                        start_byte: 0,
                        end_byte: 0,
                        replacement: String::from("safe"),
                    },
                    display: String::from("candidate\u{1b}[2J"),
                    description: Some(String::from("line\nnext")),
                }],
                notice: None,
            },
        });

        let rendered = render_to_text(&app, 80, 12);
        assert!(!rendered.contains('\u{1b}'));
        assert!(rendered.contains("\\x1b"));
        assert!(!rendered.contains("line\nnext"));
    }

    #[cfg(unix)]
    #[test]
    fn halfwidth_kana_align_with_command_line_cursor_and_mouse() {
        use rc_core::CommandLineInput;

        for kana in ["ｶﾞ", "ﾊﾟ"] {
            let mut app = AppState::new(env::current_dir().expect("cwd")).expect("app");
            open_command_line_for_test(&mut app);
            let value = format!("a{kana}x");
            app.handle_command_line_input(CommandLineInput::Paste(value.clone()))
                .expect("paste");
            let session = app.command_line_session().expect("session");
            let prefix = command_line_prompt_layout(&app, session, 200).prefix_width as u16;

            // Scroll past the leading letter, then past the entire marked kana.
            for (input_width, x_offset) in [(5, 3), (4, 2), (3, 0)] {
                let width = prefix + input_width;
                let mut terminal = Terminal::new(TestBackend::new(width, 8)).expect("terminal");
                terminal.draw(|frame| render(frame, &app)).expect("render");
                let cursor = terminal.get_cursor_position().expect("cursor");
                let x = prefix + x_offset;
                let buffer = terminal.backend().buffer();
                assert_eq!(buffer[(x, cursor.y)].symbol(), "x", "{value}, {width}");
                assert_eq!(cursor.x, x + 1, "{value}, {width}");
                assert_eq!(command_line_cursor_for_column(&app, x, width), Some(3));
                if x_offset >= 2 {
                    assert_eq!(buffer[(x - 2, cursor.y)].symbol(), kana);
                    assert_eq!(command_line_cursor_for_column(&app, x - 1, width), Some(1));
                }
            }
            assert_eq!(display_column_slice(&value, 0, 2), "a");
        }
    }

    #[cfg(unix)]
    #[test]
    fn command_line_mouse_column_maps_to_grapheme_boundary() {
        use rc_core::CommandLineInput;

        let root = env::current_dir().expect("cwd");
        let mut app = AppState::new(root).expect("app");
        open_command_line_for_test(&mut app);
        app.handle_command_line_input(CommandLineInput::Paste(String::from("ab好cd")))
            .expect("paste");
        let session = app.command_line_session().expect("session");
        let layout = command_line_prompt_layout(&app, session, 100);
        assert_eq!(
            command_line_cursor_for_column(&app, (layout.prefix_width + 2) as u16, 100),
            Some(2)
        );
        assert_eq!(
            command_line_cursor_for_column(&app, (layout.prefix_width + 4) as u16, 100),
            Some(3)
        );
    }

    #[cfg(unix)]
    #[test]
    fn command_line_prompt_preserves_shell_identity_before_long_cwd() {
        use rc_core::{Settings, ShellDialect, ShellHistoryMode, ShellSettings};

        let root = env::current_dir().expect("cwd");
        let mut app = AppState::new(root).expect("app");
        app.replace_settings(Settings {
            shell: ShellSettings::custom(
                "fish",
                ShellDialect::Fish,
                None,
                ShellHistoryMode::Session,
            )
            .expect("custom fish"),
            ..Settings::default()
        });
        open_command_line_for_test(&mut app);
        let session = app.command_line_session().expect("session");
        let layout = command_line_prompt_layout(&app, session, 18);
        assert!(layout.prefix.contains("[fish]"), "{}", layout.prefix);
        assert!(layout.prefix.ends_with("> "), "{}", layout.prefix);
        assert!(layout.prefix_width <= 17);
    }

    #[cfg(unix)]
    #[test]
    fn command_line_pager_renders_at_every_tiny_height() {
        use rc_core::{
            CommandLineInput, CompletionCandidate, CompletionEdit, CompletionIntent,
            CompletionOutcome, CompletionProvider, CompletionResponse,
        };

        let root = env::current_dir().expect("cwd");
        let mut app = AppState::new(root).expect("app");
        open_command_line_for_test(&mut app);
        app.handle_command_line_input(CommandLineInput::Complete(CompletionIntent::Forward))
            .expect("completion request");
        let request = app
            .take_pending_completion_requests()
            .pop()
            .expect("request");
        app.handle_completion_response(CompletionResponse {
            activation_id: request.activation_id,
            request_id: request.request_id,
            buffer_revision: request.buffer_revision,
            original_buffer: request.buffer,
            outcome: CompletionOutcome::Candidates {
                provider: CompletionProvider::Generic,
                candidates: (0..10)
                    .map(|index| CompletionCandidate {
                        edit: CompletionEdit {
                            start_byte: 0,
                            end_byte: 0,
                            replacement: format!("candidate-{index}"),
                        },
                        display: format!("candidate-{index}"),
                        description: Some(String::from("description")),
                    })
                    .collect(),
                notice: None,
            },
        });

        for height in 1..=10 {
            let backend = TestBackend::new(24, height);
            let mut terminal = Terminal::new(backend).expect("terminal");
            terminal.draw(|frame| render(frame, &app)).expect("render");
            let cursor = terminal.get_cursor_position().expect("cursor");
            assert!(cursor.x < 24, "height {height}: {cursor:?}");
            assert!(cursor.y < height, "height {height}: {cursor:?}");
        }
    }
}
