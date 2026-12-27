//! The finder: a screen for finding something and going to it, with a preview of the selected
//! item above a filtered list. What it lists, previews and does with an item is a finder app,
//! defined in config ([`app`]). It is a screen on the stack, so what it opens goes on top of it,
//! and coming back finds it as it was.
//!
//! [`open`] makes finders, [`keys`] handles what is pressed in them, [`list`] runs the source
//! into the list, [`command_row`] edits the command, [`preview`] renders the selected item's
//! preview, and [`tree`] shows the list's paths as a tree.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use crate::{
    Res, app::App, items::RenderParams, prompt::HistoryKind, term::Term, text_input::TextInput,
};

pub(crate) mod app;
pub(crate) mod command_row;
pub(crate) mod filter;
mod keys;
pub(crate) mod line;
pub(crate) mod list;
mod open;
pub(crate) mod palette;
pub(crate) mod preview;
mod replace;
pub(crate) mod tree;

use command_row::CommandRow;
pub(crate) use keys::{handle_key, handle_mouse, paste};
use list::{Kind, List};
use open::Chooser;
pub(crate) use open::{Chosen, Given, choose, finder_screen, open_app};
pub(crate) use preview::View;
use preview::{Preview, Wanted};
use tree::Tree;

/// The rows the list takes, as a share of the terminal's: the rest is the preview's.
const LIST_SHARE: u16 = 30;
const LIST_MIN_ROWS: u16 = 3;

/// Where a finder's items come from.
pub(crate) enum Source {
    /// Its command, run again as the command or its query changes.
    Command,
    /// Rows piped to delta tui, which the input row shows as `<stdin>` in place of a command.
    Stdin,
    /// A provider's list, given by delta tui.
    Provider,
    /// The items a menu asks to choose one of.
    Chooser(Chooser),
}

pub(crate) struct Finder {
    /// The app this finder is.
    pub(crate) app: app::App,
    source: Source,
    /// The background of the selected row, if any: that of the line `cat-command` highlights.
    selected_background: Option<crate::style::Color>,
    /// The filter: what is typed in the filter mode.
    pub(crate) input: TextInput,
    /// The command, with its query.
    pub(crate) row: CommandRow,
    pub(crate) mode: Mode,
    /// When the command, filled in, is to run again, after the query or the command changed.
    run_due: Option<Instant>,
    pub(crate) list: List,
    /// The directory the items' paths are from.
    root: PathBuf,
    history: Option<History>,
    pub(crate) preview: Preview,
    /// The tree, if it is shown rather than the list.
    pub(crate) tree: Option<Tree>,
    /// The list's version the tree was last made from.
    tree_of: (u64, usize),
}

/// What the row of what is typed edits.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Mode {
    /// The command, with the query in it, which runs again as either changes.
    Command,
    /// What filters the items the command last listed.
    Filter,
    /// The minimal row: only what is searched for (see [`Finder::minimal_edits`]).
    Minimal,
}

/// What the minimal row edits.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum MinimalEdits {
    /// The query alone, the rest of the command shown around it.
    Query,
    /// The whole command, with no filter.
    Command,
    /// The filter alone, with no command.
    Filter,
}

impl Mode {
    #[cfg(test)]
    pub(crate) fn name(self) -> &'static str {
        match self {
            Mode::Command => "command",
            Mode::Filter => "filter",
            Mode::Minimal => "minimal",
        }
    }
}

/// A text typed in a finder that is remembered, each in its own history.
#[derive(Clone, Copy, PartialEq)]
enum Remembered {
    Query,
    Command,
    Filter,
}

impl Remembered {
    fn name(self) -> &'static str {
        match self {
            Remembered::Query => "query",
            Remembered::Command => "command",
            Remembered::Filter => "filter",
        }
    }
}

/// What was typed before, while alt+up and alt+down step through it.
struct History {
    /// The text whose history this is, kept while alt+up and alt+down step through it, as
    /// recalling a command can change which text the input mode remembers.
    which: Remembered,
    entries: Vec<String>,
    position: usize,
    draft: String,
}

