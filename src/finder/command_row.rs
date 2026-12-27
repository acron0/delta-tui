//! The command row: a finder's source command, shown with each `{query}` in it as the query
//! between quotes, and edited a segment at a time, so that no edit takes a quote.

use std::ops::Range;

use crate::text_input::TextInput;

/// What a command contains where what is typed in the query goes.
pub(crate) const QUERY: &str = "{query}";

/// `command` with `query`, quoted for the shell, in place of `{query}`; nothing to run if the
/// command has a query and it is empty, since there is nothing to search for.
pub(crate) fn filled_in(command: &str, query: &str) -> Option<String> {
    if command.contains(QUERY) && query.is_empty() {
        return None;
    }
    Some(command.replace(QUERY, &shell_words::quote(query)))
}

/// The command row's text: `command` with each `{query}` shown as `query` between quotes, so that
/// the query is there to see and to type in when empty; and the char range of the query within
/// each slot's quotes.
pub(crate) fn command_row(command: &str, query: &str) -> (String, Vec<Range<usize>>) {
    let len = query.chars().count();
    let mut text = String::new();
    let mut slots = vec![];
    for (n, part) in command.split(QUERY).enumerate() {
        if n > 0 {
            text.push('\'');
            let start = text.chars().count();
            text.push_str(query);
            slots.push(start..start + len);
            text.push('\'');
        }
        text.push_str(part);
    }
    (text, slots)
}

/// Where the text cursor is at the end of the query in the command row, or at the end of the
/// command without one.
fn query_end(command: &str, query: &str) -> usize {
    let (text, slots) = command_row(command, query);
    slots.first().map_or(text.chars().count(), |slot| slot.end)
}

/// A part of the command row that an edit changes: the query within the quotes of the `n`th
/// slot, or the `n`th part of the command between slots.
#[derive(Clone, Copy)]
enum Segment {
    Query(usize),
    Part(usize),
}

/// The segment of the command row the text cursor at `at` is in, and the char it starts at. The
/// cursor on a slot's opening quote is at the end of the part before it.
fn segment_at(command: &str, query: &str, at: usize) -> (Segment, usize) {
    let (_, slots) = command_row(command, query);
    let mut start = 0;
    for (n, slot) in slots.iter().enumerate() {
        if at < slot.start {
            return (Segment::Part(n), start);
        }
        if at <= slot.end {
            return (Segment::Query(n), slot.start);
        }
        start = slot.end + 1;
    }
    (Segment::Part(slots.len()), start)
}

/// A finder's command and query, with the text cursor in the row they make.
pub(crate) struct CommandRow {
    /// The source command, which may contain `{query}`.
    pub(crate) command: String,
    /// What fills `{query}` in the command.
    pub(crate) query: String,
    /// Whether the query is the app's starting query, selected: the first key that edits replaces
    /// it, and any other key unselects it.
    pub(crate) query_selected: bool,
    /// Where the text cursor is, in chars, in the row.
    cursor: usize,
    /// What the last kill in the row took, for ctrl+y to put back.
    killed: String,
}

impl CommandRow {
    /// `command` with `query` in it, selected if there is one, and the text cursor at its end.
    pub(crate) fn new(command: String, query: String) -> Self {
        Self {
            cursor: query_end(&command, &query),
            query_selected: !query.is_empty(),
            command,
            query,
            killed: String::new(),
        }
    }

    /// Whether the command has a `{query}` to fill in.
    pub(crate) fn has_query(&self) -> bool {
        self.command.contains(QUERY)
    }

    /// The command to run: the command with the query filled in, if there is one to run.
    pub(crate) fn filled_in(&self) -> Option<String> {
        filled_in(&self.command, &self.query)
    }

    /// The row's text, and the char range of the query in each slot (see [`command_row`]).
    pub(crate) fn slots(&self) -> (String, Vec<Range<usize>>) {
        command_row(&self.command, &self.query)
    }

    /// Put the text cursor at the end of the query, unselected.
    pub(crate) fn cursor_to_query_end(&mut self) {
        self.cursor = query_end(&self.command, &self.query);
        self.query_selected = false;
    }

    /// The row as a text input, with its text cursor and what its last kill took.
    pub(crate) fn input(&self) -> TextInput {
        let mut row = TextInput::default();
        row.value = self.slots().0;
        row.move_to(self.cursor);
        row.killed = self.killed.clone();
        row
    }

    /// Edit the row as `apply` edits a text input, within the segment the text cursor is in: the
    /// query, or the part of the command around it, so that an edit never takes a query's
    /// quotes. A key that changes nothing there, such as one moving the text cursor, moves the
    /// cursor as it would across the whole row, and does nothing if it would edit across the
    /// segment's edge. Says whether the command or the query changed.
    pub(crate) fn edit(&mut self, apply: impl Fn(&mut TextInput)) -> bool {
        // A key that edits replaces a selected query; any other key unselects it.
        if std::mem::take(&mut self.query_selected) {
            let row = self.input();
            let mut edited = row.clone();
            apply(&mut edited);
            if edited.value != row.value {
                self.query.clear();
                self.cursor = query_end(&self.command, &self.query);
                self.edit(apply);
                return true;
            }
        }
        let row = self.input();
        let at = row.position();
        let (segment, start) = segment_at(&self.command, &self.query, at);
        let mut parts: Vec<String> = self.command.split(QUERY).map(str::to_owned).collect();
        let text = match segment {
            Segment::Query(_) => &mut self.query,
            Segment::Part(n) => &mut parts[n],
        };
        let mut input = TextInput::default();
        input.value = text.clone();
        input.move_to(at - start);
        input.killed = std::mem::take(&mut self.killed);
        apply(&mut input);
        self.killed = std::mem::take(&mut input.killed);
        if input.value != *text {
            *text = input.value.clone();
            self.command = parts.join(QUERY);
            // A query edited in a later slot moves that slot along with the slots before it.
            let start = match segment {
                Segment::Query(n) => self.slots().1[n].start,
                Segment::Part(_) => start,
            };
            self.cursor = start + input.position();
            return true;
        }
        let mut moved = row.clone();
        apply(&mut moved);
        if moved.value == row.value {
            self.cursor = moved.position();
        }
        false
    }

    /// Edit the query alone as `apply` edits a text input, the text cursor kept within it, as
    /// the minimal row does: the rest of the command is not edited there. A key that edits
    /// replaces a selected query. Says whether the query changed.
    pub(crate) fn edit_query(&mut self, apply: impl Fn(&mut TextInput)) -> bool {
        let start = self.slots().1[0].start;
        let mut input = TextInput::default();
        input.value = self.query.clone();
        input.move_to(self.cursor.saturating_sub(start));
        input.killed = std::mem::take(&mut self.killed);
        if std::mem::take(&mut self.query_selected) {
            let mut edited = input.clone();
            apply(&mut edited);
            if edited.value != input.value {
                input.value.clear();
            }
        }
        apply(&mut input);
        self.killed = std::mem::take(&mut input.killed);
        self.cursor = start + input.position();
        let changed = input.value != self.query;
        self.query = input.value;
        changed
    }
}
