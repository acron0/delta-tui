//! The finder: a screen for finding something and going to it, with a preview of the selected
//! item above a filtered list, and a command line between them. What it lists, previews and
//! does with an item is a finder app, defined in config ([`app`]). It is a screen on the stack,
//! so what it opens goes on top of it, and coming back finds it as it was.
//!
//! The line ([`line`]) is a command and `| Δ <terms>`, the filter, edited as plain text. A
//! command runs again as the line is edited while the line is live and the command may run
//! without enter ([`run`]); any other runs when enter is pressed.
//!
//! [`open`] makes finders, [`keys`] handles what is pressed in them, [`list`] runs the line's
//! command into the list, [`preview`] renders the selected item's preview, and [`tree`] shows
//! the list's paths as a tree.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use crate::{Res, app::App, items::RenderParams, prompt::HistoryKind, term::Term};

pub(crate) mod app;
pub(crate) mod filter;
mod keys;
pub(crate) mod line;
pub(crate) mod list;
mod open;
pub(crate) mod palette;
pub(crate) mod preview;
mod replace;
pub(crate) mod run;
pub(crate) mod tree;

pub(crate) use keys::{handle_key, handle_mouse, paste};
use line::{Line, Parsed};
use list::{Kind, List};
use open::Chooser;
pub(crate) use open::{Chosen, Given, choose, finder_screen, open_app};
pub(crate) use preview::View;
use preview::{Preview, Wanted};
use run::Job;
use tree::Tree;

/// The rows the list takes, as a share of the terminal's: the rest is the preview's.
const LIST_SHARE: u16 = 30;
const LIST_MIN_ROWS: u16 = 3;

/// Where a finder's items come from.
pub(crate) enum Source {
    /// The line's command, or rows piped in, which the line shows as [`line::STDIN`].
    Line,
    /// A provider's list, given by delta tui: the line is only the filter.
    Provider,
    /// The items a menu asks to choose one of: the line is only the filter.
    Chooser(Chooser),
}

pub(crate) struct Finder {
    /// The app this finder is.
    pub(crate) app: app::App,
    source: Source,
    /// The background of the selected row, if any: that of the line `cat-command` highlights.
    selected_background: Option<crate::style::Color>,
    pub(crate) line: Line,
    /// The line as the finder opened with it, which is not remembered as typed.
    first_line: String,
    /// The line as it is, read: what it runs and filters with, or what is wrong with it.
    parsed: Result<Parsed, String>,
    /// Whether the line's command runs again as the line is edited, once it may run without
    /// enter. Only enter, or the app's own command, makes a line live.
    pub(crate) live: bool,
    /// Whether the line, as it is, runs again as it is edited: live, and with a command that may
    /// run without enter, or none.
    pub(crate) runs_live: bool,
    /// What the line runs once no key is waiting, or after the app's debounce, and when.
    due: Option<(Job, Instant)>,
    /// The command whose output the list is: what a job ran, or [`line::STDIN`] for rows piped
    /// in.
    listed: Option<String>,
    /// Whether a filter alone is matched exactly, as `finder-exact` says.
    exact: bool,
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

/// The lines typed before, while alt+up and alt+down step through them.
struct History {
    entries: Vec<String>,
    position: usize,
    /// The line as it was before stepping into its history.
    draft: String,
}

/// How a finder starts.
pub(crate) struct Start {
    pub(crate) source: Source,
    pub(crate) line: Line,
    pub(crate) live: bool,
    pub(crate) list: List,
    pub(crate) listed: Option<String>,
    pub(crate) exact: bool,
    pub(crate) root: PathBuf,
}

impl Finder {
    /// The finder `app` is, starting as `start` says.
    pub(crate) fn new(app: app::App, start: Start) -> Self {
        let mut finder = Self {
            source: start.source,
            selected_background: None,
            first_line: start.line.text().to_owned(),
            parsed: Err(String::new()),
            line: start.line,
            live: start.live,
            runs_live: false,
            due: None,
            listed: start.listed,
            exact: start.exact,
            list: start.list,
            preview: Preview::new(start.root.clone()),
            root: start.root,
            history: None,
            tree: None,
            tree_of: (0, 0),
            app,
        };
        finder.line_changed();
        finder
    }

    pub(crate) fn name(&self) -> &str {
        &self.app.name
    }

    /// The filter's terms, as the line has them.
    pub(crate) fn filter(&self) -> &str {
        self.parsed
            .as_ref()
            .ok()
            .and_then(|parsed| parsed.filter.as_ref())
            .map_or("", |filter| filter.terms.as_str())
    }

    /// The line read: a command and its filter, or, where the items are given, the filter alone.
    fn parse(&self) -> Result<Parsed, String> {
        match self.source {
            Source::Line => line::parse(self.line.text()),
            Source::Provider | Source::Chooser(_) => {
                Ok(line::filter_alone(self.line.text(), self.exact))
            }
        }
    }

