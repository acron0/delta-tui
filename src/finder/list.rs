//! A finder's list: the lines a source command prints, read on another thread into nucleo, which
//! matches them against the filter in the background.

use std::cell::RefCell;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};

use nucleo::pattern::{CaseMatching, Normalization};
use nucleo::{Matcher, Nucleo, Utf32Str};

use crate::diff_renderer::{Killer, LineKind};
use crate::items::RenderedRow;
use std::collections::HashMap;

/// How long a tick waits for nucleo to finish matching, so that a small list is matched by the
/// time the frame after a key is drawn, and a large one does not hold up the frame.
const TICK_MS: u64 = 10;

/// What the list shows on a row, and what it stands for.
pub(crate) struct Item {
    /// What the row shows.
    pub(crate) display: String,
    /// The row as delta drew it, if it did.
    pub(crate) rendered: Option<RenderedRow>,
    /// What the filter matches.
    pub(crate) matched: String,
    /// What fills `{name}` in the app's preview and actions.
    pub(crate) fields: HashMap<String, String>,
}

impl Item {
    /// What identifies the item when the list is made again: its `id`, else its file and line,
    /// else its `text`, else what it shows.
    fn key(&self) -> String {
        if let Some(id) = self.fields.get("id") {
            return id.clone();
        }
        if let Some(file) = self.fields.get("file") {
            let line = self.fields.get("line").map_or("", String::as_str);
            return format!("{file}:{line}");
        }
        self.fields.get("text").unwrap_or(&self.display).clone()
    }

    /// The file the item leads to, as the tree shows it: its `file`, else its `text`, else what
    /// it shows.
    pub(crate) fn path(&self) -> &str {
        self.fields
            .get("file")
            .or_else(|| self.fields.get("text"))
            .unwrap_or(&self.display)
    }

    /// The item a line the source printed in `dir` within `root` is, read as `how` says, or
    /// none if it shows nothing.
    fn of_line(line: &str, how: How, root: &Path, dir: &str) -> Result<Option<Self>, String> {
        match how {
            How::Kind(Kind::Paths) => {
                let path = from_root(dir, line);
                Ok(Some(Self {
                    display: path.clone(),
                    rendered: None,
                    matched: path.clone(),
                    fields: [
                        ("text".to_owned(), path.clone()),
                        ("file".to_owned(), path),
                        ("line".to_owned(), String::new()),
                    ]
                    .into(),
                }))
            }
            How::Kind(Kind::Text) => Ok(Some(Self {
                display: line.to_owned(),
                rendered: None,
                matched: line.to_owned(),
                fields: [("text".to_owned(), line.to_owned())].into(),
            })),
            How::Json => {
                let not_an_item = || format!("This is not a JSON object with a display: {line}");
                let serde_json::Value::Object(object) =
                    serde_json::from_str(line).map_err(|_| not_an_item())?
                else {
                    return Err(not_an_item());
                };
                let fields: HashMap<String, String> = object
                    .into_iter()
                    .map(|(name, value)| {
                        let value = match value {
                            serde_json::Value::String(text) => text,
                            other => other.to_string(),
                        };
                        (name, value)
                    })
                    .collect();
                let display = fields.get("display").cloned().ok_or_else(not_an_item)?;
                let matched = fields
                    .get("match")
                    .cloned()
                    .unwrap_or_else(|| display.clone());
                Ok(Some(Self {
                    display,
                    rendered: None,
                    matched,
                    fields,
                }))
            }
            How::Kind(Kind::Matches) => {
                let Some(parsed) = crate::diff_renderer::parse_ansi_lines(line)
                    .lines
                    .into_iter()
                    .next()
                    .filter(|parsed| !parsed.text.trim().is_empty())
                else {
                    return Ok(None);
                };
                // Tabs as the screens draw them, so that what the filter matched is where it is
                // drawn.
                let text = parsed.text.replace('\t', "    ");
                let rendered = RenderedRow {
                    spans: parsed
                        .runs
                        .iter()
                        .map(|(range, style)| {
                            (parsed.text[range.clone()].replace('\t', "    "), *style)
                        })
                        .collect(),
                    fill: None,
                };
                let mut fields: HashMap<String, String> =
                    [("text".to_owned(), text.clone())].into();
                // The path as the row shows it, from where the command ran.
                let mut shown_path = None;
                match parsed.records.first() {
                    Some(record) => {
                        shown_path = Some(record.file.clone());
                        fields.insert("file".to_owned(), from_root(dir, &record.file));
                        let line = match record.kind {
                            LineKind::Context | LineKind::Added | LineKind::Deleted => {
                                record.new_line.to_string()
                            }
                            _ => String::new(),
                        };
                        fields.insert("line".to_owned(), line);
                    }
                    None => {
                        if let Some((file, line)) = location(&parsed.text, &root.join(dir)) {
                            fields.insert("file".to_owned(), from_root(dir, &file));
                            fields.insert("line".to_owned(), line);
                            shown_path = Some(file);
                        }
                    }
                }
                // The filter matches the row's path: the pattern found its text, and the filter
                // narrows the results to where they are. The path starts the row, so what the
                // filter matched is marked where it is drawn. A row with no path it starts with,
                // such as a line of rg's output that is not a match, is matched by its text.
                let matched = shown_path
                    .filter(|path| text.starts_with(path.as_str()))
                    .unwrap_or_else(|| text.clone());
                Ok(Some(Self {
                    rendered: Some(rendered),
                    display: text.clone(),
                    matched,
                    fields,
                }))
            }
        }
    }
}

