//! The finder: a screen for finding something and going to it, with a preview of the selected
//! item above a filtered list. What it lists, previews and does with an item is a finder app,
//! defined in config ([`app`]). It is a screen on the stack, so what it opens goes on top of it,
//! and coming back finds it as it was.
//!
//! The preview is rendered on another thread, so that the finder never waits for it. A preview
//! that arrives for an item the cursor has left is kept for when the cursor comes back, but not
//! shown, and the last preview stays on screen until the next one arrives.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::{
    Res,
    app::App,
    diff_renderer::Killer,
    items::{RenderParams, RenderedRow},
    menu::Menu,
    ops::Op,
    prompt::HistoryKind,
    screen::{
        Screen,
        pager::{self, RenderedFile},
    },
    term::Term,
    text_input::TextInput,
};

pub(crate) mod app;
pub(crate) mod list;
pub(crate) mod palette;
mod replace;
pub(crate) mod tree;

use app::{Action, Argument, Target};
use list::List;
use tree::Tree;

/// What a command contains where what is typed in the query goes.
const QUERY: &str = "{query}";

/// `command` with `query`, quoted for the shell, in place of `{query}`; nothing to run if the
/// command has a query and it is empty, since there is nothing to search for.
fn filled_in(command: &str, query: &str) -> Option<String> {
    if command.contains(QUERY) && query.is_empty() {
        return None;
    }
    Some(command.replace(QUERY, &shell_words::quote(query)))
}

/// How many of a file's lines its preview shows, at most, from its first or from a little above
/// the line it is at: enough to fill any preview, without rendering all of a large file.
pub(crate) const PREVIEW_LINES: usize = 1000;

/// The rows the list takes, as a share of the terminal's: the rest is the preview's.
const LIST_SHARE: u16 = 30;
const LIST_MIN_ROWS: u16 = 3;

pub(crate) struct Finder {
    /// Whether the items are given as text, rows piped in or a provider's list, with no command
    /// to run again.
    pub(crate) piped: bool,
    /// Whether the items are rows piped to delta tui, which the input row shows as `<stdin>` in
    /// place of a command.
    pub(crate) stdin: bool,
    /// The app this finder is.
    pub(crate) app: app::App,
    /// What is done with the item chosen, for a finder opened to choose one.
    chooser: Option<Chooser>,
    /// The background of the selected row, if any: that of the line `cat-command` highlights.
    selected_background: Option<crate::style::Color>,
    /// The filter: what is typed in the filter mode.
    pub(crate) input: TextInput,
    /// The source command, which may contain `{query}`.
    pub(crate) command: String,
    /// What fills `{query}` in the command.
    pub(crate) query: String,
    /// Whether the query is the app's starting query, selected: the first key that edits replaces
    /// it, and any other key unselects it.
    pub(crate) query_selected: bool,
    /// Where the text cursor is, in chars, in the command row (see [`command_row`]).
    row_cursor: usize,
    /// What the last kill in the command row took, for ctrl+y to put back.
    row_killed: String,
    pub(crate) mode: Mode,
    /// When the command, filled in, is to run again, after the query or the command changed.
    run_due: Option<Instant>,
    pub(crate) list: List,
    /// The directory the source runs in, which the items' paths are relative to.
    root: PathBuf,
    history: Option<History>,
    preview: Preview,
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
    /// The minimal row: the query alone, edited in its command, if the command has one, with no
    /// filter; else the filter alone, with no command.
    Minimal,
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

/// When and how big a file was, to tell whether it has changed since its preview was made.
type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// What the selected item's preview is to show.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Wanted {
    /// The file at `path`, at `line`.
    File { path: String, line: Option<u32> },
    /// What `command` prints, rendered as markdown if `markdown`.
    Command { command: String, markdown: bool },
    /// Why there is no preview.
    Error(String),
}

struct Preview {
    shown: Option<Shown>,
    pending: Option<Pending>,
    /// Each preview as last rendered, by what it shows.
    cache: HashMap<Wanted, Made>,
    generation: u64,
    sender: mpsc::Sender<Arrived>,
    receiver: mpsc::Receiver<Arrived>,
}

struct Shown {
    wanted: Wanted,
    stamp: Stamp,
    view: View,
    /// Whether it is to be made again, though shown until the new one arrives.
    stale: bool,
}

pub(crate) enum View {
    Screen(Box<Screen>),
    /// Rows drawn as they were printed, from the row `top`, as the mouse wheel scrolled them.
    Rows {
        rows: Vec<RenderedRow>,
        top: usize,
    },
    Error(String),
}

struct Pending {
    wanted: Wanted,
    stamp: Stamp,
    generation: u64,
    killer: Killer,
}

impl Drop for Pending {
    /// A preview no longer waited for, because the cursor has moved on or the finder has
    /// closed, is not rendered to the end.
    fn drop(&mut self) {
        self.killer.kill();
    }
}

/// What a preview renders to, on another thread.
enum Rendered {
    File(RenderedFile),
    Rows(Vec<RenderedRow>),
}

/// A rendered preview as the cache keeps it, shared by each view made from it.
#[derive(Clone)]
enum Content {
    File(Rc<RenderedFile>),
    Rows(Rc<[RenderedRow]>),
}

impl From<Rendered> for Content {
    fn from(rendered: Rendered) -> Self {
        match rendered {
            Rendered::File(file) => Content::File(Rc::new(file)),
            Rendered::Rows(rows) => Content::Rows(rows.into()),
        }
    }
}

#[derive(Clone)]
struct Made {
    stamp: Stamp,
    content: Result<Content, String>,
}

/// A preview rendered on another thread.
struct Arrived {
    generation: u64,
    stamp: Stamp,
    content: Result<Rendered, String>,
}