    /// The line's text changed: read it again, filter the list by its filter, and run its
    /// command once it is due, if it runs live.
    fn line_changed(&mut self) {
        self.parsed = self.parse();
        if let Ok(parsed) = &self.parsed {
            let (terms, exact) = parsed
                .filter
                .as_ref()
                .map_or(("", false), |filter| (filter.terms.as_str(), filter.exact));
            self.list.set_filter(terms, exact);
        }
        self.runs_live = false;
        self.due = None;
        if !self.live || !matches!(self.source, Source::Line) {
            return;
        }
        let Ok(parsed) = &self.parsed else {
            return;
        };
        // The filter alone changed.
        if self.listed.as_deref() == Some(parsed.command.as_str()) {
            self.runs_live = true;
            return;
        }
        if let Ok(job) = run::live(parsed, &self.app.source) {
            self.runs_live = true;
            self.due = job.map(|job| (job, Instant::now() + self.app.debounce));
        }
    }

    /// Edit the line as `key` says.
    fn key(&mut self, key: crossterm::event::KeyEvent) {
        if self.line.key(key) {
            self.history = None;
            self.line_changed();
        }
    }

    /// Insert `text` at the text cursor.
    fn paste(&mut self, text: &str) {
        if self.line.paste(text) {
            self.history = None;
            self.line_changed();
        }
    }

    /// Run the line's command if it is due to, or, with `now`, if it is to run at all.
    fn run_if_due(&mut self, now: bool) {
        if self
            .due
            .as_ref()
            .is_some_and(|(_, due)| now || Instant::now() >= *due)
            && let Some((job, _)) = self.due.take()
        {
            self.start(job);
        }
    }

    fn start(&mut self, job: Job) {
        self.listed = Some(job.text.clone());
        self.list.run(job);
    }

    /// Whether the list is the output of the line's command as it is, or is to be once a run
    /// that is due has run.
    fn is_current(&self) -> bool {
        match &self.parsed {
            Ok(parsed) => {
                self.listed.as_deref() == Some(parsed.command.as_str())
                    || self.due.is_some()
                    || !matches!(self.source, Source::Line)
            }
            Err(_) => false,
        }
    }

    /// Run the line's command, as enter does: without enter from then on if it may, making the
    /// line live; else by the user's shell, the line no longer live. What is wrong with the
    /// line, if it is.
    fn submit(&mut self) -> Result<(), String> {
        let parsed = self.parsed.clone()?;
        if parsed.command == line::STDIN && self.listed.as_deref() == Some(line::STDIN) {
            return Ok(());
        }
        let job = run::entered(&parsed, &self.app.source);
        self.live = job.as_ref().is_none_or(|job| job.live);
        if let Some(job) = job {
            self.start(job);
        }
        self.line_changed();
        Ok(())
    }

    /// Move the text cursor to the line's next tab stop, or with `back` the one before, going
    /// round: in a live line, the search pattern and the filter's terms (see [`run::stops`]).
    fn move_to_stop(&mut self, back: bool) {
        let Ok(parsed) = &self.parsed else {
            return;
        };
        if !self.live {
            return;
        }
        let stops = run::stops(parsed, &self.app.source);
        let at = self.line.position();
        let to = match back {
            false => stops.iter().find(|&&stop| stop > at).or(stops.first()),
            true => stops.iter().rev().find(|&&stop| stop < at).or(stops.last()),
        };
        if let Some(&to) = to {
            self.line.move_to(to);
        }
    }

    fn history_kind(&self) -> HistoryKind {
        HistoryKind::Finder(self.app.name.clone(), "line")
    }

    /// The line to remember as typed, if it was edited.
    fn typed_to_remember(&self) -> Option<(HistoryKind, String)> {
        let text = self.line.text();
        (text != self.first_line && !text.trim().is_empty())
            .then(|| (self.history_kind(), text.to_owned()))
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

    /// What was done while away may have changed what the list lists, and what the selected
    /// item's preview shows: a live line's command runs again, and a command's preview of the
    /// selected item is rendered again. A file's preview is rendered again only if the file
    /// changed.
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

    /// Whether a preview is being rendered, the list is being filled, or the line's command is
    /// to run.
    fn is_waiting(&self) -> bool {
        self.preview.is_pending() || self.list.is_busy() || self.due.is_some()
    }

    /// Show the line before the one shown of `entries`, the lines typed before, starting from the
    /// line as it is.
    fn history_previous(&mut self, entries: Vec<String>) {
        let typed = self.line.text().to_owned();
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
                position: entries.len(),
                entries,
                draft: typed,
            }
        });
        history.position = history.position.saturating_sub(1);
        self.show_history_entry();
    }

    fn history_next(&mut self) {
        let Some(history) = &mut self.history else {
            return;
        };
        if history.position < history.entries.len() {
            history.position += 1;
        }
        self.show_history_entry();
    }

    fn show_history_entry(&mut self) {
        let Some(history) = &self.history else {
            return;
        };
        let text = history
            .entries
            .get(history.position)
            .unwrap_or(&history.draft)
            .clone();
        let end = text.chars().count();
        self.line = Line::new(text, end, None);
        self.line_changed();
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
