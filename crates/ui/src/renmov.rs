use super::*;
use rc_core::{PairInputDialogState, RenMovPreview};

pub(super) fn render_pair_input(
    frame: &mut Frame,
    inner: Rect,
    skin: &UiSkin,
    input: &PairInputDialogState,
    preview: Option<&RenMovPreview>,
) {
    let [
        first_label,
        first,
        second_label,
        second,
        summary,
        result,
        footer,
    ] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    let style = skin.style("dialog", "_default_");
    let muted = skin.style("core", "disabled");
    let field = |focused| {
        Block::default()
            .borders(Borders::ALL)
            .border_set(skin.panel_border_set())
            .border_style(if focused {
                skin.style("dialog", "dfocus")
            } else {
                style
            })
            .style(skin.style("core", "input"))
    };
    frame.render_widget(
        Paragraph::new(input.first_prompt.as_str()).style(style),
        first_label,
    );
    frame.render_widget(
        Paragraph::new(input.second_prompt.as_str()).style(style),
        second_label,
    );
    let directory = field(input.focus == PairInputField::First);
    let name = field(input.focus == PairInputField::Second);
    let Some(preview) = preview else {
        frame.render_widget(
            Paragraph::new(input.first_value.as_str()).block(directory),
            first,
        );
        frame.render_widget(
            Paragraph::new(input.second_value.as_str()).block(name),
            second,
        );
        frame.render_widget(
            Paragraph::new("Tab next field | Enter accept | Esc cancel").style(muted),
            footer,
        );
        return;
    };
    let dir_area = directory.inner(first);
    let name_area = name.inner(second);
    frame.render_widget(directory, first);
    frame.render_widget(name, second);
    let keep = input.first_value.trim().is_empty();
    let editing_name = input.focus == PairInputField::Second;
    if keep {
        frame.render_widget(
            Paragraph::new("Keep original directory").style(muted.add_modifier(Modifier::DIM)),
            dir_area,
        );
        if !editing_name && !dir_area.is_empty() {
            frame.set_cursor_position((dir_area.x, dir_area.y));
        }
    } else {
        let end = input.first_value.len();
        render_field(
            frame,
            dir_area,
            &input.first_value,
            (!editing_name).then_some(end..end),
        );
    }
    render_field(
        frame,
        name_area,
        &input.second_value,
        editing_name.then(|| preview.name_selection.clone()),
    );
    if let Some(example) = &preview.example {
        frame.render_widget(Paragraph::new(example.as_str()).style(muted), summary);
    }
    let (enter, detail) = if let Some(action) = preview.action {
        let width = usize::from(result.width.saturating_sub(2));
        let path = sanitize_display_field(&preview.detail);
        let tail = if terminal_width(&path) > width {
            let skip = terminal_width(&path).saturating_sub(width.saturating_sub(1));
            format!(
                "…{}",
                display_column_slice(&path, skip, width.saturating_sub(1))
            )
        } else {
            path
        };
        (format!("Enter {action} | "), format!("→ {tail}"))
    } else {
        (String::new(), preview.detail.clone())
    };
    frame.render_widget(Paragraph::new(detail).style(style), result);
    let toggle = if keep { "Restore" } else { "Clear" };
    let hints = format!("{enter}F6 {toggle} | Tab Next | Esc");
    frame.render_widget(Paragraph::new(hints).style(muted), footer);
}

fn render_field(
    frame: &mut Frame,
    area: Rect,
    value: &str,
    selection: Option<std::ops::Range<usize>>,
) {
    if area.is_empty() {
        return;
    }
    let width = usize::from(area.width);
    let caret = selection.as_ref().map_or_else(
        || terminal_width(value),
        |range| terminal_width(&value[..range.end]),
    );
    let mut scroll = caret.saturating_sub(width - usize::from(selection.is_some()));
    // Align the viewport to a whole grapheme when the first cell is wide.
    if scroll > 0 {
        let mut start = 0;
        for symbol in value.graphemes(true) {
            if start >= scroll {
                break;
            }
            start += terminal_width(symbol);
        }
        scroll = start.min(caret);
    }
    let visible = display_column_slice(value, scroll, width);
    frame.render_widget(Paragraph::new(visible), area);
    if let Some(range) = selection {
        let x = area.x + (caret - scroll) as u16;
        if !range.is_empty() {
            let start = terminal_width(&value[..range.start]).saturating_sub(scroll) as u16;
            let highlight = Rect::new(area.x + start, area.y, x - area.x - start, 1);
            frame
                .buffer_mut()
                .set_style(highlight, Style::default().add_modifier(Modifier::REVERSED));
        }
        frame.set_cursor_position((x, area.y));
    }
}