impl Finder {
    /// The finder `app` is, its source run in `dir` within `root` with an empty query, its lines
    /// read as `reading` says; or, given `piped`, text piped in, the finder over its rows, with
    /// no command.
    pub(crate) fn new(
        app: app::App,
        root: PathBuf,
        dir: String,
        reading: list::Reading,
        piped: Option<&str>,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let runs = list::Runs {
            root: root.clone(),
            dir,
            reading,
        };
        let (command, list) = match piped {
            Some(text) => (String::new(), List::of_text(text, runs)),
            None => (
                app.source.clone(),
                List::of_command(filled_in(&app.source, &app.query), runs),
            ),
        };
        Self {
            chooser: None,
            selected_background: None,
            piped: piped.is_some(),
            stdin: false,
            input: TextInput::default(),
            row_cursor: query_end(&command, &app.query),
            row_killed: String::new(),
            command,
            query: app.query.clone(),
            query_selected: !app.query.is_empty(),
            mode: app.start,
            run_due: None,
            list,
            root,
            history: None,
            tree: None,
            tree_of: (0, 0),
            app,
            preview: Preview {
                shown: None,
                pending: None,
                cache: HashMap::new(),
                generation: 0,
                sender,
                receiver,
            },
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.app.name
    }

    /// The text alt+up steps through the history of in the input mode the finder is in: in the
    /// command, the query if the command has one, else the command.
    fn remembered(&self) -> Remembered {
        match self.mode {
            Mode::Command | Mode::Minimal if self.command.contains(QUERY) => Remembered::Query,
            Mode::Command => Remembered::Command,
            Mode::Filter | Mode::Minimal => Remembered::Filter,
        }
    }

    /// Whether the minimal row edits the query, as it does when the command has one, rather
    /// than the filter.
    pub(crate) fn minimal_edits_query(&self) -> bool {
        self.command.contains(QUERY)
    }

    /// Whether what is typed edits the filter.
    fn edits_filter(&self) -> bool {
        match self.mode {
            Mode::Filter => true,
            Mode::Minimal => !self.minimal_edits_query(),
            Mode::Command => false,
        }
    }

    fn remembered_text(&self, which: Remembered) -> &str {
        match which {
            Remembered::Query => &self.query,
            Remembered::Command => &self.command,
            Remembered::Filter => &self.input.value,
        }
    }

    fn history_kind(&self, which: Remembered) -> HistoryKind {
        HistoryKind::Finder(self.app.name.clone(), which.name())
    }

    /// What to remember of what was typed: the query, the command if it was edited, and the
    /// filter, each in its own history.
    fn typed_to_remember(&self) -> Vec<(HistoryKind, String)> {
        [Remembered::Query, Remembered::Command, Remembered::Filter]
            .into_iter()
            .filter(|&which| match which {
                Remembered::Command => self.command != self.app.source,
                Remembered::Query => self.query != self.app.query,
                Remembered::Filter => true,
            })
            .map(|which| (self.history_kind(which), self.remembered_text(which)))
            .filter(|(_, text)| !text.is_empty())
            .map(|(kind, text)| (kind, text.to_owned()))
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
        if !self.app.tree {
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

    /// Filter the list by what is typed.
    fn filter(&mut self) {
        self.list.set_filter(self.input.value.as_str());
    }

    /// The input modes tab goes through, in order: rows piped in have no command, and a
    /// provider's list and a chooser show only what is typed already, so have only the filter.
    fn modes(&self) -> &'static [Mode] {
        match () {
            _ if self.stdin => &[Mode::Filter, Mode::Minimal],
            _ if self.piped => &[Mode::Filter],
            _ => &[Mode::Command, Mode::Filter, Mode::Minimal],
        }
    }

    /// Switch to the next input mode, as tab does, or with `back` the one before, as shift+tab
    /// does.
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
        self.go_to_mode(modes[to]);
    }

    /// Go to the input mode `mode`: where the query is edited, with the text cursor at its end.
    fn go_to_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.history = None;
        self.query_selected = false;
        if !self.edits_filter() {
            self.row_cursor = query_end(&self.command, &self.query);
        }
    }

    /// The command row as a text input, with its text cursor and what its last kill took.
    pub(crate) fn row(&self) -> TextInput {
        let mut row = TextInput::default();
        row.value = command_row(&self.command, &self.query).0;
        row.move_to(self.row_cursor);
        row.killed = self.row_killed.clone();
        row
    }

    /// What is typed in the mode the finder is in: in the command, the command row.
    #[cfg(test)]
    pub(crate) fn typed(&self) -> TextInput {
        match self.edits_filter() {
            false => self.row(),
            true => self.input.clone(),
        }
    }

    /// Edit what is typed as `apply` edits a text input, and if it changed run the command or
    /// filter again.
    fn edit(&mut self, apply: impl Fn(&mut TextInput)) {
        let changed = match self.mode {
            _ if self.edits_filter() => {
                let before = self.input.value.clone();
                apply(&mut self.input);
                self.input.value != before
            }
            Mode::Minimal => self.edit_query(apply),
            _ => self.edit_command(apply),
        };
        if changed {
            self.typed_changed();
        }
    }

    /// Edit the command row as `apply` edits a text input, within the segment the text cursor is
    /// in: the query, or the part of the command around it, so that an edit never takes a
    /// query's quotes. A key that changes nothing there, such as one moving the text cursor,
    /// moves the cursor as it would across the whole row, and does nothing if it would edit
    /// across the segment's edge. Says whether the command or the query changed.
    fn edit_command(&mut self, apply: impl Fn(&mut TextInput)) -> bool {
        // A key that edits replaces a selected query; any other key unselects it.
        if std::mem::take(&mut self.query_selected) {
            let mut edited = self.row();
            apply(&mut edited);
            if edited.value != self.row().value {
                self.query.clear();
                self.row_cursor = query_end(&self.command, &self.query);
                self.edit_command(apply);
                return true;
            }
        }
        let row = self.row();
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
        input.killed = std::mem::take(&mut self.row_killed);
        apply(&mut input);
        self.row_killed = std::mem::take(&mut input.killed);
        if input.value != *text {
            *text = input.value.clone();
            self.command = parts.join(QUERY);
            // A query edited in a later slot moves that slot along with the slots before it.
            let start = match segment {
                Segment::Query(n) => command_row(&self.command, &self.query).1[n].start,
                Segment::Part(_) => start,
            };
            self.row_cursor = start + input.position();
            return true;
        }
        let mut moved = row.clone();
        apply(&mut moved);
        if moved.value == row.value {
            self.row_cursor = moved.position();
        }
        false
    }

