//! The tree presentation of a finder's list of paths, as file explorers show one: the top
//! directory's entries, directories first, each directory unfolded in place, its entries
//! indented under it.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct Tree {
    /// The directories unfolded, as paths ending in `/`.
    unfolded: BTreeSet<String>,
    /// The rows shown: the entries of the top directory and of each directory unfolded.
    rows: Vec<Row>,
    cursor: usize,
    /// The first row shown when the tree was last drawn (see [`super::scrolled`]).
    offset: Cell<usize>,
}

pub(crate) struct Row {
    /// The entry's path, ending in `/` for a directory.
    pub(crate) path: String,
    /// How many directories it is in.
    pub(crate) depth: usize,
}

impl Row {
    pub(crate) fn is_dir(&self) -> bool {
        self.path.ends_with('/')
    }

    /// The entry's name, ending in `/` for a directory.
    pub(crate) fn name(&self) -> &str {
        let path = self.path.trim_end_matches('/');
        let start = path.rfind('/').map_or(0, |at| at + 1);
        &self.path[start..]
    }
}

/// A directory's entries: its directories, then its files.
#[derive(Default)]
struct Dir {
    dirs: BTreeMap<String, Dir>,
    files: BTreeSet<String>,
}

impl Tree {
    /// The tree of `paths` unfolded down to `path`, with the cursor on it.
    pub(crate) fn at<'a>(path: &str, paths: impl Iterator<Item = &'a str>) -> Self {
        let mut unfolded = BTreeSet::new();
        let mut at = 0;
        while let Some(slash) = path[at..].find('/') {
            at += slash + 1;
            unfolded.insert(path[..at].to_owned());
        }
        let mut tree = Self {
            unfolded,
            rows: vec![],
            cursor: 0,
            offset: Cell::new(0),
        };
        tree.make_rows(paths, Some(path.to_owned()));
        tree
    }

    /// Make the rows from `paths`, keeping the cursor on the entry it was on.
    pub(crate) fn refresh<'a>(&mut self, paths: impl Iterator<Item = &'a str>) {
        let selected = self.selected_path();
        self.make_rows(paths, selected);
    }

    /// Make the rows from `paths`, with the cursor on `selected` if it is one of them, else on
    /// the row it was on.
    fn make_rows<'a>(&mut self, paths: impl Iterator<Item = &'a str>, selected: Option<String>) {
        let mut top = Dir::default();
        for path in paths {
            let mut dir = &mut top;
            // A path ending in `/`, as fd lists a directory, is the directory alone.
            let (dirs, file) = match path.strip_suffix('/') {
                Some(dir) => (dir, None),
                None => match path.rsplit_once('/') {
                    Some((dirs, file)) => (dirs, Some(file)),
                    None => ("", Some(path)),
                },
            };
            // An absolute path's first part is the empty name of `/`, its top directory.
            let mut parts = dirs.split('/');
            let root = path.starts_with('/').then(|| parts.next()).flatten();
            for part in root
                .into_iter()
                .chain(parts.filter(|part| !part.is_empty()))
            {
                dir = dir.dirs.entry(part.to_owned()).or_default();
            }
            if let Some(file) = file {
                dir.files.insert(file.to_owned());
            }
        }
        self.rows.clear();
        self.push_rows(&top, "", 0);
        if let Some(at) =
            selected.and_then(|selected| self.rows.iter().position(|row| row.path == selected))
        {
            self.cursor = at;
        }
        self.cursor = self.cursor.min(self.rows.len().saturating_sub(1));
    }

    fn push_rows(&mut self, dir: &Dir, prefix: &str, depth: usize) {
        for (name, sub) in &dir.dirs {
            let path = format!("{prefix}{name}/");
            let unfolded = self.unfolded.contains(&path);
            self.rows.push(Row {
                path: path.clone(),
                depth,
            });
            if unfolded {
                self.push_rows(sub, &path, depth + 1);
            }
        }
        for name in &dir.files {
            self.rows.push(Row {
                path: format!("{prefix}{name}"),
                depth,
            });
        }
    }

    pub(crate) fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub(crate) fn cursor(&self) -> usize {
        self.cursor
    }

    pub(crate) fn selected(&self) -> Option<&Row> {
        self.rows.get(self.cursor)
    }

    /// The path of the selected entry, ending in `/` for a directory.
    pub(crate) fn selected_path(&self) -> Option<String> {
        self.selected().map(|row| row.path.clone())
    }

    /// Whether the selected entry is a directory unfolded.
    fn selected_is_unfolded(&self) -> bool {
        self.selected()
            .is_some_and(|row| self.unfolded.contains(&row.path))
    }

    /// Move the cursor down, stopping at the last row.
    pub(crate) fn next(&mut self) {
        self.down(1);
    }

    /// Move the cursor up, stopping at the first row.
    pub(crate) fn previous(&mut self) {
        self.up(1);
    }

    /// Move the cursor `n` rows down, stopping at the last.
    pub(crate) fn down(&mut self, n: usize) {
        self.move_to((self.cursor + n).min(self.rows.len().saturating_sub(1)));
    }

    /// Move the cursor `n` rows up, stopping at the first.
    pub(crate) fn up(&mut self, n: usize) {
        self.move_to(self.cursor.saturating_sub(n));
    }

    fn move_to(&mut self, cursor: usize) {
        if !self.rows.is_empty() {
            self.cursor = cursor;
        }
    }

    /// The first row of `rows` shown, scrolled as little as keeps the cursor in view.
    pub(crate) fn first_shown(&self, rows: usize) -> usize {
        let first = super::scrolled(self.offset.get(), self.cursor, self.rows.len(), rows);
        self.offset.set(first);
        first
    }

    /// The first row shown when the tree was last drawn.
    #[cfg(test)]
    pub(crate) fn shown_from(&self) -> usize {
        self.offset.get()
    }

    /// right on a directory: unfold it, or if it is unfolded go to its first entry. Returns
    /// whether the rows are to be made again.
    pub(crate) fn go_in(&mut self) -> bool {
        let Some(row) = self.selected().filter(|row| row.is_dir()) else {
            return false;
        };
        if self.selected_is_unfolded() {
            let depth = row.depth;
            if self
                .rows
                .get(self.cursor + 1)
                .is_some_and(|next| next.depth > depth)
            {
                self.move_to(self.cursor + 1);
            }
            return false;
        }
        self.unfolded.insert(row.path.clone());
        true
    }

    /// left: fold the selected directory if it is unfolded, or else go to the directory it is
    /// in. Returns whether the rows are to be made again.
    pub(crate) fn go_out(&mut self) -> bool {
        if self.selected_is_unfolded() {
            let path = self.selected_path().unwrap();
            self.unfolded.remove(&path);
            return true;
        }
        let Some(depth) = self.selected().map(|row| row.depth).filter(|&d| d > 0) else {
            return false;
        };
        if let Some(parent) = (0..self.cursor).rev().find(|&n| self.rows[n].depth < depth) {
            self.move_to(parent);
        }
        false
    }

    /// enter on a directory: unfold it, or fold it if it is unfolded.
    pub(crate) fn toggle(&mut self) {
        if let Some(path) = self.selected_path().filter(|path| path.ends_with('/'))
            && !self.unfolded.remove(&path)
        {
            self.unfolded.insert(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory listed among the paths, as fd lists one, ending in `/`, is that directory,
    /// shown once, not also a file.
    #[test]
    fn a_directory_listed_among_the_paths_is_shown_once() {
        let paths = ["bench/", "bench/bench-history"];
        let tree = Tree::at("bench/bench-history", paths.into_iter());
        let rows: Vec<&str> = tree.rows().iter().map(|row| row.path.as_str()).collect();
        assert_eq!(rows, ["bench/", "bench/bench-history"]);
    }

    /// An absolute path is under `/`, the top directory, and keeps its leading `/`.
    #[test]
    fn an_absolute_path_is_under_the_root_directory() {
        let paths = ["/a/x", "/y", "z"];
        let tree = Tree::at("/a/x", paths.into_iter());
        let rows: Vec<&str> = tree.rows().iter().map(|row| row.path.as_str()).collect();
        assert_eq!(rows, ["/", "/a/", "/a/x", "/y", "z"]);
        assert_eq!(tree.selected_path().as_deref(), Some("/a/x"));
        assert_eq!(tree.rows()[0].name(), "/");
    }
}
