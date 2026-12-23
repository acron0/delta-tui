use std::borrow::Cow;

use crate::style::Style;
use unicode_segmentation::UnicodeSegmentation;

use crate::config::Config;
use crate::items::RenderedRow;
use crate::picker::PickerState;
use crate::ui::layout::opts;
use crate::ui::{DASHES, UiTree, layout_cursor, layout_span, repeat_chars};

const MAX_ITEMS_DISPLAY: usize = 10;

/// Layout the picker UI
pub(crate) fn layout_picker<'a>(
    layout: &mut UiTree<'a>,
    state: &'a PickerState,
    config: &Config,
    width: usize,
) {
    if state.is_one_row() {
        layout_one_row(layout, state, config);
        return;
    }
    layout_picker_list(layout, state, config, width, MAX_ITEMS_DISPLAY);
}

/// The picker as a list `rows` high, under a separator and the row of what is typed.
pub(crate) fn layout_picker_list<'a>(
    layout: &mut UiTree<'a>,
    state: &'a PickerState,
    config: &Config,
    width: usize,
    rows: usize,
) {
    // Separator line
    let separator_style = Style::from(&config.style.separator);
    repeat_chars(layout, width, DASHES, separator_style);

    if state.grid().is_some() {
        layout_grid(layout, state, config);
        return;
    }

    let prompt_style: Style = (&config.style.picker.prompt).into();
    layout.row(opts(), |layout| {
        // A list that is not searched has no search to show.
        if state.assigns_keys() {
            let heading = format!(" {}", state.prompt_text);
            layout_span(layout, (heading.into(), prompt_style));
            return;
        }

        layout_typed(
            layout,
            (state.filtered_count(), state.total_items()),
            &state.prompt_text,
            &state.input_state,
            config,
            width,
        );
    });

    // Calculate visible items range (scroll window)
    let cursor = state.cursor();
    let total_items = state.filtered_items().count();
    let visible_count = rows.min(total_items);
    let start = calculate_visible_range(cursor, total_items, rows);

    // Render items - always `rows` of them, for a fixed height
    let mut rendered_count = 0;
    for (display_idx, (original_idx, item)) in state
        .filtered_items()
        .enumerate()
        .skip(start)
        .take(visible_count)
    {
        let indices = state.match_indices(original_idx);
        layout_row(
            layout,
            item.display.as_ref().into(),
            indices.as_deref(),
            (display_idx == cursor).then(|| (&config.style.selection_line).into()),
            false,
            config,
            width,
        );
        rendered_count += 1;
    }

    // Fill remaining rows with empty lines to maintain fixed height
    for _ in rendered_count..rows {
        layout.row(opts(), |layout| {
            layout_span(layout, (" ".into(), Style::new()));
        });
    }
}