    /// Edit the query alone as `apply` edits a text input, the text cursor kept within it, as
    /// the minimal row does: the rest of the command is not edited there. A key that edits
    /// replaces a selected query. Says whether the query changed.
    fn edit_query(&mut self, apply: impl Fn(&mut TextInput)) -> bool {
        let start = command_row(&self.command, &self.query).1[0].start;
        let mut input = TextInput::default();
        input.value = self.query.clone();
        input.move_to(self.row_cursor.saturating_sub(start));
        input.killed = std::mem::take(&mut self.row_killed);
        if std::mem::take(&mut self.query_selected) {
            let mut edited = input.clone();
            apply(&mut edited);
            if edited.value != input.value {
                input.value.clear();
            }
        }
        apply(&mut input);
        self.row_killed = std::mem::take(&mut input.killed);
        self.row_cursor = start + input.position();
        let changed = input.value != self.query;
        self.query = input.value;
        changed
    }

    /// What was typed changed: filter the list, or run the command again once the debounce
    /// is over.
    fn typed_changed(&mut self) {
        if self.edits_filter() {
            self.filter();
        } else {
            self.run_due = Some(Instant::now() + self.app.debounce);
        }
    }

    /// Run the command, filled in, again if it is due to.
    fn run_if_due(&mut self) {
        if self.run_due.is_some_and(|due| Instant::now() >= due) {
            self.run_due = None;
            self.list.run(filled_in(&self.command, &self.query));
        }
    }

    /// What was done while away may have changed what the list lists, and what the selected
    /// item's preview shows: the list is made again, and a command's preview of the selected
    /// item rendered again. A file's preview is rendered again only if the file changed.
    pub(crate) fn came_back(&mut self) {
        self.list.rerun();
        if let Some(wanted @ Wanted::Command { .. }) = self.wanted() {
            self.preview.cache.remove(&wanted);
            if let Some(shown) = &mut self.preview.shown
                && shown.wanted == wanted
            {
                shown.stale = true;
            }
        }
    }