/// The file, and the line if there is one, of a grep row that has no record, as delta does not
/// draw it: a row that is a file's path, or that starts `path:line:` or `path:`, as `grep`
/// writes it.
pub(crate) fn location(row: &str, root: &Path) -> Option<(String, String)> {
    let is_file = |path: &str| !path.is_empty() && root.join(path).is_file();
    if is_file(row) {
        return Some((row.to_owned(), String::new()));
    }
    let (path, rest) = row.split_once(':')?;
    if !is_file(path) {
        return None;
    }
    let line = rest
        .split_once(':')
        .map(|(line, _)| line)
        .filter(|line| !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or_default();
    Some((path.to_owned(), line.to_owned()))
}

/// `path`, printed by a command run in `dir` within the project's root, as a path from the
/// root.
fn from_root(dir: &str, path: &str) -> String {
    let path = path.strip_prefix("./").unwrap_or(path);
    format!("{dir}{path}")
}

/// How many of its first rows decide what a command's output, or text piped in, is.
const DECIDING_ROWS: usize = 20;

/// What a run's rows are, decided once for the run: by its command's model if delta tui has one
/// of the command (see [`crate::commands`]), else by its first rows ([`kind_of_rows`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// One path per row, as fd, find, `rg -l` and git ls-files print: each opens its file.
    Paths,
    /// Search results, as rg, grep and git grep print: rendered by delta, each opening its file
    /// at its line.
    Matches,
    /// Any other text: each row an item with the field `text`.
    Text,
}

/// The kind of `rows`, printed in `in_dir`, from those of the first [`DECIDING_ROWS`] that are
/// not blank: search results if each is a message of rg's JSON output, which delta draws; paths
/// if each is a path that exists, `./` before it or not; search results if each,
/// without colors, is a file's path or starts with one (see [`location`]), as grep's context
/// and separator rows and matches do; else text. With no rows, text.
pub(crate) fn kind_of_rows(rows: &[impl AsRef<str>], in_dir: &Path) -> Kind {
    let rows: Vec<&str> = rows
        .iter()
        .map(AsRef::as_ref)
        .filter(|row| !row.trim().is_empty())
        .take(DECIDING_ROWS)
        .collect();
    let exists = |row: &&str| {
        let path = row.strip_prefix("./").unwrap_or(row);
        !path.is_empty() && in_dir.join(path).exists()
    };
    if rows.is_empty() {
        Kind::Text
    } else if rows.iter().all(|row| is_rg_json(row)) {
        Kind::Matches
    } else if rows.iter().all(exists) {
        Kind::Paths
    } else if rows
        .iter()
        .all(|row| location(&crate::diff_renderer::strip_ansi(row), in_dir).is_some())
    {
        Kind::Matches
    } else {
        Kind::Text
    }
}

/// Whether `row` is a message of rg's JSON output (`rg --json`).
fn is_rg_json(row: &str) -> bool {
    row.starts_with('{')
        && serde_json::from_str::<serde_json::Value>(row).is_ok_and(|message| {
            matches!(
                message.get("type").and_then(serde_json::Value::as_str),
                Some("begin" | "match" | "context" | "end" | "summary")
            )
        })
}

/// The finder app that opens `text` piped in from `dir` within `root`: `files` for paths,
/// `search` for search results, none for anything else, which is paged.
pub(crate) fn app_for_piped(text: &str, root: &Path, dir: &str) -> Option<&'static str> {
    let rows: Vec<&str> = text.lines().collect();
    if rows.iter().all(|row| row.trim().is_empty()) {
        return None;
    }
    match kind_of_rows(&rows, &root.join(dir)) {
        Kind::Paths => Some("files"),
        Kind::Matches => Some("search"),
        Kind::Text => None,
    }
}