/// A finder's list `rows` high, under a separator and the row of what is typed, over a footer
/// showing the command the list comes from.
pub(crate) fn layout_finder_list<'a>(
    layout: &mut UiTree<'a>,
    finder: &'a crate::finder::Finder,
    config: &Config,
    width: usize,
    rows: usize,
) {
    let list = &finder.list;
    let tree = finder.tree.as_ref().filter(|_| finder.in_tree);
    // The input row between two lines, apart from the preview above and the list below.
    repeat_chars(layout, width, DASHES, Style::from(&config.style.separator));
    layout.row(opts(), |layout| {
        layout_finder_input(layout, finder, config, width);
    });
    repeat_chars(layout, width, DASHES, Style::from(&config.style.separator));

    let (cursor, matched) = match tree {
        Some(tree) => (tree.cursor(), tree.rows().len()),
        None => (list.cursor(), list.matched_count()),
    };
    // What a command that failed said comes first, and leaves the items the rest.
    let failure = list.failure().filter(|_| tree.is_none());
    let error_style = Style::from(&config.style.error_msg);
    let failure_rows: Vec<&str> =
        failure.map_or(vec![], |failure| failure.lines().take(rows).collect());
    for row in &failure_rows {
        layout.row(opts(), |layout| {
            let row = fit(row, width.saturating_sub(1)).into_owned();
            layout_span(layout, (format!(" {row}").into(), error_style));
        });
    }
    let rows = rows - failure_rows.len();

    let start = match tree {
        Some(tree) => tree.first_shown(rows),
        None => list.first_shown(rows),
    };
    let shown = (start..matched.min(start + rows)).collect::<Vec<_>>();
    let selected = |n: usize| (n == cursor).then(|| finder.selected_style(config));
    for &n in &shown {
        match tree {
            Some(tree) => {
                let row = &tree.rows()[n];
                let text = format!("{}{}", "  ".repeat(row.depth), row.name());
                layout_row(layout, text.into(), None, selected(n), true, config, width);
            }
            None => {
                let Some(item) = list.item(n) else {
                    continue;
                };
                let indices = list.match_indices(n);
                match &item.rendered {
                    Some(rendered) => {
                        layout_rendered_row(layout, rendered, &indices, selected(n), config, width);
                    }
                    None => {
                        layout_row(
                            layout,
                            item.display.as_str().into(),
                            Some(&indices),
                            selected(n),
                            true,
                            config,
                            width,
                        );
                    }
                }
            }
        }
    }
    for _ in shown.len()..rows {
        layout.row(opts(), |layout| {
            layout_span(layout, (" ".into(), Style::new()));
        });
    }
}

/// `text` cut to `width` columns, ending in `…` where it was cut.
pub(crate) fn fit(text: &str, width: usize) -> Cow<'_, str> {
    use unicode_width::UnicodeWidthStr;
    if text.width() <= width {
        return Cow::Borrowed(text);
    }
    let kept: String = text
        .chars()
        .scan(1, |used, c| {
            *used += UnicodeWidthStr::width(c.encode_utf8(&mut [0; 4]) as &str);
            (*used <= width).then_some(c)
        })
        .collect();
    Cow::Owned(format!("{kept}…"))
}

/// The row of what is typed in the modal picker: how many items match of how many, the name of
/// what is asked for, and the text, with the text cursor.
fn layout_typed<'a>(
    layout: &mut UiTree<'a>,
    (matched, total): (usize, usize),
    name: &str,
    input: &'a crate::text_input::TextInput,
    config: &Config,
    width: usize,
) {
    let prompt_style: Style = (&config.style.picker.prompt).into();
    let info_style: Style = (&config.style.picker.info).into();
    layout_text(
        layout,
        &[
            (format!(" {matched}/{total}  "), info_style),
            (format!("{name}: "), prompt_style),
        ],
        input,
        ("", Style::new()),
        width,
    );
}

/// `input`, with the text cursor, after the spans of `lead` and before `trail`. Text too long
/// for the row is cut, before the cursor at its start and after it at its end, so that the row
/// stays one row with the cursor in view.
fn layout_text<'a>(
    layout: &mut UiTree<'a>,
    lead: &[(String, Style)],
    input: &'a crate::text_input::TextInput,
    (trail, trail_style): (&str, Style),
    width: usize,
) {
    use unicode_width::UnicodeWidthStr;
    let lead_width: usize = lead.iter().map(|(text, _)| text.width()).sum();
    let budget = width.saturating_sub(lead_width + 1);
    for (text, style) in lead {
        layout_span(layout, (text.clone().into(), *style));
    }
    let (before, at_cursor, after) = input.split_at_cursor();
    let before = cut_start(before, budget);
    let mut room = budget.saturating_sub(before.width());
    let after: String = after
        .chars()
        .scan(0, |used, c| {
            *used += UnicodeWidthStr::width(c.encode_utf8(&mut [0; 4]) as &str);
            (*used <= room).then_some(c)
        })
        .collect();
    room = room.saturating_sub(after.width());
    layout_span(layout, (before, Style::new()));
    // At the end of the text the cursor is on the space after it, if there is one, so that
    // what follows does not move as the cursor does.
    let trail = match trail.strip_prefix(' ') {
        Some(rest) if at_cursor.is_empty() => rest,
        _ => trail,
    };
    layout_cursor(layout, at_cursor);
    layout_span(layout, (after.into(), Style::new()));
    if !trail.is_empty() {
        layout_span(layout, (fit(trail, room).into_owned().into(), trail_style));
    }
}