impl Finder {
    /// The finder `app` is, from `source`, listing `rows` if given, else running its source as
    /// `runs` says, with its starting query.
    pub(crate) fn new(app: app::App, runs: list::Runs, source: Source, rows: Option<&str>) -> Self {
        let root = runs.root.clone();
        let (command, list) = match rows {
            Some(text) => (String::new(), List::of_text(text, runs)),
            None => (
                app.source.clone(),
                List::of_command(command_row::filled_in(&app.source, &app.query), runs),
            ),
        };
        Self {
            source,
            selected_background: None,
            input: TextInput::default(),
            row: CommandRow::new(command, app.query.clone()),
            mode: app.start,
            run_due: None,
            list,
            preview: Preview::new(root.clone()),
            root,
            history: None,
            tree: None,
            tree_of: (0, 0),
            app,
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.app.name
    }

    pub(crate) fn source(&self) -> &Source {
        &self.source
    }

    /// What the minimal row edits: what is searched for. With search results, or before the
    /// command has printed anything, the query if the command has one; with search results and
    /// no query, the whole command; with paths, other text, or no command, the filter.
    pub(crate) fn minimal_edits(&self) -> MinimalEdits {
        let kind = self.list.kind();
        match self.source {
            Source::Command if matches!(kind, Some(Kind::Paths | Kind::Text)) => {
                MinimalEdits::Filter
            }
            Source::Command if self.row.has_query() => MinimalEdits::Query,
            Source::Command if kind == Some(Kind::Matches) => MinimalEdits::Command,
            _ => MinimalEdits::Filter,
        }
    }

    /// The text alt+up steps through the history of in the input mode the finder is in: in the
    /// command, the query if the command has one, else the command.
    fn remembered(&self) -> Remembered {
        let in_command = match self.mode {
            Mode::Command => true,
            Mode::Filter => false,
            Mode::Minimal => self.minimal_edits() != MinimalEdits::Filter,
        };
        match in_command {
            true if self.row.has_query() => Remembered::Query,
            true => Remembered::Command,
            false => Remembered::Filter,
        }
    }

    /// Whether what is typed edits the filter: in the filter, and in a minimal row that edits
    /// it.
    fn edits_filter(&self) -> bool {
        match self.mode {
            Mode::Filter => true,
            Mode::Minimal => self.minimal_edits() == MinimalEdits::Filter,
            Mode::Command => false,
        }
    }

    fn remembered_text(&self, which: Remembered) -> &str {
        match which {
            Remembered::Query => &self.row.query,
            Remembered::Command => &self.row.command,
            Remembered::Filter => &self.input.value,
        }
    }

    fn history_kind(&self, which: Remembered) -> HistoryKind {
        HistoryKind::Finder(self.app.name.clone(), which.name())
    }

    /// What to remember of what was typed: the query and the command if they were edited, and
    /// the filter, each in its own history.
    fn typed_to_remember(&self) -> Vec<(HistoryKind, String)> {
        let edited = [
            (Remembered::Query, self.row.query != self.app.query),
            (Remembered::Command, self.row.command != self.app.source),
            (Remembered::Filter, true),
        ];
        edited
            .into_iter()
            .filter(|&(which, edited)| edited && !self.remembered_text(which).is_empty())
            .map(|(which, _)| {
                let text = self.remembered_text(which).to_owned();
                (self.history_kind(which), text)
            })
            .collect()
    }

    /// The fields of the selected item: in the tree, a file's path as `text` and as `file`, with
    /// no line, and nothing for a directory.
    fn selected_fields(&self) -> Option<HashMap<String, String>> {
        match &self.tree {
            Some(tree) => tree
                .selected_path()
                .filter(|path| !path.ends_with('/'))
                .map(|path| {
                    [
                        ("text".to_owned(), path.clone()),
                        ("file".to_owned(), path),
                        ("line".to_owned(), String::new()),
                    ]
                    .into()
                }),
            None => self.list.selected_item().map(|item| item.fields.clone()),
        }
    }

    /// What the selected item's preview is to show, if the app has a preview and an item is
    /// selected.
    fn wanted(&self) -> Option<Wanted> {
        Wanted::of(&self.app, &self.selected_fields()?, &self.root)
    }

    /// Switch between the list and the tree, changing how the files are gone through but not
    /// which is selected.
    fn toggle_tree(&mut self) {
        if let Some(tree) = self.tree.take() {
            // Back in the list, on the file the tree's cursor is on.
            if let Some(path) = tree.selected_path().filter(|path| !path.ends_with('/')) {
                self.list.select(&path);
            }
            return;
        }
        // The tree is of the files the rows lead to.
        if !matches!(self.list.kind(), Some(Kind::Paths | Kind::Matches)) {
            return;
        }
        let Some(path) = self.list.selected_item().map(|item| item.path().to_owned()) else {
            return;
        };
        // Not moving anywhere: the tree unfolded down to the selected file, on it.
        self.tree = Some(Tree::at(&path, self.list.paths()));
        self.tree_of = self.list.version();
    }

    /// Make the tree's entries again from the list.
    fn refresh_tree(&mut self) {
        self.tree_of = self.list.version();
        if let Some(tree) = &mut self.tree {
            tree.refresh(self.list.paths());
        }
    }

    /// The input modes tab goes through, in order: rows piped in have no command, and a
    /// provider's list and a chooser show only what is typed already, so have only the filter.
    fn modes(&self) -> &'static [Mode] {
        match self.source {
            Source::Command => &[Mode::Command, Mode::Filter, Mode::Minimal],
            Source::Stdin => &[Mode::Filter, Mode::Minimal],
            Source::Provider | Source::Chooser(_) => &[Mode::Filter],
        }
    }