    /// The preview on screen, if any.
    pub(crate) fn preview(&self) -> Option<&View> {
        self.preview.shown.as_ref().map(|shown| &shown.view)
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

    /// Whether the preview on screen is of a file at a line, where its cursor is, as in the file
    /// view the item opens.
    pub(crate) fn preview_is_at_a_line(&self) -> bool {
        self.preview
            .shown
            .as_ref()
            .is_some_and(|shown| matches!(shown.wanted, Wanted::File { line: Some(_), .. }))
    }

    pub(crate) fn preview_mut(&mut self) -> Option<&mut View> {
        self.preview.shown.as_mut().map(|shown| &mut shown.view)
    }

    /// Whether a preview is being rendered, the list is being filled, or the command is to run
    /// again.
    pub(crate) fn is_waiting(&self) -> bool {
        self.preview.pending.is_some() || self.list.is_busy() || self.run_due.is_some()
    }

    /// What the selected item's preview is to show, if the app has a preview and an item is
    /// selected.
    fn wanted(&self) -> Option<Wanted> {
        let fields = self.selected_fields()?;
        let missing =
            |name: String| Wanted::Error(app::missing_field(&self.app.name, "preview", &name));
        Some(match self.app.preview.as_ref()? {
            app::Preview::File { path, line } => {
                let path = match app::fill(path, &fields, false) {
                    Ok(path) => path,
                    Err(name) => return Some(missing(name)),
                };
                let line = match line.as_ref().map(|line| app::fill(line, &fields, false)) {
                    Some(Err(name)) => return Some(missing(name)),
                    Some(Ok(line)) => line.parse().ok(),
                    None => None,
                };
                // A directory, as `git ls-files` lists a submodule, has no preview, as in the tree.
                if self.root.join(&path).is_dir() {
                    return None;
                }
                Wanted::File { path, line }
            }
            app::Preview::Markdown(command) | app::Preview::Rows(command) => {
                match app::fill(command, &fields, true) {
                    Ok(command) => Wanted::Command {
                        command,
                        markdown: matches!(self.app.preview, Some(app::Preview::Markdown(_))),
                    },
                    Err(name) => missing(name),
                }
            }
        })
    }

    /// Show the selected item's preview: as it is if it is still current, from the cache if
    /// that is, or else rendered on another thread, unless it is being rendered already.
    fn settle(&mut self, repo: Option<&Rc<git2::Repository>>, params: &RenderParams) {
        let Some(wanted) = self.wanted() else {
            // Nothing selected that has a preview, such as a directory in the tree: no preview,
            // and none pending.
            self.preview.shown = None;
            self.preview.pending = None;
            return;
        };
        let now = match &wanted {
            Wanted::File { path, .. } => stamp(&self.root.join(path)),
            _ => None,
        };
        let shown = |view| Shown {
            wanted: wanted.clone(),
            stamp: now,
            view,
            stale: false,
        };
        if let Wanted::Error(message) = &wanted {
            self.preview.shown = Some(shown(View::Error(message.clone())));
            return;
        }
        let preview = &mut self.preview;
        if preview
            .shown
            .as_ref()
            .is_some_and(|shown| shown.wanted == wanted && shown.stamp == now && !shown.stale)
        {
            return;
        }
        if let Some(made) = preview.cache.get(&wanted).filter(|made| made.stamp == now) {
            let view = view(made.content.clone(), &wanted, repo, params);
            preview.shown = Some(shown(view));
            return;
        }
        if preview
            .pending
            .as_ref()
            .is_some_and(|pending| pending.wanted == wanted && pending.stamp == now)
        {
            return;
        }
        self.render(wanted, now, repo, params);
    }

    /// Render the preview `wanted`, of a file as it was at `now`, on another thread, in place of
    /// any being rendered.
    fn render(
        &mut self,
        wanted: Wanted,
        now: Stamp,
        repo: Option<&Rc<git2::Repository>>,
        params: &RenderParams,
    ) {
        let preview = &mut self.preview;
        preview.generation += 1;
        let generation = preview.generation;
        let killer = Killer::default();
        preview.pending = Some(Pending {
            wanted: wanted.clone(),
            stamp: now,
            generation,
            killer: killer.clone(),
        });
        let sender = preview.sender.clone();
        let root = self.root.clone();
        match wanted {
            Wanted::File { path, line } => {
                let disk_path = root.join(&path);
                let lines = PREVIEW_LINES.max(line.unwrap_or(0) as usize + PREVIEW_LINES / 10);
                let renderer = pager::file_renderer(
                    &params.config,
                    repo.map(Rc::as_ref),
                    params,
                    &disk_path,
                    &path,
                    Some(lines),
                    line,
                );
                std::thread::spawn(move || {
                    let stamp = stamp(&disk_path);
                    let content = pager::render_file(renderer, &disk_path, &path, lines, &killer)
                        .map(Rendered::File);
                    // The finder may have closed.
                    let _ = sender.send(Arrived {
                        generation,
                        stamp,
                        content,
                    });
                });
            }
            Wanted::Command { command, markdown } => {
                let markdown = markdown.then(|| {
                    (
                        params.config.general.markdown_renderer.clone(),
                        params.width(),
                        params.features.to_vec(),
                    )
                });
                std::thread::spawn(move || {
                    let content = run_preview(&command, &root, markdown, &killer);
                    let _ = sender.send(Arrived {
                        generation,
                        stamp: None,
                        content,
                    });
                });
            }
            Wanted::Error(_) => unreachable!("an error is shown without rendering"),
        }
    }

    /// Take the previews that have arrived, showing the one for the selected item, and say
    /// whether one was.
    fn take_arrived(&mut self, repo: Option<&Rc<git2::Repository>>, params: &RenderParams) -> bool {
        let wanted = self.wanted();
        let preview = &mut self.preview;
        let mut shown = false;
        while let Ok(arrived) = preview.receiver.try_recv() {
            let Some(pending) = preview
                .pending
                .take_if(|pending| pending.generation == arrived.generation)
            else {
                continue;
            };
            let made = Made {
                stamp: arrived.stamp,
                content: arrived.content.map(Content::from),
            };
            preview.cache.insert(pending.wanted.clone(), made.clone());
            if wanted.as_ref() == Some(&pending.wanted) {
                preview.shown = Some(Shown {
                    wanted: pending.wanted.clone(),
                    stamp: made.stamp,
                    view: view(made.content, &pending.wanted, repo, params),
                    stale: false,
                });
                shown = true;
            }
        }
        shown
    }

    /// Show the entry before the one shown of `entries`, the history of what is typed in the
    /// input mode, starting from what is typed.
    /// The text alt+up and alt+down step through the history of: the one being stepped
    /// through, else the one the input mode remembers.
    fn browsing(&self) -> Remembered {
        self.history
            .as_ref()
            .map_or_else(|| self.remembered(), |history| history.which)
    }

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
            Remembered::Query => self.query = value,
            Remembered::Command => self.command = value,
        }
        self.row_cursor = query_end(&self.command, &self.query);
        self.query_selected = false;
        self.typed_changed();
    }
}

/// Run a preview's `command` in `root`, and render what it prints as markdown with `markdown`'s
/// renderer, width and features if given.
fn run_preview(
    command: &str,
    root: &Path,
    markdown: Option<(crate::config::MarkdownRenderer, usize, Vec<String>)>,
    killer: &Killer,
) -> Result<Rendered, String> {
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(command).current_dir(root);
    let output = crate::diff_renderer::run_command(cmd, None, killer)
        .map_err(|failure| failure.of_command(command))?;
    let output = match markdown {
        None => output,
        Some((renderer, width, features)) => renderer
            .render(
                &output,
                width,
                "",
                crate::config::MarkdownSubject::Comment,
                &features,
            )
            .unwrap_or_else(|| Err("No markdown renderer is set".to_owned()))?,
    };
    let rows = crate::diff_renderer::parse_ansi_lines(&output)
        .lines
        .iter()
        .map(crate::items::rendered_spans)
        .collect();
    Ok(Rendered::Rows(rows))
}