/// The finder's command row, being edited, after `lead` and before `trail`, the quotes around
/// the query `dim` (see [`crate::finder::command_row`]); cut to `width` as [`layout_text`] cuts
/// what is typed.
fn layout_command<'a>(
    layout: &mut UiTree<'a>,
    lead: &[(String, Style)],
    finder: &crate::finder::Finder,
    dim: Style,
    (trail, trail_style): (&str, Style),
    width: usize,
) {
    use unicode_width::UnicodeWidthChar;
    // The row as it shows, a char and its style at a time, and where the cursor is in it.
    let (_, slots) = crate::finder::command_row(&finder.command, &finder.query);
    let quote = |at: usize| {
        slots
            .iter()
            .any(|slot| at + 1 == slot.start || at == slot.end)
    };
    let shown: Vec<(char, Style)> = finder
        .row
        .value
        .chars()
        .enumerate()
        .map(|(at, c)| (c, if quote(at) { dim } else { Style::new() }))
        .collect();
    let cursor = finder.row.position();
    let width_of = |chars: &[(char, Style)]| -> usize {
        chars.iter().map(|(c, _)| c.width().unwrap_or(0)).sum()
    };
    let lead_width: usize = lead
        .iter()
        .map(|(text, _)| unicode_width::UnicodeWidthStr::width(text.as_str()))
        .sum();
    let budget = width.saturating_sub(lead_width + 1);
    for (text, style) in lead {
        layout_span(layout, (text.clone().into(), *style));
    }
    // What is before the cursor, cut at its start to fit, as `cut_start` cuts.
    let mut before = &shown[..cursor];
    let cut = width_of(before) > budget;
    while width_of(before) + usize::from(cut) > budget && !before.is_empty() {
        before = &before[1..];
    }
    if cut {
        layout_span(layout, ("…".into(), Style::new()));
    }
    let mut room = budget.saturating_sub(width_of(before) + usize::from(cut));
    let spans = |chars: &[(char, Style)]| {
        let mut spans: Vec<(String, Style)> = vec![];
        for &(c, style) in chars {
            match spans.last_mut() {
                Some((text, last)) if *last == style => text.push(c),
                _ => spans.push((c.to_string(), style)),
            }
        }
        spans
    };
    for (text, style) in spans(before) {
        layout_span(layout, (text.into(), style));
    }
    let at_cursor = shown
        .get(cursor)
        .map(|&(c, _)| c.to_string())
        .unwrap_or_default();
    // At the end, on the space after the command, as in `layout_text`.
    let trail = match trail.strip_prefix(' ') {
        Some(rest) if at_cursor.is_empty() => rest,
        _ => trail,
    };
    layout_cursor(layout, at_cursor);
    let mut after = &shown[(cursor + 1).min(shown.len())..];
    while width_of(after) > room {
        after = &after[..after.len() - 1];
    }
    room = room.saturating_sub(width_of(after));
    for (text, style) in spans(after) {
        layout_span(layout, (text.into(), style));
    }
    if !trail.is_empty() {
        layout_span(layout, (fit(trail, room).into_owned().into(), trail_style));
    }
}

