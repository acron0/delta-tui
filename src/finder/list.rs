//! A finder's list: the lines a source command prints, read on another thread into nucleo, which
//! matches them against the filter in the background.

use std::cell::RefCell;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use nucleo::pattern::{CaseMatching, Normalization};
use nucleo::{Matcher, Nucleo, Utf32Str};

use super::app::Items;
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

    /// The item a line the source printed in `root` is, as `items` says to read it, or none if
    /// it shows nothing.
    fn of_line(line: &str, items: Items, root: &Path, dir: &str) -> Result<Option<Self>, String> {
        match items {
            Items::Lines => {
                let text = from_root(dir, line);
                Ok(Some(Self {
                    display: text.clone(),
                    rendered: None,
                    matched: text.clone(),
                    fields: [("text".to_owned(), text)].into(),
                }))
            }
            Items::Json => {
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
            Items::Grep => {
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

/// How many of its first rows text piped in must have, each, to be taken for grep output.
const GREP_ROWS: usize = 20;

/// Whether `text` is grep output: each of its first rows, without colors, has a file in `root`.
pub(crate) fn is_grep_output(text: &str, root: &Path) -> bool {
    let rows: Vec<String> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(GREP_ROWS)
        .map(crate::diff_renderer::strip_ansi)
        .collect();
    !rows.is_empty()
        && rows
            .iter()
            .all(|row| location(row.trim_end_matches('\n'), root).is_some())
}

/// Whether `text` is a list of paths of files in `root` joined with `dir`, as fd or find prints
/// one: one per row, `./` before each or not.
pub(crate) fn is_path_list(text: &str, root: &Path, dir: &str) -> bool {
    let rows: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let in_dir = root.join(dir);
    !rows.is_empty()
        && rows.iter().take(GREP_ROWS).all(|row| {
            let path = row.strip_prefix("./").unwrap_or(row);
            !path.is_empty() && in_dir.join(path).is_file()
        })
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

/// One run of the source command.
struct Run {
    killer: Killer,
    done: Arc<AtomicBool>,
    /// What the command said on stderr, if it failed.
    failed: Arc<Mutex<Option<String>>>,
}

impl Run {
    fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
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
/// that runs the source as delta's own subcommand, and the environment delta draws in.
#[derive(Clone)]
pub(crate) struct Grep {
    pub(crate) command: String,
    pub(crate) env: Vec<(OsString, OsString)>,
}

/// Where and how a list's command runs, and how its lines are read.
pub(crate) struct Runs {
    pub(crate) root: PathBuf,
    /// The directory within `root` the command runs in, ending in `/`, or empty for `root`:
    /// the paths it prints are from there, and items' files are made paths from `root`.
    pub(crate) dir: String,
    pub(crate) items: Items,
    /// For a source of grep rows, how delta draws them.
    pub(crate) grep: Option<Grep>,
}

/// The programs delta runs as its own subcommands, knowing what their output is.
const DRAWN_BY_DELTA: [&str; 2] = ["rg", "git"];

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
    /// The command, if this run is to become the list's command only if it lists the files the
    /// list shown has, as the command found writing rows piped in must (see [`List::adopt`]).
    adopting: Option<String>,
}

fn nucleo() -> Nucleo<Item> {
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
    pub(crate) fn of_text(text: &str, runs: Runs, writer: Option<&str>) -> Self {
        let mut list = Self::of_command(None, runs);
        // Grep rows are drawn by delta, told what wrote them, as a command's are.
        if list.runs.items == Items::Grep
            && let Some(grep) = &list.runs.grep
        {
            let from = writer.unwrap_or("grep");
            let mut sh = Command::new("sh");
            sh.arg("-c")
                .arg(format!(
                    "{} --grep-input-from {}",
                    grep.command,
                    shell_words::quote(from)
                ))
                .envs(grep.env.iter().map(|(name, value)| (name, value)));
            list.run = Some(spawn(
                sh,
                Some(text.to_owned()),
                from,
                &list.runs,
                &list.nucleo,
            ));
            return list;
        }
        let injector = list.nucleo.injector();
        for line in text.lines() {
            if let Ok(Some(item)) =
                Item::of_line(line, list.runs.items, &list.runs.root, &list.runs.dir)
            {
                injector.push(item, |item, columns| {
                    columns[0] = item.matched.as_str().into();
                });
            }
        }
        list
    }

    /// Run `command` in place of the command before: the run before is killed, and this one's
    /// lines replace the list as they arrive. With no command, the list is empty.
    ///
    /// As in fzf, the list shown stays until the new run lists something or is done, so that the
    /// list does not empty and fill again on each key.
    pub(crate) fn run(&mut self, command: Option<String>) {
        // The run before is killed, its list kept on screen.
        self.run = None;
        self.next = command.as_ref().map(|command| {
            let nucleo = nucleo();
            let run = start(command, &self.runs, &nucleo);
            Next {
                nucleo,
                run,
                returning: false,
                adopting: None,
            }
        });
        if self.next.is_none() {
            self.nucleo = nucleo();
            self.failure = None;
            self.replaced += 1;
            self.cursor = 0;
            self.reparse(false);
        }
        self.command = command;
    }

    /// What the last run said when it failed.
    pub(crate) fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// Run the command again, keeping the list shown until the new run is done.
    pub(crate) fn rerun(&mut self) {
        let Some(command) = &self.command else {
            return;
        };
        let nucleo = nucleo();
        let run = start(command, &self.runs, &nucleo);
        self.next = Some(Next {
            nucleo,
            run,
            returning: true,
            adopting: None,
        });
    }

    /// Run `command`, found writing the rows piped in that the list shows, and make it the
    /// list's command if, once done, it lists every file the first of them lead to: else it did
    /// not write them, as when it read what was piped to it, and the list stays as it is.
    pub(crate) fn adopt(&mut self, command: String) {
        let nucleo = nucleo();
        let run = start(&command, &self.runs, &nucleo);
        self.next = Some(Next {
            nucleo,
            run,
            returning: true,
            adopting: Some(command),
        });
    }

    /// The command the list runs, if it is not rows piped in.
    pub(crate) fn command(&self) -> Option<&str> {
        self.command.as_deref()
    }

    /// Whether a run is still adding items, or nucleo still matching them.
    pub(crate) fn is_busy(&self) -> bool {
        self.run.as_ref().is_some_and(|run| !run.is_done()) || self.next.is_some()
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
        if due && let Some(next) = self.next.as_mut().filter(|next| next.adopting.is_some()) {
            // All it lists, to compare with what is shown.
            while next.nucleo.tick(TICK_MS).running {}
            let listed: std::collections::HashSet<&str> = {
                let snapshot = next.nucleo.snapshot();
                (0..snapshot.item_count())
                    .filter_map(|i| snapshot.get_item(i).map(|item| item.data.path()))
                    .collect()
            };
            let snapshot = self.nucleo.snapshot();
            let wrote = (0..snapshot.item_count().min(GREP_ROWS as u32))
                .filter_map(|i| snapshot.get_item(i))
                .all(|item| listed.contains(item.data.path()));
            if !wrote {
                self.next = None;
            }
        }
        if due && let Some(next) = self.next.take() {
            let Next {
                nucleo,
                run,
                returning,
                adopting,
            } = next;
            if adopting.is_some() {
                self.command = adopting;
            }
            self.failure = None;
            if returning && let Some(selected) = self.selected_item().map(Item::key) {
                self.returning_to = Some((selected, self.cursor));
            }
            if !returning {
                self.cursor = 0;
            }
            self.nucleo = nucleo;
            self.run = Some(run);
            self.replaced += 1;
            self.reparse(false);
        }
        if let Some(run) = self.run.as_ref().filter(|run| run.is_done())
            && let Some(failed) = run.failed.lock().unwrap().take()
        {
            self.failure = Some(failed);
        }
        // Whether the run was done before the tick, so that its last lines were in it.
        let done = self.run.as_ref().is_none_or(Run::is_done) && self.next.is_none();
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
        let done = self.run.as_ref().is_none_or(Run::is_done) && self.next.is_none();
        self.settled = done && !self.nucleo.tick(TICK_MS).running;
    }

    fn reparse(&mut self, append: bool) {
        let filter = if self.exact {
            exact(&self.filter)
        } else {
            self.filter.clone()
        };
        // Typing on narrows the matches in either mode: a term made longer, or given `$`, is
        // matched by no more rows.
        self.nucleo.pattern.reparse(
            0,
            &filter,
            CaseMatching::Smart,
            Normalization::Smart,
            append,
        );
    }

    /// Every item's text, matched or not.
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

    /// Put the cursor on the matching item that shows `display`, if one does.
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

    /// The `n`th item matching the filter.
    pub(crate) fn item(&self, n: usize) -> Option<&Item> {
        Some(self.nucleo.snapshot().get_matched_item(n as u32)?.data)
    }

    /// The characters of the `n`th matching item that the filter matched.
    pub(crate) fn match_indices(&self, n: usize) -> Vec<usize> {
        let snapshot = self.nucleo.snapshot();
        let Some(item) = snapshot.get_matched_item(n as u32) else {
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

/// Run `command` as `runs` says, adding each line it prints to `nucleo`. Grep rows are drawn by
/// delta: rg and git run as its own subcommands, which tell it most about what they print; any
/// other command's output is handed to it, told what wrote it.
fn start(command: &str, runs: &Runs, nucleo: &Nucleo<Item>) -> Run {
    let mut sh = Command::new("sh");
    match &runs.grep {
        Some(grep)
            if command
                .split_whitespace()
                .next()
                .is_some_and(|program| DRAWN_BY_DELTA.contains(&program)) =>
        {
            sh.arg("-c")
                .arg(format!("{} {command}", grep.command))
                .envs(grep.env.iter().map(|(name, value)| (name, value)));
        }
        Some(grep) if runs.items == Items::Grep => {
            // Failing as the command does, not as delta does.
            sh.arg("-c")
                .arg(format!(
                    "set -o pipefail; {command} | {} --grep-input-from {}",
                    grep.command,
                    shell_words::quote(command)
                ))
                .envs(grep.env.iter().map(|(name, value)| (name, value)));
        }
        _ => {
            sh.arg("-c").arg(command);
        }
    }
    spawn(sh, None, command, runs, nucleo)
}

/// Run `sh`, given `input`, as `runs` says, adding each line it prints to `nucleo`; `command` is
/// what it runs, as messages say.
fn spawn(
    mut sh: Command,
    input: Option<String>,
    command: &str,
    runs: &Runs,
    nucleo: &Nucleo<Item>,
) -> Run {
    let (root, dir, items) = (runs.root.clone(), runs.dir.clone(), runs.items);
    let killer = Killer::default();
    let done = Arc::new(AtomicBool::new(false));
    let failed = Arc::new(Mutex::new(None));
    let run = Run {
        killer: killer.clone(),
        done: Arc::clone(&done),
        failed: Arc::clone(&failed),
    };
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
            *failed.lock().unwrap() = Some(format!("Couldn't run {command}: {err}"));
            done.store(true, Ordering::Release);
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
        done.store(true, Ordering::Release);
        return run;
    }
    let command = command.to_owned();
    std::thread::spawn(move || {
        let errors = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        });
        let mut unreadable = None;
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else {
                break;
            };
            if line.trim().is_empty() {
                continue;
            }
            match Item::of_line(&line, items, &root, &dir) {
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
        let errors = errors.join().unwrap_or_default();
        if let Some(error) = unreadable {
            *failed.lock().unwrap() = Some(error);
        }
        if let Some(mut child) = killer.release()
            && let Ok(status) = child.wait()
            && !status.success()
            // A grep command exits 1, saying nothing, when nothing matches.
            && !(items == Items::Grep && status.code() == Some(1) && errors.trim().is_empty())
        {
            let said = errors.trim();
            *failed.lock().unwrap() = Some(if said.is_empty() {
                format!("{command} exited with {status}")
            } else {
                format!("{command}: {said}")
            });
        }
        done.store(true, Ordering::Release);
    });
    run
}

#[cfg(test)]
mod tests {
    use super::*;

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