fn view(
    content: Result<Content, String>,
    wanted: &Wanted,
    repo: Option<&Rc<git2::Repository>>,
    params: &RenderParams,
) -> View {
    let content = match content {
        Ok(content) => content,
        Err(message) => return View::Error(message),
    };
    match content {
        Content::Rows(rows) => View::Rows {
            rows: rows.to_vec(),
            top: 0,
        },
        Content::File(file) => {
            let screen = pager::rendered(
                std::sync::Arc::clone(&params.config),
                repo.cloned(),
                params.clone(),
                file,
            );
            match screen {
                Ok(mut screen) => {
                    // As fzf's preview does, a long line is cut, each line taking one row.
                    screen.cut_rows = true;
                    if let Wanted::File {
                        line: Some(line), ..
                    } = wanted
                    {
                        screen.select_matching(|data| {
                            crate::ops::pr::new_line_of(data) == Some(*line)
                        });
                    }
                    View::Screen(Box::new(screen))
                }
                Err(error) => View::Error(error.to_string()),
            }
        }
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

/// Open the finder app `name` on top of the screen in view, its source run in the project's
/// root.
pub(crate) fn open_app(app: &mut App, term: &mut Term, name: &str) -> Res<()> {
    let size = term.size().map_err(crate::error::Error::Term)?;
    match finder_screen(app, size, name, None) {
        Ok(screen) => app.state.screens.push(screen),
        Err(error) => app.display_error(error),
    }
    Ok(())
}

/// What a finder lists in place of its app's source.
pub(crate) enum Given {
    /// A command, as typed on the command line, run in `dir`, a directory within the project's
    /// root ending in `/`, or empty for the root.
    Command { command: String, dir: String },
    /// Text piped to delta tui, its paths from `dir`.
    Rows { text: String, dir: String },
}

/// A screen of the finder app `name` in a terminal of `size`, its source run in the project's
/// root, or what is wrong. What is `given` is listed instead of the app's source, with the
/// finder starting in its filter.
pub(crate) fn finder_screen(
    app: &App,
    size: (u16, u16),
    name: &str,
    given: Option<Given>,
) -> Result<Screen, String> {
    let Some(parts) = app.state.config.general.apps.get(name) else {
        return Err(format!("There is no finder app called {name}"));
    };
    let mut definition = app::App::parse(name, parts)?;
    let root = app.state.workspace_root().map_err(|e| e.to_string())?;
    let reading = match definition.items {
        app::Items::Lines => list::Reading::Lines,
        app::Items::Json => list::Reading::Json,
        app::Items::Grep => {
            let command = &app.state.config.general.diff_renderer.grep_command;
            let params = app.render_params((size.0, rows(size.1, 0).0));
            let Some(drawing) =
                crate::diff_renderer::renderer_command(command, &params, Some(&root))
            else {
                return Err(format!(
                    "{name} needs a delta that draws grep rows for delta tui: update delta"
                ));
            };
            list::Reading::Grep(list::Grep {
                command: shell_words::join(command),
                env: drawing
                    .get_envs()
                    .filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())))
                    .collect(),
            })
        }
    };
    // What is given starts in the filter, and may be paths or matches, whatever the app: either
    // is shown as a tree of the files its rows lead to.
    if given.is_some() {
        definition.start = Mode::Filter;
        definition.query = String::new();
        definition.tree = true;
    }
    let (dir, piped, stdin) = match given {
        // A provider's list is made here, and has no command.
        None => match app::provider_of(&definition.source) {
            Some(provider) => (String::new(), Some(provided(app, provider, &root)?), false),
            None => (String::new(), None, false),
        },
        Some(Given::Command { command, dir }) => {
            definition.source = command;
            (dir, None, false)
        }
        Some(Given::Rows { text, dir }) => (dir, Some(text), true),
    };
    let mut finder = Finder::new(definition, root, dir, reading, piped.as_deref());
    finder.stdin = stdin;
    screen_of(app, size, finder).map_err(|e| e.to_string())
}

/// A screen in a terminal of `size` that is `finder`, its selected row and its filter as the
/// config says.
fn screen_of(app: &App, size: (u16, u16), mut finder: Finder) -> Res<Screen> {
    finder.selected_background = selected_background(app);
    finder.list.exact = app.state.config.general.finder_exact;
    let mut screen = Screen::new(
        std::sync::Arc::clone(&app.state.config),
        app.render_params(size),
        Box::new(|_| Ok(vec![])),
    )?;
    screen.finder = Some(Box::new(finder));
    Ok(screen)
}