/// A finder's row of what is typed, and nothing that is always the same, as in rgi: in the
/// command mode the command with the query in it; in the filter the filter; in the tree, where
/// nothing is typed, nothing.
fn layout_finder_input<'a>(
    layout: &mut UiTree<'a>,
    finder: &'a crate::finder::Finder,
    config: &Config,
    width: usize,
) {
    let dim: Style = (&config.style.picker.info).into();
    // Nothing is typed in the tree.
    if finder.in_tree {
        layout_span(layout, (" ".into(), Style::new()));
        return;
    }
    if let Some(argv) = &finder.asking {
        let program = crate::finder::rerun::program(argv).unwrap_or_default();
        let question = format!(
            " OK to rerun command on change? `{}` [y/n/a: always run {program}]",
            shell_words::join(argv)
        );
        layout_span(
            layout,
            (
                fit(&question, width).into_owned().into(),
                (&config.style.picker.prompt).into(),
            ),
        );
        return;
    }
    if config.general.finder_pipeline && (!finder.piped || finder.piped_from.is_some()) {
        return layout_finder_pipeline(layout, finder, dim, width);
    }
    let margin = [(" ".to_owned(), Style::new())];
    match finder.mode {
        crate::finder::Mode::Command => {
            layout_command(layout, &margin, finder, dim, ("", dim), width);
        }
        crate::finder::Mode::Filter => {
            layout_text(layout, &margin, &finder.input, ("", dim), width);
        }
    }
}

/// The column left of an item's row: the cursor's bar if the row is selected, in `selected`, the
/// style of the selected row; else the bar of a screen's selected section if `bar`, else a space.
fn layout_gutter(layout: &mut UiTree<'_>, selected: Option<Style>, bar: bool, config: &Config) {
    let style = &config.style;
    let (symbol, gutter_style) = match selected {
        Some(selected) => (style.cursor.symbol, selected.patch((&style.cursor).into())),
        None if bar => (style.selection_bar.symbol, (&style.selection_bar).into()),
        None => (' ', Style::new()),
    };
    layout_span(layout, (symbol.to_string().into(), gutter_style));
}

/// A finder's row of what is typed as a shell pipeline, with `finder-pipeline`: its command,
/// the query filled in, or where rows piped in came from, piped to delta tui's own filter,
/// `<command> | Δ <filter>`, the text the input mode edits in its place and the rest `dim`, an
/// empty query or filter shown as `''`.
fn layout_finder_pipeline<'a>(
    layout: &mut UiTree<'a>,
    finder: &'a crate::finder::Finder,
    dim: Style,
    width: usize,
) {
    use crate::finder::Mode;
    // The filter is always shown, `''` with none, so that it is there to see.
    let filter = |text: &str| format!(" | Δ {text}");
    if finder.mode == Mode::Command {
        let margin = [(" ".to_owned(), Style::new())];
        let filter_trail = filter(&shell_words::quote(&finder.input.value));
        return layout_command(layout, &margin, finder, dim, (&filter_trail, dim), width);
    }
    // Rows piped in have where they came from in place of a command.
    let command = match &finder.piped_from {
        Some(from) => from.clone(),
        None => crate::finder::command_row(&finder.command, &finder.query).0,
    };
    // A lead too long to leave room for what is typed is cut at its start.
    let lead = command + &filter("");
    let lead = cut_start(&lead, width / 2);
    layout_text(
        layout,
        &[(" ".to_owned(), Style::new()), (lead.into_owned(), dim)],
        &finder.input,
        ("", dim),
        width,
    );
}