    /// Switch to the next input mode, as tab does, or with `back` the one before, as shift+tab
    /// does: where the query is edited, with the text cursor at its end.
    fn switch_mode(&mut self, back: bool) {
        let modes = self.modes();
        let at = modes
            .iter()
            .position(|&mode| mode == self.mode)
            .unwrap_or(0);
        let to = match back {
            false => (at + 1) % modes.len(),
            true => (at + modes.len() - 1) % modes.len(),
        };
        self.mode = modes[to];
        self.history = None;
        self.row.query_selected = false;
        if !self.edits_filter() {
            self.row.cursor_to_query_end();
        }
    }

    /// What is typed in the mode the finder is in: in the command, the command row.
    #[cfg(test)]
    pub(crate) fn typed(&self) -> TextInput {
        match self.edits_filter() {
            false => self.row.input(),
            true => self.input.clone(),
        }
    }

    /// Edit what is typed as `apply` edits a text input, and if it changed run the command or
    /// filter again.
    fn edit(&mut self, apply: impl Fn(&mut TextInput)) {
        let changed = if self.edits_filter() {
            let before = self.input.value.clone();
            apply(&mut self.input);
            self.input.value != before
        } else if self.mode == Mode::Minimal && self.minimal_edits() == MinimalEdits::Query {
            self.row.edit_query(apply)
        } else {
            self.row.edit(apply)
        };
        if changed {
            self.typed_changed();
        }
    }

    /// What was typed changed: filter the list, or run the command again once the debounce
    /// is over.
    fn typed_changed(&mut self) {
        if self.edits_filter() {
            self.list.set_filter(self.input.value.as_str());
        } else {
            self.run_due = Some(Instant::now() + self.app.debounce);
        }
    }

    /// Run the command, filled in, again if it is due to, or, with `now`, if it is to run at
    /// all.
    fn run_if_due(&mut self, now: bool) {
        if self.run_due.is_some_and(|due| now || Instant::now() >= due) {
            self.run_due = None;
            self.list.run(self.row.filled_in());
        }
    }

    /// What was done while away may have changed what the list lists, and what the selected
    /// item's preview shows: the list is made again, and a command's preview of the selected
    /// item rendered again. A file's preview is rendered again only if the file changed.
    pub(crate) fn came_back(&mut self) {
        self.list.rerun();
        if let Some(wanted @ Wanted::Command { .. }) = self.wanted() {
            self.preview.make_again(&wanted);
        }
    }

    /// The style of the selected row: the screens' selected-line style, with the background of
    /// the line `cat-command` highlights, as in rgi.
    pub(crate) fn selected_style(&self, config: &crate::config::Config) -> crate::style::Style {
        let mut style = crate::style::Style::from(&config.style.selection_line);
        if let Some(bg) = self.selected_background {
            style.bg = Some(bg);
        }
        style
    }

    /// Whether the app has a preview: without one, the screen under the finder is drawn in its
    /// place.
    pub(crate) fn has_preview(&self) -> bool {
        self.app.preview.is_some()
    }

    /// Whether a preview is being rendered, the list is being filled, or the command is to run
    /// again.
    fn is_waiting(&self) -> bool {
        self.preview.is_pending() || self.list.is_busy() || self.run_due.is_some()
    }

    /// The text alt+up and alt+down step through the history of: the one being stepped
    /// through, else the one the input mode remembers.
    fn browsing(&self) -> Remembered {
        self.history
            .as_ref()
            .map_or_else(|| self.remembered(), |history| history.which)
    }