/// The JSON lines of the list `provider` gives, from delta tui itself, or what is wrong.
fn provided(app: &App, provider: &str, root: &Path) -> Result<String, String> {
    match provider {
        "config" => {
            let settings =
                crate::show_config::settings(&app.state.config, root).map_err(|e| e.to_string())?;
            Ok(settings
                .iter()
                .map(|setting| {
                    // What a setting does is said first, and matched with its name: words
                    // further into its help match too much.
                    let summary = setting
                        .description
                        .split("\n\n")
                        .next()
                        .unwrap_or_default()
                        .replace('\n', " ");
                    let summary = summary
                        .split_inclusive(". ")
                        .next()
                        .unwrap_or_default()
                        .trim();
                    let list = |values: &[String]| match values {
                        [] => "nothing".to_owned(),
                        values => values.join(", "),
                    };
                    serde_json::json!({
                        "display": format!("{}  {summary}", setting.name),
                        "match": format!("{} {summary}", setting.name),
                        "id": setting.name,
                        "name": setting.name,
                        "description": setting.description,
                        "default": list(&setting.default),
                        "value": if setting.set { list(&setting.values) } else { "the default".to_owned() },
                    })
                    .to_string()
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        other => Err(format!(
            "There is no provider called {other}: config is the one there is"
        )),
    }
}

/// The background of the line delta's `cat-command` highlights: `cat-highlight-line-style` as
/// the user sets it, else delta's default for its light or dark mode.
fn selected_background(app: &App) -> Option<crate::style::Color> {
    let renderer = &app.state.config.general.diff_renderer;
    let dir = app.state.config_dir();
    let set = renderer
        .options
        .get(&dir, None, &["cat-highlight-line-style"])
        .into_iter()
        .next()
        .flatten();
    let style = set.or_else(|| {
        Some(
            match renderer.color_mode? {
                crate::config::ColorMode::Light => "syntax #fff3cd",
                crate::config::ColorMode::Dark => "syntax #333333",
            }
            .to_owned(),
        )
    })?;
    // delta's words for colors gitu does not draw with mean no color here.
    let words: Vec<&str> = style
        .split_whitespace()
        .map(|word| match word {
            "syntax" | "auto" | "raw" | "omit" => "normal",
            word => word,
        })
        .collect();
    crate::config_git::parse_delta_style(&words.join(" "), false)
        .ok()?
        .style
        .bg
}

/// The mouse, with mouse support: the wheel over the preview scrolls it, and over the list moves
/// the cursor, as in fzf.
pub(crate) fn handle_mouse(
    app: &mut App,
    term: &mut Term,
    mouse: &crossterm::event::MouseEvent,
) -> Res<()> {
    use crossterm::event::MouseEventKind;
    let down = match mouse.kind {
        MouseEventKind::ScrollDown => true,
        MouseEventKind::ScrollUp => false,
        _ => return Ok(()),
    };
    let size = term.size().map_err(crate::error::Error::Term)?;
    let below = crate::ui::panels_height(&app.state, size);
    let (_, preview_rows) = rows(size.1, below);
    let lines = app.state.config.general.mouse_scroll_lines;
    let Some(finder) = finder_mut(app) else {
        return Ok(());
    };
    if mouse.row < preview_rows {
        match finder.preview_mut() {
            Some(View::Screen(screen)) if down => screen.scroll_view_down(lines),
            Some(View::Screen(screen)) => screen.scroll_view_up(lines),
            Some(View::Rows { rows, top }) => {
                let last = rows.len().saturating_sub(preview_rows as usize);
                *top = if down {
                    (*top + lines).min(last)
                } else {
                    top.saturating_sub(lines)
                };
            }
            _ => {}
        }
    } else if mouse.row >= preview_rows + below + 3 {
        match finder.tree.as_mut() {
            Some(tree) if down => tree.next(),
            Some(tree) => tree.previous(),
            None if down => finder.list.next(),
            None => finder.list.previous(),
        }
    }
    app.stage_redraw();
    Ok(())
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
/// start the selected item's.
pub(crate) fn update(app: &mut App, term: &Term, settled: bool) -> Res<()> {
    if finder_mut(app).is_none() {
        return Ok(());
    }
    let size = term.size().map_err(crate::error::Error::Term)?;
    let params = preview_params(app, size);
    let repo = app.state.repo.clone();
    let finder = finder_mut(app).unwrap();
    let busy = finder.list.is_busy();
    if settled {
        finder.run_if_due();
    }
    finder.list.tick();
    if finder.tree.is_some() && finder.tree_of != finder.list.version() {
        finder.refresh_tree();
    }
    let arrived = finder.take_arrived(repo.as_ref(), &params);
    if settled {
        finder.settle(repo.as_ref(), &params);
    }
    if arrived || settled || busy {
        app.stage_redraw();
    }
    Ok(())
}

/// Whether the finder on top of the screen stack is waiting for a preview.
pub(crate) fn is_waiting(app: &App) -> bool {
    app.state
        .screens
        .last()
        .and_then(|screen| screen.finder.as_deref())
        .is_some_and(Finder::is_waiting)
}

/// The command row: `command` with each `{query}` shown as `query` between quotes, so that the
/// query is there to see and to type in when empty; and the char range of the query within each
/// slot's quotes.
pub(crate) fn command_row(command: &str, query: &str) -> (String, Vec<std::ops::Range<usize>>) {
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

/// What a key does in a finder: moving, switching mode or presentation, coming out, and what
/// the app gives the key; the rest edit what is typed.
pub(crate) fn handle_key(app: &mut App, term: &mut Term, key: KeyEvent) -> Res<()> {
    if key.kind != KeyEventKind::Press {
        return Ok(());
    }
    let combo = vec![(key.modifiers, key.code)];
    let comes_out = app
        .state
        .config
        .bindings
        .list(&Menu::Root)
        .any(|binding| binding.keys == combo && binding.op == Op::FoldOrBack);
    let picker_bindings = &app.state.config.picker_bindings;
    let is = |keys: &[Vec<(KeyModifiers, KeyCode)>]| keys.iter().any(|b| b == &combo);
    let (next, previous, cancel, toggle, switch, switch_back, done) = (
        is(&picker_bindings.next),
        is(&picker_bindings.previous),
        is(&picker_bindings.cancel),
        is(&picker_bindings.toggle_list),
        is(&picker_bindings.switch_input),
        is(&picker_bindings.switch_input_back),
        is(&picker_bindings.done),
    );

    // The command palette's key, as on screens.
    if app
        .state
        .config
        .bindings
        .match_bindings(&Menu::Root, &[(key.modifiers, key.code)])
        .any(|binding| binding.op == Op::CommandPalette && binding.keys.len() == 1)
    {
        return palette::open(app, term);
    }
    let finder = finder_mut(app).unwrap();
    // In the list, left and right move the text cursor, by a word with alt or ctrl, and do
    // nothing else.
    if matches!(key.code, KeyCode::Left | KeyCode::Right) && finder.tree.is_none() {
        finder.edit(|input| input.handle_key_event(key));
        return Ok(());
    }
    let plain = key.modifiers == KeyModifiers::NONE;
    let action = finder.app.action(&combo).cloned();
    if toggle {
        finder.toggle_tree();
    } else if (switch || switch_back) && finder.tree.is_none() {
        finder.switch_mode(switch_back);
    } else if let Some(tree) = finder.tree.as_mut() {
        // Nothing is typed in the tree: right and left unfold and fold, and keys act on files.
        let on_dir = tree.selected().is_some_and(tree::Row::is_dir);
        if next {
            tree.next();
        } else if previous {
            tree.previous();
        } else if cancel {
            close(app)?;
        } else if key.code == KeyCode::Left && plain {
            // left never closes a finder: at the top it stays.
            if tree.go_out() {
                finder.refresh_tree();
            }
        } else if on_dir && key.code == KeyCode::Right && plain {
            if tree.go_in() {
                finder.refresh_tree();
            }
        } else if on_dir && done {
            tree.toggle();
            finder.refresh_tree();
        } else if let Some(action) = action.filter(|_| !on_dir) {
            act(app, term, action)?;
        }
    } else if next {
        finder.list.next();
    } else if previous {
        finder.list.previous();
    } else if cancel || comes_out {
        close(app)?;
    } else if finder.chooser.is_some() && done {
        choose_selected(app, term)?;
    } else if let Some(action) = action {
        act(app, term, action)?;
    } else if (key.code, key.modifiers) == (KeyCode::Up, KeyModifiers::ALT) {
        let kind = finder.history_kind(finder.browsing());
        let entries = app.state.prompt.history(&kind)?;
        finder_mut(app).unwrap().history_previous(entries);
    } else if (key.code, key.modifiers) == (KeyCode::Down, KeyModifiers::ALT) {
        finder.history_next();
    } else if !matches!(key.code, KeyCode::Left | KeyCode::Right) {
        // Moving the text cursor changes nothing to run or filter.
        finder.edit(|input| input.handle_key_event(key));
    }
    Ok(())
}

/// Wait for the list to have every item the command lists and for them to be matched, and say
/// whether it did, or that it is taking too long.
fn wait_listed(app: &mut App, term: &mut Term) -> bool {
    let listing = format!("Listing {}", finder_mut(app).unwrap().name());
    let busy = term.busy(
        &listing,
        crate::style::Style::from(&app.state.config.style.info_msg),
    );
    let deadline = Instant::now() + LISTED_WITHIN;
    let finder = finder_mut(app).unwrap();
    // A run waiting for keys to stop or for its debounce is what the action is meant for.
    if finder.run_due.take().is_some() {
        finder.list.run(filled_in(&finder.command, &finder.query));
    }
    loop {
        finder.list.tick();
        if finder.list.is_settled() {
            break;
        }
        if Instant::now() > deadline {
            busy.finish();
            app.display_error("The list is still being made: try again when it is".to_owned());
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    busy.finish();
    true
}

/// What a finder opened to choose something does with what is chosen: the item's value, or
/// what is typed.
pub(crate) type Chosen = Rc<dyn Fn(&mut App, &mut Term, String) -> Res<()>>;

struct Chooser {
    chosen: Chosen,
    /// Whether what is typed may be chosen though it matches no item.
    typed: bool,
}

/// Open a finder over the screen in view, asking `prompt`, to choose one of `items`, or what is
/// typed if `typed`; it closes once one is chosen with enter and does `chosen` with it.
pub(crate) fn choose(
    app: &mut App,
    term: &mut Term,
    prompt: &str,
    items: Vec<crate::picker::PickerItem>,
    typed: bool,
    chosen: Chosen,
) -> Res<()> {
    let rows: Vec<String> = items
        .iter()
        .map(|item| {
            serde_json::json!({"display": item.display, "id": item.data.display()}).to_string()
        })
        .collect();
    let definition = app::App {
        name: prompt.to_owned(),
        source: String::new(),
        items: app::Items::Json,
        start: Mode::Filter,
        query: String::new(),
        debounce: Duration::ZERO,
        tree: false,
        preview: None,
        keys: vec![],
    };
    let root = app.state.workspace_root().unwrap_or_default();
    let size = term.size().map_err(crate::error::Error::Term)?;
    let mut finder = Finder::new(
        definition,
        root,
        String::new(),
        list::Reading::Json,
        Some(&rows.join("\n")),
    );
    finder.chooser = Some(Chooser { chosen, typed });
    let screen = screen_of(app, size, finder)?;
    app.state.screens.push(screen);
    Ok(())
}

/// Choose the selected item, or what is typed where that may be chosen, closing the finder.
fn choose_selected(app: &mut App, term: &mut Term) -> Res<()> {
    if !wait_listed(app, term) {
        return Ok(());
    }
    let finder = finder_mut(app).unwrap();
    let chooser = finder.chooser.as_ref().unwrap();
    let typed = finder.input.value.as_str();
    let value = match finder.list.selected_item() {
        Some(item) => item.fields.get("id").cloned(),
        None if chooser.typed && !typed.is_empty() => Some(typed.to_owned()),
        None => None,
    };
    let Some(value) = value else {
        return Ok(());
    };
    let chosen = Rc::clone(&chooser.chosen);
    app.state.screens.pop();
    chosen(app, term, value)
}

/// How long a key's action waits for the list to be complete before saying it is not.
const LISTED_WITHIN: Duration = Duration::from_secs(2);

/// Do `action` with the selected item, once the list has every item the command lists and they
/// are matched: before then, the item meant may not have arrived. Typing and moving never wait
/// for the list; this does, as opening the file view waits for its rows.
fn act(app: &mut App, term: &mut Term, action: Action) -> Res<()> {
    if action.target == Target::Op {
        return replace_matches(app, term);
    }
    if !wait_listed(app, term) {
        return Ok(());
    }
    let finder = finder_mut(app).unwrap();
    let typed = finder.input.value.as_str().to_owned();
    let fields = match finder.selected_fields() {
        Some(fields) => Some(fields),
        // A path typed in the filter of paths that matches nothing is a new file to make, by a
        // key that edits.
        None if finder.app.tree
            && finder.tree.is_none()
            && finder.edits_filter()
            && action.target == Target::Edit
            && !typed.is_empty() =>
        {
            if let Err(e) = create(&finder.root.join(&typed)) {
                app.display_error(format!("Couldn't make {typed}: {e}"));
                return Ok(());
            }
            Some([("text".to_owned(), typed)].into())
        }
        None => None,
    };
    let Some(fields) = fields else {
        return Ok(());
    };
    let name = finder.app.name.clone();
    let root = finder.root.clone();
    remember_typed(app)?;
    let argument = match argument(&action, &fields, &root, &name) {
        Ok(argument) => argument,
        Err(error) => {
            app.display_error(error);
            return Ok(());
        }
    };
    match action.target {
        Target::Open | Target::Edit | Target::AltEdit => {
            let (path, line) = match &action.argument {
                // A command prints a path alone.
                Argument::Command(_) => (argument, None),
                Argument::Template(_) => {
                    let words = shell_words::split(&argument).unwrap_or_default();
                    match &words[..] {
                        [path] => (path.clone(), None),
                        [path, line] => (path.clone(), line.parse().ok()),
                        _ => {
                            app.display_error(format!(
                                "{name}: '{argument}' is not a path and maybe a line"
                            ));
                            return Ok(());
                        }
                    }
                }
            };
            if action.target == Target::Open {
                return crate::ops::pr::open_file(app, term, path, line);
            }
            if action.target == Target::AltEdit {
                return crate::ops::show::open_in_alt_editor(app, term, &path, line);
            }
            if let Some(mut editor) = crate::ops::show::editor(&root.join(&path), line) {
                Rc::get_mut(&mut editor).unwrap()(app, term)?;
                if let Some(finder) = finder_mut(app) {
                    finder.came_back();
                }
            }
            Ok(())
        }
        Target::Run => app.run_shell_async(term, &argument, name, vec![]),
        Target::Review => {
            let selector = match &shell_words::split(&argument).unwrap_or_default()[..] {
                [selector] => selector.clone(),
                _ => {
                    app.display_error(format!("{name}: '{argument}' is not a PR's number or URL"));
                    return Ok(());
                }
            };
            crate::ops::branch::checkout_github_pr(app, term, &selector)?;
            crate::ops::pr::open_current(app, term, selector.parse().ok())
        }
        Target::Op => unreachable!("done before an item is chosen"),
    }
}

/// What `action`'s argument is for the item of the app `app` with `fields`: its template filled
/// in, quoted for the shell, or what its command prints.
fn argument(
    action: &Action,
    fields: &HashMap<String, String>,
    root: &Path,
    app: &str,
) -> Result<String, String> {
    let missing = |name: String| app::missing_field(app, &action.key, &name);
    match &action.argument {
        Argument::Template(template) => {
            // Quoted, so that what is opened or edited is split back into the path and line.
            app::fill(template, fields, true).map_err(missing)
        }
        Argument::Command(command) => {
            let command = app::fill(command, fields, true).map_err(missing)?;
            printed(&command, root, app)
        }
    }
}

/// What `command`, run in `root` for the app `app`, prints, or what went wrong.
fn printed(command: &str, root: &Path, app: &str) -> Result<String, String> {
    let output = Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{app}: couldn't run {command}: {e}"))?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if said.is_empty() {
            format!("{app}: {command} exited with {}", output.status)
        } else {
            format!("{app}: {said}")
        });
    }
    let printed = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if printed.is_empty() {
        return Err(format!("{app}: {command} printed nothing"));
    }
    Ok(printed)
}

/// Make the empty file `path`, and any directories it is in.
fn create(path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map(|_| ())
}

/// Insert pasted text where the finder's text cursor is.
pub(crate) fn paste(app: &mut App, text: &str) {
    if let Some(finder) = finder_mut(app) {
        // Nothing is typed in the tree.
        if finder.tree.is_none() {
            finder.edit(|input| input.insert_str(text));
        }
    }
}

/// Replace every match of the finder's command, an rg command, in the files of the rows listed,
/// with what the user types.
fn replace_matches(app: &mut App, term: &mut Term) -> Res<()> {
    let finder = finder_mut(app).unwrap();
    let Some(command) = filled_in(&finder.command, &finder.query) else {
        return Ok(());
    };
    if !replace::can_replace(&command) {
        app.display_error("Replace needs rg: search with rg to replace");
        return Ok(());
    }
    if !wait_listed(app, term) {
        return Ok(());
    }
    let finder = finder_mut(app).unwrap();
    // The files listed, as rg run where the list's command runs prints their paths.
    let dir = finder.list.dir().to_owned();
    let listed: std::collections::HashSet<String> = finder
        .list
        .matched_items()
        .filter_map(|item| item.fields.get("file"))
        .filter_map(|file| file.strip_prefix(&dir))
        .map(str::to_owned)
        .collect();
    let run_in = finder.root.join(&dir);
    let history = HistoryKind::Finder(finder.app.name.clone(), "replace");
    let replacement = match app.prompt(
        term,
        &crate::app::PromptParams {
            prompt: "Replace with".into(),
            history: Some(history),
            ..Default::default()
        },
    ) {
        Ok(replacement) => replacement,
        Err(crate::error::Error::PromptAborted) => return Ok(()),
        Err(e) => return Err(e),
    };
    if replacement.is_empty() {
        return Ok(());
    }
    let listed = |path: &Path| {
        let path = path.to_string_lossy();
        listed.contains(path.strip_prefix("./").unwrap_or(&path))
    };
    match replace::replace(&command, &replacement, &run_in, &listed) {
        Ok(done) => app.display_info(done),
        Err(error) => app.display_error(error),
    }
    if let Some(finder) = finder_mut(app) {
        finder.came_back();
    }
    Ok(())
}

/// Remember what was typed in the finder, as it is closed or an item is gone to.
fn remember_typed(app: &mut App) -> Res<()> {
    for (kind, typed) in finder_mut(app).unwrap().typed_to_remember() {
        app.state.prompt.remember(&kind, &typed)?;
    }
    Ok(())
}

/// Close the finder, remembering what was typed, and come back to the screen under it.
fn close(app: &mut App) -> Res<()> {
    remember_typed(app)?;
    // Opened from the command line, with nothing under it.
    if app.state.screens.len() == 1 {
        app.state.quit = true;
        return Ok(());
    }
    app.state.screens.pop();
    app.screen_mut().come_back()
}