/// `text` cut at its start to `width` columns, starting with `…` where it was cut.
fn cut_start(text: &str, width: usize) -> Cow<'_, str> {
    use unicode_width::UnicodeWidthStr;
    if text.width() <= width {
        return Cow::Borrowed(text);
    }
    let kept: String = text
        .chars()
        .rev()
        .scan(1, |used, c| {
            *used += UnicodeWidthStr::width(c.encode_utf8(&mut [0; 4]) as &str);
            (*used <= width).then_some(c)
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    Cow::Owned(format!("…{kept}"))
}

/// An item's row: its gutter ([`layout_gutter`]), and if it is selected the row in `selected`,
/// the style of the selected row, across it; then its text with the letters `indices` gives
/// marked as search matches are.
fn layout_row<'a>(
    layout: &mut UiTree<'a>,
    text: Cow<'a, str>,
    indices: Option<&[usize]>,
    selected: Option<Style>,
    bar: bool,
    config: &Config,
    width: usize,
) {
    let is_selected = selected.is_some();
    let style = selected.unwrap_or_default();
    let text = match fit(&text, width.saturating_sub(1)) {
        Cow::Owned(cut) => Cow::Owned(cut),
        Cow::Borrowed(_) => text,
    };
    layout.row(opts(), |layout| {
        layout_gutter(layout, selected, bar, config);
        let used = 1 + unicode_width::UnicodeWidthStr::width(text.as_ref());
        match indices {
            Some(indices) => render_highlighted_text(layout, &text, indices, style, config),
            None => layout_span(layout, (text, style)),
        }
        // The selected item's style runs to the end of its row, so that the row stands out.
        if is_selected {
            layout_span(
                layout,
                (" ".repeat(width.saturating_sub(used)).into(), style),
            );
        }
    });
}

/// A row as the renderer drew it, as [`layout_row`] lays out a finder's row of text: with its
/// gutter and the selected row's style, `selected`, over the renderer's colors, as in rgi, the
/// characters at `indices` marked as matches, and cut to `width`.
fn layout_rendered_row<'a>(
    layout: &mut UiTree<'a>,
    row: &RenderedRow,
    indices: &[usize],
    selected: Option<Style>,
    config: &Config,
    width: usize,
) {
    use unicode_width::UnicodeWidthStr;
    let is_selected = selected.is_some();
    let base = selected.unwrap_or_default();
    let highlight: Style = (&config.style.search_match).into();
    let room = width.saturating_sub(1);
    let total: usize = row.spans.iter().map(|(text, _)| text.width()).sum();
    // Room for `…` where the row is cut.
    let keep = if total > room {
        room.saturating_sub(1)
    } else {
        room
    };
    let mut spans: Vec<(String, Style)> = vec![];
    let mut used = 0;
    let mut n = 0;
    'spans: for (text, span_style) in &row.spans {
        for grapheme in text.graphemes(true) {
            if used + grapheme.width() > keep {
                break 'spans;
            }
            used += grapheme.width();
            // The selected row's style over the renderer's colors, so that it shows across them.
            let mut style = match selected {
                Some(selected) => span_style.patch(selected),
                None => *span_style,
            };
            if indices.contains(&n) {
                style = style.patch(highlight);
            }
            n += 1;
            match spans.last_mut() {
                Some((last, last_style)) if *last_style == style => last.push_str(grapheme),
                _ => spans.push((grapheme.to_owned(), style)),
            }
        }
    }
    if total > room {
        spans.push(("…".to_owned(), base));
        used += 1;
    }
    layout.row(opts(), |layout| {
        layout_gutter(layout, selected, true, config);
        for (text, style) in spans {
            layout_span(layout, (text.into(), style));
        }
        if is_selected {
            layout_span(layout, (" ".repeat(room.saturating_sub(used)).into(), base));
        }
    });
}

/// The items in their columns side by side, each under its heading, leaving out
/// columns with none. The columns scroll together, to keep the cursor in view.
fn layout_grid<'a>(layout: &mut UiTree<'a>, state: &'a PickerState, config: &Config) {
    let Some(grid) = state.grid() else {
        return;
    };
    let heading_style: Style = (&config.style.picker.prompt).into();
    let columns: Vec<(usize, Vec<usize>)> = (0..grid.headings.len())
        .map(|column| (column, state.column_positions(column)))
        .filter(|(_, positions)| !positions.is_empty())
        .collect();
    let longest = columns
        .iter()
        .map(|(_, positions)| positions.len())
        .max()
        .unwrap_or(0);
    let cursor_row = columns
        .iter()
        .find_map(|(_, positions)| positions.iter().position(|&p| p == state.cursor()))
        .unwrap_or(0);
    let start = calculate_visible_range(cursor_row, longest, MAX_ITEMS_DISPLAY);
    let items: Vec<_> = state.filtered_items().map(|(_, item)| item).collect();

    layout.row(opts().gap(3), |layout| {
        for (column, positions) in &columns {
            layout.col(opts(), |layout| {
                layout.row(opts(), |layout| {
                    let heading = format!(" {}", grid.headings[*column]);
                    layout_span(layout, (heading.into(), heading_style));
                });
                for row in start..start + MAX_ITEMS_DISPLAY {
                    layout.row(opts(), |layout| match positions.get(row) {
                        Some(&position) => {
                            layout_item(layout, items[position], position == state.cursor(), config)
                        }
                        None => layout_span(layout, (" ".into(), Style::new())),
                    });
                }
            });
        }
    });
}