/// `filter` written in nucleo's syntax, which is fzf's, with each term matched as it is written,
/// as `fzf --exact` does: a term that would be fuzzy is given `'`, and one written with `'` is
/// fuzzy. A term with `^`, `!` or `$` is left as it is: it matches as written already. Terms are
/// separated by spaces not after `\`.
fn exact(filter: &str) -> String {
    let mut terms = vec![];
    let mut term = String::new();
    let mut escaped = false;
    for c in filter.chars() {
        if c == ' ' && !escaped {
            terms.push(std::mem::take(&mut term));
        } else {
            term.push(c);
        }
        escaped = c == '\\' && !escaped;
    }
    terms.push(term);
    terms
        .into_iter()
        .map(|term| {
            if let Some(fuzzy) = term.strip_prefix('\'') {
                fuzzy.to_owned()
            } else if term.is_empty()
                || term.starts_with(['^', '!', '\\'])
                || (term.ends_with('$') && !term.ends_with("\\$"))
            {
                term
            } else {
                format!("'{term}")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Make `nucleo` match `filter`, matching each term exactly if `exact`; `append` if `filter`
/// is the filter it matched with more typed at its end.
fn reparse<T: Send + Sync + 'static>(
    nucleo: &mut Nucleo<T>,
    filter: &str,
    is_exact: bool,
    append: bool,
) {
    let filter = if is_exact {
        exact(filter)
    } else {
        filter.to_owned()
    };
    // Typing on narrows the matches in either mode: a term made longer, or given `$`, is
    // matched by no more rows.
    nucleo.pattern.reparse(
        0,
        &filter,
        CaseMatching::Smart,
        Normalization::Smart,
        append,
    );
}

/// The lines of `text`, read as a finder in `dir` reads rows given to it, that `filter` keeps, in
/// the order a finder lists them: what `delta tui filter` prints.
pub(crate) fn kept(text: &str, filter: &str, is_exact: bool, dir: &Path) -> Vec<String> {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let how = How::Kind(kind_of_rows(&lines, dir));
    let mut nucleo = nucleo::<String>();
    let injector = nucleo.injector();
    for line in lines {
        if let Ok(Some(item)) = Item::of_line(line, how, dir, "") {
            injector.push(line.to_owned(), |_, columns| {
                columns[0] = item.matched.as_str().into();
            });
        }
    }
    reparse(&mut nucleo, filter, is_exact, false);
    while nucleo.tick(TICK_MS).running {}
    let snapshot = nucleo.snapshot();
    snapshot
        .matched_items(..)
        .map(|item| item.data.clone())
        .collect()
}

/// One run of the source command.
struct Run {
    killer: Killer,
    /// Set once the run is done: what is wrong, if the command failed or printed a line that is
    /// not an item.
    outcome: Arc<OnceLock<Option<String>>>,
    /// What its rows are, once that is decided.
    kind: Arc<OnceLock<Kind>>,
}

impl Run {
    /// A run that has nothing to run, done already, with `outcome`.
    fn finished(outcome: Option<String>) -> Self {
        Self {
            killer: Killer::default(),
            outcome: Arc::new(OnceLock::from(outcome)),
            kind: Arc::new(OnceLock::new()),
        }
    }

    fn is_done(&self) -> bool {
        self.outcome.get().is_some()
    }
}

impl Drop for Run {
    /// A run no longer wanted, because a newer one has replaced it or the finder has closed, is
    /// not read to the end.
    fn drop(&mut self) {
        self.killer.kill();
    }
}

/// How a source whose items are grep rows is run, so that delta draws its rows: the command
/// that runs delta drawing grep rows, and the environment delta draws in.
#[derive(Clone)]
pub(crate) struct Grep {
    pub(crate) command: String,
    pub(crate) env: Vec<(OsString, OsString)>,
}

impl Grep {
    /// delta drawing the grep rows on its input, told that `from` wrote them.
    fn reading(&self, from: &str) -> String {
        format!(
            "{} --grep-input-from {}",
            self.command,
            shell_words::quote(from)
        )
    }

    /// `command` run so that delta draws its rows: rg and git as delta's own subcommands, which
    /// tell it most about what they print; any other command's output handed to delta, told what
    /// wrote it.
    fn drawing(&self, command: &str) -> String {
        let program = command.split_whitespace().next();
        if program.is_some_and(|program| DRAWN_BY_DELTA.contains(&program)) {
            format!("{} {command}", self.command)
        } else {
            // Failing as the command does, not as delta does, in POSIX sh, which has no
            // `pipefail`: the command's status goes out on fd 3 to the pipeline's last process,
            // which exits with it, while delta draws on fd 4, the script's stdout. The command is
            // a subshell, ended on a line of its own, so that `;`, `&&`, `exit` or a comment in
            // it is all of it.
            format!(
                "{{ {{ {{ ( {command}\n) 3>&- 4>&-; echo $? >&3; }} | {} >&4 3>&- 4>&-; }} 3>&1 | {{ read s; exit \"${{s:-1}}\"; }}; }} 4>&1",
                self.reading(command)
            )
        }
    }
}

/// The programs delta runs as its own subcommands, knowing what their output is.
const DRAWN_BY_DELTA: [&str; 2] = ["rg", "git"];

/// How a list's lines are read (an app's `items`).
#[derive(Clone)]
pub(crate) enum Reading {
    /// Each line is a row, read by its run's [`Kind`]; search results drawn by delta as `Grep`
    /// says.
    Rows(Grep),
    /// Each line is a JSON object with `display` and any other fields.
    Json,
}

/// How one run's lines are read.
#[derive(Clone, Copy)]
enum How {
    Kind(Kind),
    Json,
}

/// Where a list's command runs, and how its lines are read.
pub(crate) struct Runs {
    pub(crate) root: PathBuf,
    /// The directory within `root` the command runs in, ending in `/`, or empty for `root`:
    /// the paths it prints are from there, and items' files are made paths from `root`.
    pub(crate) dir: String,
    pub(crate) reading: Reading,
}

pub(crate) struct List {
    /// What is run, if anything is.
    command: Option<String>,
    runs: Runs,
    nucleo: Nucleo<Item>,
    run: Option<Run>,
    /// A run started on coming back to the finder, and the list it fills, which replaces the one
    /// shown once the run is done.
    next: Option<Next>,
    cursor: usize,
    /// The first item shown when the list was last drawn, which stays until the cursor nears an
    /// edge of what is shown.
    offset: std::cell::Cell<usize>,
    /// The item the cursor was on before the list was replaced, and the row it was on, to put
    /// the cursor back on once the new list is matched.
    returning_to: Option<(String, usize)>,
    filter: String,
    /// Whether the filter matches each term as it is written (`finder-exact`, see [`exact`]).
    pub(crate) exact: bool,
    /// Whether, at the last tick, the run had finished before it and nucleo had matched everything.
    settled: bool,
    /// How many times the list has been replaced by a run of the command again.
    replaced: u64,
    /// What the last run said when it failed.
    failure: Option<String>,
    matcher: RefCell<Matcher>,
}

/// A run of the command whose list is to replace the one shown.
struct Next {
    nucleo: Nucleo<Item>,
    run: Run,
    /// Whether it replaces the list once done, with the cursor kept on its item, as on coming
    /// back to the finder; else once it lists something or is done, with the cursor at the top,
    /// as when what is typed changes.
    returning: bool,
}

fn nucleo<T: Send + Sync + 'static>() -> Nucleo<T> {
    Nucleo::new(
        nucleo::Config::DEFAULT.match_paths(),
        Arc::new(|| {}),
        None,
        1,
    )
}

impl List {
    /// The lines `command` prints, run under `sh -c` as `runs` says; none if there is no
    /// command.
    pub(crate) fn of_command(command: Option<String>, runs: Runs) -> Self {
        let nucleo = nucleo();
        let run = command
            .as_ref()
            .map(|command| start(command, &runs, &nucleo));
        Self {
            command,
            runs,
            nucleo,
            run,
            next: None,
            cursor: 0,
            offset: std::cell::Cell::new(0),
            returning_to: None,
            filter: String::new(),
            exact: false,
            settled: false,
            replaced: 0,
            failure: None,
            matcher: RefCell::new(Matcher::new(nucleo::Config::DEFAULT.match_paths())),
        }
    }

    /// The rows of `text`, read as `runs` says, with no command to run again.
    pub(crate) fn of_text(text: &str, runs: Runs) -> Self {
        let mut list = Self::of_command(None, runs);
        let rows: Vec<&str> = text.lines().collect();
        let in_dir = list.runs.root.join(&list.runs.dir);
        let run = match &list.runs.reading {
            Reading::Json => Run::finished(add(
                rows,
                How::Json,
                &list.runs.root,
                &list.runs.dir,
                &list.nucleo.injector(),
            )),
            Reading::Rows(grep) => match kind_of_rows(&rows, &in_dir) {
                // Search results are drawn by delta, as a command's are, told that grep wrote
                // them.
                Kind::Matches => spawn(
                    &grep.reading("grep"),
                    Some(text.to_owned()),
                    "grep",
                    Plan::Known(How::Kind(Kind::Matches), list.runs.dir.clone()),
                    &list.runs,
                    &list.nucleo,
                ),
                kind => {
                    let run = Run::finished(add(
                        rows,
                        How::Kind(kind),
                        &list.runs.root,
                        &list.runs.dir,
                        &list.nucleo.injector(),
                    ));
                    let _ = run.kind.set(kind);
                    run
                }
            },
        };
        list.run = Some(run);
        list
    }

    /// What the rows of the list shown are, once that is decided.
    pub(crate) fn kind(&self) -> Option<Kind> {
        self.run.as_ref().and_then(|run| run.kind.get().copied())
    }

    /// Run `command` in place of the command before: the run before is killed, and this one's
    /// lines replace the list as they arrive. With no command, the list is empty.
    ///
    /// As in fzf, the list shown stays until the new run lists something or is done, so that the
    /// list does not empty and fill again on each key.
    pub(crate) fn run(&mut self, command: Option<String>) {
        // The run before is killed, its list kept on screen.
        self.run = None;
        match &command {
            Some(command) => self.start_next(command, false),
            None => {
                self.next = None;
                self.swap_in(nucleo(), None, false);
            }
        }
        self.command = command;
    }

    /// What the last run said when it failed.
    pub(crate) fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// Run the command again, keeping the list shown until the new run is done.
    pub(crate) fn rerun(&mut self) {
        if let Some(command) = self.command.clone() {
            self.start_next(&command, true);
        }
    }

    /// Start a run of `command` whose list is to replace the one shown, as `returning` says
    /// (see [`Next`]).
    fn start_next(&mut self, command: &str, returning: bool) {
        let nucleo = nucleo();
        let run = start(command, &self.runs, &nucleo);
        self.next = Some(Next {
            nucleo,
            run,
            returning,
        });
    }

    /// Show the list `nucleo` holds, filled by `run`: with the cursor kept on its item once the
    /// list is matched if `returning`, else at the top.
    fn swap_in(&mut self, nucleo: Nucleo<Item>, run: Option<Run>, returning: bool) {
        self.failure = None;
        if returning {
            if let Some(selected) = self.selected_item().map(Item::key) {
                self.returning_to = Some((selected, self.cursor));
            }
        } else {
            self.cursor = 0;
        }
        self.nucleo = nucleo;
        self.run = run;
        self.replaced += 1;
        self.reparse(false);
    }

    /// Whether no run is adding items to the list shown or to come.
    fn runs_done(&self) -> bool {
        self.run.as_ref().is_none_or(Run::is_done) && self.next.is_none()
    }

    /// Whether a run is still adding items.
    pub(crate) fn is_busy(&self) -> bool {
        !self.runs_done()
    }

    /// Whether every item the command lists has arrived and been matched against the filter.
    pub(crate) fn is_settled(&self) -> bool {
        self.settled
    }

    /// Match what has arrived, swapping in a new run's list once it is due to replace the one
    /// shown (see [`Next`]).
    pub(crate) fn tick(&mut self) {
        let due = self.next.as_mut().is_some_and(|next| {
            next.run.is_done() || {
                next.nucleo.tick(0);
                !next.returning && next.nucleo.snapshot().item_count() > 0
            }
        });
        if due && let Some(next) = self.next.take() {
            self.swap_in(next.nucleo, Some(next.run), next.returning);
        }
        if let Some(Some(failed)) = self.run.as_ref().and_then(|run| run.outcome.get()) {
            self.failure = Some(failed.clone());
        }
        // Whether the runs were done before the tick, so that their last lines were in it.
        let done = self.runs_done();
        let status = self.nucleo.tick(TICK_MS);
        self.settled = done && !status.running;
        if !status.running {
            self.return_to_item();
        }
        self.cursor = self.cursor.min(self.matched_count().saturating_sub(1));
    }

    fn return_to_item(&mut self) {
        let Some((text, row)) = self.returning_to.take() else {
            return;
        };
        let snapshot = self.nucleo.snapshot();
        self.cursor = (0..snapshot.matched_item_count())
            .find(|&n| snapshot.get_matched_item(n).unwrap().data.key() == text)
            .map_or(row, |n| n as usize);
    }

    /// Filter the list by `filter`.
    pub(crate) fn set_filter(&mut self, filter: &str) {
        if filter == self.filter {
            return;
        }
        let append = filter.starts_with(self.filter.as_str());
        self.filter = filter.to_owned();
        self.reparse(append);
        self.cursor = 0;
        self.settled = self.runs_done() && !self.nucleo.tick(TICK_MS).running;
    }

    fn reparse(&mut self, append: bool) {
        reparse(&mut self.nucleo, &self.filter, self.exact, append);
    }

    /// The file each item leads to (see [`Item::path`]), matched or not.
    pub(crate) fn paths(&self) -> impl Iterator<Item = &str> {
        let snapshot = self.nucleo.snapshot();
        (0..snapshot.item_count())
            .filter_map(move |i| snapshot.get_item(i).map(|item| item.data.path()))
    }

    /// What tells whether the items have changed: the list replaced, or items added.
    pub(crate) fn version(&self) -> (u64, usize) {
        (self.replaced, self.total_count())
    }

    pub(crate) fn matched_count(&self) -> usize {
        self.nucleo.snapshot().matched_item_count() as usize
    }

    pub(crate) fn total_count(&self) -> usize {
        self.nucleo.snapshot().item_count() as usize
    }

    pub(crate) fn cursor(&self) -> usize {
        self.cursor
    }

    /// Put the cursor on the first matching item that leads to `path`.
    pub(crate) fn select(&mut self, path: &str) {
        let snapshot = self.nucleo.snapshot();
        if let Some(n) = (0..snapshot.matched_item_count())
            .find(|&n| snapshot.get_matched_item(n).unwrap().data.path() == path)
        {
            self.cursor = n as usize;
        }
    }

    /// Move the cursor down, stopping at the last item, as fzf does.
    pub(crate) fn next(&mut self) {
        self.cursor = (self.cursor + 1).min(self.matched_count().saturating_sub(1));
    }

    /// Move the cursor up, stopping at the first item.
    pub(crate) fn previous(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    /// The first matching item of `rows` shown, scrolled as little as keeps the cursor in view
    /// (see [`super::scrolled`]).
    pub(crate) fn first_shown(&self, rows: usize) -> usize {
        let first = super::scrolled(self.offset.get(), self.cursor, self.matched_count(), rows);
        self.offset.set(first);
        first
    }

    /// The first row shown when the list was last drawn.
    #[cfg(test)]
    pub(crate) fn shown_from(&self) -> usize {
        self.offset.get()
    }

    pub(crate) fn selected_item(&self) -> Option<&Item> {
        Some(
            self.nucleo
                .snapshot()
                .get_matched_item(self.cursor as u32)?
                .data,
        )
    }

    /// The directory within the root the command runs in, ending in `/`, or empty for the root.
    pub(crate) fn dir(&self) -> &str {
        &self.runs.dir
    }

    /// Every item matching the filter.
    pub(crate) fn matched_items(&self) -> impl Iterator<Item = &Item> {
        let snapshot = self.nucleo.snapshot();
        (0..snapshot.matched_item_count())
            .filter_map(move |n| snapshot.get_matched_item(n).map(|item| item.data))
    }

    /// The `n`th item matching the filter.
    pub(crate) fn item(&self, n: usize) -> Option<&Item> {
        Some(self.nucleo.snapshot().get_matched_item(n as u32)?.data)
    }

    /// The characters of the `n`th matching item that the filter matched.
    pub(crate) fn match_indices(&self, n: usize) -> Vec<usize> {
        let snapshot = self.nucleo.snapshot();
        // What the filter matched is marked where the row shows it, which is only where the row
        // starts with it.
        let Some(item) = snapshot
            .get_matched_item(n as u32)
            .filter(|item| item.data.display.starts_with(&item.data.matched))
        else {
            return vec![];
        };
        let mut indices = vec![];
        let mut chars = vec![];
        let haystack = Utf32Str::new(&item.data.matched, &mut chars);
        snapshot.pattern().column_pattern(0).indices(
            haystack,
            &mut self.matcher.borrow_mut(),
            &mut indices,
        );
        indices.sort_unstable();
        indices.dedup();
        indices.into_iter().map(|i| i as usize).collect()
    }
}

/// How a run's rows are to be read: as known before it runs, its paths from a directory within
/// the project's root; or as its first rows decide, its search results drawn by delta as the
/// `Grep` says.
enum Plan {
    Known(How, String),
    Decide(Grep),
}

/// Run `command` as `runs` says, adding each line it prints to `nucleo`: as its model says, if
/// delta tui has one of it (see [`plan`]), else as its first rows decide. A command its model
/// says changes files, or prints no rows, is not run.
fn start(command: &str, runs: &Runs, nucleo: &Nucleo<Item>) -> Run {
    let grep = match &runs.reading {
        Reading::Json => {
            let plan = Plan::Known(How::Json, runs.dir.clone());
            return spawn(command, None, command, plan, runs, nucleo);
        }
        Reading::Rows(grep) => grep,
    };
    match plan(command, &runs.root.join(&runs.dir)) {
        Err(message) => Run::finished(Some(message)),
        Ok(Some((Kind::Matches, _))) => {
            let plan = Plan::Known(How::Kind(Kind::Matches), runs.dir.clone());
            spawn(&grep.drawing(command), None, command, plan, runs, nucleo)
        }
        Ok(Some((kind, base))) => {
            let plan = Plan::Known(How::Kind(kind), format!("{}{base}", runs.dir));
            spawn(command, None, command, plan, runs, nucleo)
        }
        Ok(None) => spawn(
            command,
            None,
            command,
            Plan::Decide(grep.clone()),
            runs,
            nucleo,
        ),
    }
}

/// What `command`, run in `in_dir`, prints, and the directory within `in_dir` its paths are
/// from (empty, or ending in `/`), by its model, if delta tui has one of it: none for a command
/// it has no model of, or one in the shell's syntax beyond a program and its arguments. What is
/// wrong with running it in a finder, which runs its command again on every edit: an option the
/// model does not know, output that is not one path or match per row, or changing files or
/// running other commands.
fn plan(command: &str, in_dir: &Path) -> Result<Option<(Kind, String)>, String> {
    let Some(argv) = simple_argv(command) else {
        return Ok(None);
    };
    let Some(model) = crate::commands::model(&argv) else {
        return Ok(None);
    };
    let model = model.map_err(|error| format!("{error}: run {command} without delta tui"))?;
    if model.runs_commands {
        return Err(
            "Won't run a command that changes files or runs other commands, as a finder runs its \
             command again on every edit: run it without delta tui"
                .to_owned(),
        );
    }
    let kind = match model.output {
        crate::commands::Output::Paths => Kind::Paths,
        crate::commands::Output::Matches => Kind::Matches,
        crate::commands::Output::NotRows => {
            return Err(
                "This command doesn't print one path or match per line, so a finder can't list \
                 it: remove the option that changes what it prints"
                    .to_owned(),
            );
        }
    };
    // An option the model doesn't know may change what the command prints: its rows say.
    if !model.unknown_options.is_empty() {
        return Ok(None);
    }
    // ls prints the names in the directory it lists; a file it is given, as it is.
    let base = model
        .base
        .filter(|base| in_dir.join(base).is_dir())
        .map(|base| format!("{}/", base.trim_end_matches('/')))
        .unwrap_or_default();
    Ok(Some((kind, base)))
}

/// The words of `command` if it is a program and its arguments, quoted as the shell quotes
/// them, and nothing else of the shell's: no pipe, list, redirection, substitution, variable,
/// glob or grouping outside quotes. A glob such as `*.rs` would be expanded by the shell, so its
/// words are not what the program is given.
pub(crate) fn simple_argv(command: &str) -> Option<Vec<String>> {
    let mut quote = None;
    let mut escaped = false;
    for c in command.chars() {
        match (quote, c) {
            _ if escaped => escaped = false,
            (None, '\\') | (Some('"'), '\\') => escaped = true,
            (None, '\'' | '"') => quote = Some(c),
            (Some(open), _) if c == open => quote = None,
            (
                None,
                '|' | '&' | ';' | '<' | '>' | '$' | '`' | '(' | ')' | '*' | '?' | '[' | '{' | '~',
            )
            | (Some('"'), '$' | '`') => return None,
            _ => {}
        }
    }
    shell_words::split(command)
        .ok()
        .filter(|argv| !argv.is_empty())
}

/// Add the item each of `lines` is, read as `how` says, to `injector`, skipping blank lines;
/// what is wrong with the first line that is not an item, if one is not.
fn add(
    lines: impl IntoIterator<Item = impl AsRef<str>>,
    how: How,
    root: &Path,
    dir: &str,
    injector: &nucleo::Injector<Item>,
) -> Option<String> {
    let mut unreadable = None;
    for line in lines {
        let line = line.as_ref();
        if line.trim().is_empty() {
            continue;
        }
        match Item::of_line(line, how, root, dir) {
            Ok(None) => {}
            Ok(Some(item)) => {
                injector.push(item, |item, columns| {
                    columns[0] = item.matched.as_str().into();
                });
            }
            Err(error) => {
                unreadable.get_or_insert(error);
            }
        }
    }
    unreadable
}

/// `rows`, search results `command` printed in `dir` within `root`, drawn by delta as `grep`
/// says, each added to `injector`; what is wrong, if delta can't draw them.
fn draw(
    grep: &Grep,
    command: &str,
    rows: impl Iterator<Item = String> + Send + 'static,
    root: &Path,
    dir: &str,
    injector: &nucleo::Injector<Item>,
) -> Option<String> {
    let mut delta = Command::new("sh");
    delta
        .arg("-c")
        .arg(grep.reading(command))
        .envs(grep.env.iter().map(|(name, value)| (name, value)))
        .current_dir(root.join(dir))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = match delta.spawn() {
        Ok(child) => child,
        Err(err) => {
            return Some(format!(
                "Couldn't run delta to draw {command}'s rows: {err}"
            ));
        }
    };
    let mut stdin = child.stdin.take().expect("stdin was piped");
    let writing = std::thread::spawn(move || {
        use std::io::Write;
        for row in rows {
            if writeln!(stdin, "{row}").is_err() {
                break;
            }
        }
    });
    let drawn = BufReader::new(child.stdout.take().expect("stdout was piped"))
        .lines()
        .map_while(Result::ok);
    let unreadable = add(drawn, How::Kind(Kind::Matches), root, dir, injector);
    let _ = writing.join();
    let _ = child.wait();
    unreadable
}

/// Run `script` under `sh -c`, given `input`, as `runs` says, adding each line it prints to
/// `nucleo`, read as `plan` says; `command` is what it runs, as messages say.
fn spawn(
    script: &str,
    input: Option<String>,
    command: &str,
    plan: Plan,
    runs: &Runs,
    nucleo: &Nucleo<Item>,
) -> Run {
    let (root, dir) = (runs.root.clone(), runs.dir.clone());
    let mut sh = Command::new("sh");
    sh.arg("-c").arg(script);
    // A script drawing search results runs delta, in the environment it draws in.
    if let (Reading::Rows(grep), Plan::Known(How::Kind(Kind::Matches), _)) = (&runs.reading, &plan)
    {
        sh.envs(grep.env.iter().map(|(name, value)| (name, value)));
    }
    let killer = Killer::default();
    let run = Run {
        killer: killer.clone(),
        outcome: Arc::new(OnceLock::new()),
        kind: Arc::new(OnceLock::new()),
    };
    let (outcome, kind) = (Arc::clone(&run.outcome), Arc::clone(&run.kind));
    let injector = nucleo.injector();
    let child = sh
        .current_dir(root.join(&dir))
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(err) => {
            let _ = outcome.set(Some(format!("Couldn't run {command}: {err}")));
            return run;
        }
    };
    let stdout = child.stdout.take().expect("stdout was piped");
    let mut stderr = child.stderr.take().expect("stderr was piped");
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        std::thread::spawn(move || {
            use std::io::Write;
            let _ = stdin.write_all(input.as_bytes());
        });
    }
    if !killer.hold(child) {
        let _ = outcome.set(None);
        return run;
    }
    let command = command.to_owned();
    std::thread::spawn(move || {
        let errors = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        });
        let mut lines = BufReader::new(stdout).lines().map_while(Result::ok);
        // Whether the command printed a row, if that is all that is known of what it printed.
        let mut printed = true;
        let unreadable = match plan {
            Plan::Known(how, paths_from) => {
                if let How::Kind(known) = how {
                    let _ = kind.set(known);
                }
                add(lines, how, &root, &paths_from, &injector)
            }
            // Decided by the first row that is not blank, so that a command that prints a row
            // and goes on running shows it: a command's rows are all of one kind.
            Plan::Decide(grep) => {
                let mut first = vec![];
                for line in lines.by_ref() {
                    let blank = line.trim().is_empty();
                    first.push(line);
                    if !blank {
                        break;
                    }
                }
                printed = first.iter().any(|row| !row.trim().is_empty());
                let decided = kind_of_rows(&first, &root.join(&dir));
                let _ = kind.set(decided);
                let rows = first.into_iter().chain(lines);
                match decided {
                    Kind::Matches => draw(&grep, &command, rows, &root, &dir, &injector),
                    other => add(rows, How::Kind(other), &root, &dir, &injector),
                }
            }
        };
        let errors = errors.join().unwrap_or_default();
        let failed = killer
            .release()
            .and_then(|mut child| child.wait().ok())
            .filter(|status| {
                !status.success()
                    // A search exits 1, saying nothing, when nothing matches.
                    && !((kind.get() == Some(&Kind::Matches) || !printed)
                        && status.code() == Some(1)
                        && errors.trim().is_empty())
            })
            .map(|status| match errors.trim() {
                "" => format!("{command} exited with {status}"),
                said => format!("{command}: {said}"),
            });
        let _ = outcome.set(failed.or(unreadable));
    });
    run
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A command with an option its model doesn't know is read by its rows, as that option may
    /// change what it prints; one its known options say changes files, or prints no rows, is
    /// still not run.
    #[test]
    fn a_command_with_an_unknown_option_is_read_by_its_rows() {
        let dir = std::env::temp_dir();
        assert_eq!(plan("rg --frob foo", &dir), Ok(None));
        assert!(plan("rg --frob -c foo", &dir).is_err());
        assert!(plan("fd --frob -x rm", &dir).is_err());
        assert_eq!(
            plan("rg -i foo", &dir),
            Ok(Some((Kind::Matches, String::new())))
        );
    }

    /// rg's JSON messages are search results, which delta draws; other JSON is text.
    #[test]
    fn rgs_json_is_search_results() {
        let dir = std::env::temp_dir();
        let begin = r#"{"type":"begin","data":{"path":{"text":"src/main.rs"}}}"#;
        assert_eq!(kind_of_rows(&[begin], &dir), Kind::Matches);
        assert_eq!(kind_of_rows(&[r#"{"display":"x"}"#], &dir), Kind::Text);
    }

    /// A line given that is not an item is reported, as a command's is.
    #[test]
    fn a_line_given_that_is_not_an_item_is_reported() {
        let runs = Runs {
            root: std::env::temp_dir(),
            dir: String::new(),
            reading: Reading::Json,
        };
        let mut list = List::of_text("{\"display\": \"a\"}\nnot json", runs);
        list.tick();
        assert_eq!(
            list.failure(),
            Some("This is not a JSON object with a display: not json")
        );
        assert_eq!(list.total_count(), 1);
    }

    /// A command whose rows delta draws from its output fails as the command does, under any
    /// POSIX `sh`, such as dash, which has no `pipefail`, and prints what delta drew.
    #[test]
    fn a_command_whose_output_delta_draws_fails_as_the_command_does() {
        let grep = Grep {
            // Ignoring the arguments delta is given.
            command: "sh -c 'sed s/^/drawn:/' delta".to_owned(),
            env: vec![],
        };
        let script = grep.drawing("printf 'a\\nb\\n'; exit 3");
        let output = Command::new("sh").arg("-c").arg(&script).output().unwrap();
        assert_eq!(output.status.code(), Some(3), "{script}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "drawn:a\ndrawn:b\n"
        );
        assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    }

    /// What the filter matched is marked on a row only where the row shows it: an item whose
    /// `match` is not the start of what it shows has nothing marked.
    #[test]
    fn a_match_is_marked_only_where_the_row_shows_it() {
        let runs = Runs {
            root: std::env::temp_dir(),
            dir: String::new(),
            reading: Reading::Json,
        };
        let mut list = List::of_text(
            "{\"display\": \"ab  cd\", \"match\": \"ab cd\"}\n{\"display\": \"ab cd\"}",
            runs,
        );
        list.set_filter("cd");
        list.tick();
        let marked: Vec<Vec<usize>> = (0..2).map(|n| list.match_indices(n)).collect();
        assert!(marked.contains(&vec![]), "{marked:?}");
        assert!(marked.contains(&vec![3, 4]), "{marked:?}");
    }

    #[test]
    fn exact_makes_each_plain_term_exact_and_quoted_terms_fuzzy() {
        for (filter, written) in [
            ("src err", "'src 'err"),
            ("'fuzzy exact", "fuzzy 'exact"),
            ("^start end$ !not", "^start end$ !not"),
            ("a\\ b c", "'a\\ b 'c"),
            ("", ""),
            ("a  b", "'a  'b"),
        ] {
            assert_eq!(exact(filter), written, "{filter}");
        }
    }
}