    /// Show the entry before the one shown of `entries`, the history of what is typed in the
    /// input mode, starting from what is typed.
    fn history_previous(&mut self, entries: Vec<String>) {
        let which = self.browsing();
        let typed = self.remembered_text(which).to_owned();
        let history = self.history.get_or_insert_with(|| {
            // Each once, where it was last.
            let mut entries: Vec<String> = entries
                .into_iter()
                .rev()
                .filter(|entry| entry != &typed)
                .collect();
            let mut seen = std::collections::HashSet::new();
            entries.retain(|entry| seen.insert(entry.clone()));
            entries.reverse();
            History {
                which,
                position: entries.len(),
                entries,
                draft: typed,
            }
        });
        history.position = history.position.saturating_sub(1);
        self.show_history_value();
    }

    fn history_next(&mut self) {
        let Some(history) = &mut self.history else {
            return;
        };
        if history.position < history.entries.len() {
            history.position += 1;
        }
        self.show_history_value();
    }

    fn show_history_value(&mut self) {
        let Some(history) = &self.history else {
            return;
        };
        let value = history
            .entries
            .get(history.position)
            .unwrap_or(&history.draft)
            .clone();
        match history.which {
            Remembered::Filter => {
                self.input.value = value;
                self.input.move_to(usize::MAX);
            }
            Remembered::Query => self.row.query = value,
            Remembered::Command => self.row.command = value,
        }
        self.row.cursor_to_query_end();
        self.typed_changed();
    }
}

/// How many rows of a list are kept in view above and below the cursor, where the list is tall
/// enough: fzf's `--scroll-off` and its default.
const SCROLL_OFF: usize = 3;

/// The first of `count` items to show in `rows`, the first shown before having been `first`: as
/// in fzf, the list moves only as far as keeps the cursor in view with [`SCROLL_OFF`] rows
/// around it (or half the rows, in a short list), and never past its end.
pub(crate) fn scrolled(first: usize, cursor: usize, count: usize, rows: usize) -> usize {
    if rows == 0 || count <= rows {
        return 0;
    }
    let around = SCROLL_OFF.min(rows / 2);
    let mut first = first;
    // Rows enough above the cursor, then below it, which wins where both cannot be had.
    first = first.min(cursor.saturating_sub(around));
    first = first.max((cursor + around + 1).saturating_sub(rows));
    first.min(count - rows)
}

/// The rows of a terminal `rows` high that a finder's list takes, and those left for the
/// preview above it, after the input row, the lines above and below it, and `below` rows of
/// panels.
pub(crate) fn rows(rows: u16, below: u16) -> (u16, u16) {
    let list = (rows * LIST_SHARE / 100).max(LIST_MIN_ROWS);
    let preview = rows.saturating_sub(list + 3 + below);
    (list, preview)
}

/// The finder on top of the screen stack, if one is.
fn finder_mut(app: &mut App) -> Option<&mut Finder> {
    app.state.screens.last_mut()?.finder.as_deref_mut()
}

/// The params a preview of `size` renders with: the width of the terminal and the rows the
/// preview has of it.
fn preview_params(app: &App, size: (u16, u16)) -> RenderParams {
    let (_, preview_rows) = rows(size.1, 0);
    app.render_params((size.0, preview_rows))
}

/// Take the previews that have arrived and, if `settled`, with no keys waiting to be handled,
/// run the command if it is due to and start the selected item's preview.
pub(crate) fn update(app: &mut App, term: &Term, settled: bool) -> Res<()> {
    if finder_mut(app).is_none() {
        return Ok(());
    }
    let size = term.size().map_err(crate::error::Error::Term)?;
    let params = preview_params(app, size);
    let repo: Option<Rc<git2::Repository>> = app.state.repo.clone();
    let finder = finder_mut(app).unwrap();
    let busy = finder.list.is_busy();
    if settled {
        finder.run_if_due(false);
    }
    finder.list.tick();
    if finder.tree.is_some() && finder.tree_of != finder.list.version() {
        finder.refresh_tree();
    }
    let wanted = finder.wanted();
    let arrived = finder
        .preview
        .take_arrived(wanted.as_ref(), repo.as_ref(), &params);
    if settled {
        finder.preview.show(wanted, repo.as_ref(), &params);
    }
    if arrived || settled || busy {
        app.stage_redraw();
    }
    Ok(())
}

/// Whether the finder on top of the screen stack is waiting for a preview, its list or a run.
pub(crate) fn is_waiting(app: &App) -> bool {
    app.state
        .screens
        .last()
        .and_then(|screen| screen.finder.as_deref())
        .is_some_and(Finder::is_waiting)
}