/// An item's row: the cursor's bar if it is selected, then its text.
fn layout_item<'a>(
    layout: &mut UiTree<'a>,
    item: &'a crate::picker::PickerItem,
    is_selected: bool,
    config: &Config,
) {
    if is_selected {
        let cursor_style =
            Style::from(&config.style.selection_line).patch((&config.style.cursor).into());
        let indicator = format!("{}", config.style.cursor.symbol);
        layout_span(layout, (indicator.into(), cursor_style));
        layout_span(
            layout,
            (
                item.display.as_ref().into(),
                (&config.style.selection_line).into(),
            ),
        );
    } else {
        layout_span(layout, (" ".into(), Style::new()));
        layout_span(layout, (item.display.as_ref().into(), Style::new()));
    }
}

/// The selected item alone, its number, and any search typed in the list: no
/// more than that, so that the screen above stays in view. The number is the
/// digit that selects the item, so the first is 0; an item one row passes
/// over has none.
fn layout_one_row<'a>(layout: &mut UiTree<'a>, state: &'a PickerState, config: &Config) {
    let prompt_style: Style = (&config.style.picker.prompt).into();
    let info_style: Style = (&config.style.picker.info).into();
    let selection_style: Style = (&config.style.selection_line).into();
    layout.row(opts(), |layout| {
        let (number, last) = state.one_row_number();
        let number = number.map_or("-".to_owned(), |n| n.to_string());
        layout_span(layout, (format!(" {number}/{last}  ").into(), info_style));
        layout_span(
            layout,
            (format!("{}: ", state.prompt_text).into(), prompt_style),
        );
        if let Some(item) = state.selected() {
            layout_span(layout, (item.display.as_ref().into(), selection_style));
        }
        if !state.pattern().is_empty() {
            layout_span(
                layout,
                (format!("   filter: {}", state.pattern()).into(), info_style),
            );
        }
    });
}

/// Calculate the visible range start for scrolling based on cursor position
fn calculate_visible_range(cursor: usize, total: usize, max_items: usize) -> usize {
    if total <= max_items {
        return 0;
    }

    // Center the cursor in the visible window
    let half = max_items / 2;
    if cursor < half {
        0
    } else if cursor >= total - half {
        total - max_items
    } else {
        cursor - half
    }
}

/// Render text with specific characters highlighted (for fuzzy match visualization)
fn render_highlighted_text<'a>(
    layout: &mut UiTree<'a>,
    text: &str,
    highlight_indices: &[usize],
    base_style: Style,
    config: &Config,
) {
    let highlight_style: Style = (&config.style.search_match).into();

    let mut buffer = String::new();

    for (idx, grapheme) in text.graphemes(true).enumerate() {
        let should_highlight = highlight_indices.contains(&idx);

        if should_highlight {
            // Flush non-highlighted buffer
            if !buffer.is_empty() {
                layout_span(layout, (Cow::Owned(buffer.clone()), base_style));
                buffer.clear();
            }
            // Render highlighted character, over the row's style
            layout_span(
                layout,
                (
                    Cow::Owned(grapheme.to_string()),
                    base_style.patch(highlight_style),
                ),
            );
        } else {
            buffer.push_str(grapheme);
        }
    }

    // Flush remaining buffer
    if !buffer.is_empty() {
        layout_span(layout, (Cow::Owned(buffer), base_style));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::picker::{PickerData, PickerItem, PickerState};
    use crate::ui::layout::LayoutTree;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use itertools::Itertools;
    use std::collections::BTreeMap;

    /// Create a default test config for picker tests
    fn test_config() -> Config {
        use crate::config::{GeneralConfig, PickerBindingsConfig, StyleConfig};

        let mut binding_errors = Vec::new();
        Config {
            general: GeneralConfig::default(),
            style: StyleConfig::default(),
            bindings: crate::bindings::Bindings::from_menus(BTreeMap::new(), &mut binding_errors),
            picker_bindings: crate::config::PickerBindings::from_config(
                PickerBindingsConfig::default(),
                &mut binding_errors,
            ),
            binding_errors,
            file: figment::Figment::new(),
        }
    }

    fn create_test_items() -> Vec<PickerItem> {
        vec![
            PickerItem::new("main", PickerData::Item("main".to_string())),
            PickerItem::new("develop", PickerData::Item("develop".to_string())),
            PickerItem::new("feature/test", PickerData::Item("feature/test".to_string())),
            PickerItem::new("feature/new", PickerData::Item("feature/new".to_string())),
            PickerItem::new("bugfix/123", PickerData::Item("bugfix/123".to_string())),
        ]
    }

    /// Render the picker layout to a string for testing purposes.
    /// Note: ASCII only — does not support Unicode beyond single-byte chars.
    fn render_to_string(
        computed: crate::ui::layout::Computed<'_, crate::ui::Span<'_>, Style>,
        width: usize,
        height: usize,
    ) -> String {
        let mut grid = vec![' '; height * width];

        for item in computed.iter() {
            let x0 = item.pos[0] as usize;
            let y0 = item.pos[1] as usize;
            let item_width = item.size[0] as usize;
            let text = match item.data {
                crate::ui::layout::Payload::Leaf(crate::ui::Span(cow, _)) => cow.as_ref(),
                crate::ui::layout::Payload::Container(_style) => "",
            };

            for (i, c) in text.chars().take(item_width).enumerate() {
                if y0 < height && x0 + i < width {
                    grid[y0 * width + (x0 + i)] = c;
                }
            }
        }

        grid.chunks(width)
            .map(|row| row.iter().collect::<String>().trim_end().to_string())
            .join("\n")
    }

    #[test]
    fn test_picker_empty_input() {
        let items = create_test_items();
        let state = PickerState::new("Select branch", items, false);
        let config = test_config();

        let mut layout = LayoutTree::new();
        layout.col(crate::ui::layout::opts(), |layout| {
            layout_picker(layout, &state, &config, 40);
        });
        insta::assert_snapshot!(render_to_string(layout.compute([40, 15]), 40, 15));
    }

    #[test]
    fn test_picker_with_filter() {
        let items = create_test_items();
        let mut state = PickerState::new("Select branch", items, false);

        // Type "fea" to filter
        state
            .input_state
            .handle_key_event(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::empty()));
        state
            .input_state
            .handle_key_event(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::empty()));
        state
            .input_state
            .handle_key_event(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::empty()));
        state.update_filter();

        let config = test_config();

        let mut layout = LayoutTree::new();
        layout.col(crate::ui::layout::opts(), |layout| {
            layout_picker(layout, &state, &config, 40);
        });
        insta::assert_snapshot!(render_to_string(layout.compute([40, 15]), 40, 15));
    }

    #[test]
    fn test_picker_cursor_movement() {
        let items = create_test_items();
        let mut state = PickerState::new("Select branch", items, false);

        // Move cursor to third item
        state.next();
        state.next();

        let config = test_config();

        let mut layout = LayoutTree::new();
        layout.col(crate::ui::layout::opts(), |layout| {
            layout_picker(layout, &state, &config, 40);
        });
        insta::assert_snapshot!(render_to_string(layout.compute([40, 15]), 40, 15));
    }

    #[test]
    fn test_picker_scroll_many_items() {
        // Create 20 items to test scrolling
        let items: Vec<_> = (0..20)
            .map(|i| {
                PickerItem::new(
                    format!("branch-{:02}", i),
                    PickerData::Item(format!("branch-{:02}", i)),
                )
            })
            .collect();

        let mut state = PickerState::new("Select branch", items, false);
        let config = test_config();

        // Move cursor to middle (position 10)
        for _ in 0..10 {
            state.next();
        }

        let mut layout = LayoutTree::new();
        layout.col(crate::ui::layout::opts(), |layout| {
            layout_picker(layout, &state, &config, 40);
        });
        insta::assert_snapshot!(render_to_string(layout.compute([40, 15]), 40, 15));
    }

    #[test]
    fn test_picker_scroll_near_end() {
        // Create 20 items to test scrolling near the end
        let items: Vec<_> = (0..20)
            .map(|i| {
                PickerItem::new(
                    format!("branch-{:02}", i),
                    PickerData::Item(format!("branch-{:02}", i)),
                )
            })
            .collect();

        let mut state = PickerState::new("Select branch", items, false);
        let config = test_config();

        // Move cursor near end (position 18)
        for _ in 0..18 {
            state.next();
        }

        let mut layout = LayoutTree::new();
        layout.col(crate::ui::layout::opts(), |layout| {
            layout_picker(layout, &state, &config, 40);
        });
        insta::assert_snapshot!(render_to_string(layout.compute([40, 15]), 40, 15));
    }

    #[test]
    fn test_picker_filtered_with_navigation() {
        let items = create_test_items();
        let mut state = PickerState::new("Select branch", items, false);

        // Filter to get feature branches
        state
            .input_state
            .handle_key_event(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::empty()));
        state
            .input_state
            .handle_key_event(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::empty()));
        state
            .input_state
            .handle_key_event(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::empty()));
        state.update_filter();

        // Navigate to second item
        state.next();

        let config = test_config();

        let mut layout = LayoutTree::new();
        layout.col(crate::ui::layout::opts(), |layout| {
            layout_picker(layout, &state, &config, 40);
        });
        insta::assert_snapshot!(render_to_string(layout.compute([40, 15]), 40, 15));
    }

    #[test]
    fn test_picker_with_custom_input() {
        let items = create_test_items();
        let mut state = PickerState::new("New branch", items, true);

        // Type a custom branch name
        state
            .input_state
            .handle_key_event(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::empty()));
        state
            .input_state
            .handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::empty()));
        state.update_filter();

        let config = test_config();

        let mut layout = LayoutTree::new();
        layout.col(crate::ui::layout::opts(), |layout| {
            layout_picker(layout, &state, &config, 40);
        });
        insta::assert_snapshot!(render_to_string(layout.compute([40, 15]), 40, 15));
    }

    #[test]
    fn test_picker_no_matches() {
        let items = create_test_items();
        let mut state = PickerState::new("Select branch", items, false);

        // Type something that doesn't match
        state
            .input_state
            .handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::empty()));
        state
            .input_state
            .handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::empty()));
        state
            .input_state
            .handle_key_event(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::empty()));
        state.update_filter();

        let config = test_config();

        let mut layout = LayoutTree::new();
        layout.col(crate::ui::layout::opts(), |layout| {
            layout_picker(layout, &state, &config, 40);
        });
        insta::assert_snapshot!(render_to_string(layout.compute([40, 15]), 40, 15));
    }

    #[test]
    fn test_picker_narrow_width() {
        let items = create_test_items();
        let state = PickerState::new("Select", items, false);
        let config = test_config();

        let mut layout = LayoutTree::new();
        layout.col(crate::ui::layout::opts(), |layout| {
            layout_picker(layout, &state, &config, 20);
        });
        insta::assert_snapshot!(render_to_string(layout.compute([20, 15]), 20, 15));
    }
}
