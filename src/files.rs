//! Comparing two directories (`git difftool -d`): the files that differ,
//! a tree to pick one from, and switching between them.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::agent::Agent;
use crate::app::{App, Key, Mode};
use crate::doc::LEFT;
use crate::input;
use crate::stage;

/// What happened to a file between the old and the new directory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Added,
    Deleted,
    Modified,
    /// Moved from another path, perhaps with changes.
    Renamed,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Entry {
    /// Relative to both directories; for a renamed file, the new path.
    pub path: PathBuf,
    pub status: Status,
    /// Where a renamed file was before.
    pub from: Option<PathBuf>,
    /// Lines added and removed; `None` for a file that is not text.
    pub stat: Option<(usize, usize)>,
}

impl Entry {
    #[cfg(test)]
    pub fn new(path: impl Into<PathBuf>, status: Status) -> Entry {
        Entry {
            path: path.into(),
            status,
            from: None,
            stat: None,
        }
    }
}

/// Renames are only looked for among this many deleted times added files.
const MAX_RENAME_PAIRS: usize = 10_000;

/// How alike two files must be, as a share of their lines, to count as
/// one file renamed. Git's default as well.
const RENAME_SIMILARITY: f64 = 0.5;

fn lines_of(bytes: &[u8]) -> Option<Vec<String>> {
    Some(input::parse(std::str::from_utf8(bytes).ok()?).lines)
}

/// How alike two files are, from 0 to 1.
fn similarity(a: &[u8], b: &[u8]) -> f64 {
    if a == b {
        return 1.0;
    }
    let (Some(a), Some(b)) = (lines_of(a), lines_of(b)) else {
        return 0.0;
    };
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let (_, removed) = stage::stat(&a, &b);
    2.0 * (a.len() - removed) as f64 / (a.len() + b.len()) as f64
}

/// Joins a deleted and an added file that are alike enough into one
/// renamed file, most alike first.
fn find_renames(entries: &mut Vec<Entry>, old: &Path, new: &Path) {
    let read = |root: &Path, e: &Entry| std::fs::read(root.join(&e.path)).unwrap_or_default();
    let gone: Vec<usize> = (0..entries.len())
        .filter(|&i| entries[i].status == Status::Deleted)
        .collect();
    let added: Vec<usize> = (0..entries.len())
        .filter(|&i| entries[i].status == Status::Added)
        .collect();
    if gone.is_empty() || added.is_empty() || gone.len() * added.len() > MAX_RENAME_PAIRS {
        return;
    }
    let before: Vec<Vec<u8>> = gone.iter().map(|&i| read(old, &entries[i])).collect();
    let after: Vec<Vec<u8>> = added.iter().map(|&i| read(new, &entries[i])).collect();
    let mut pairs = Vec::new();
    for (g, a_bytes) in before.iter().enumerate() {
        for (a, b_bytes) in after.iter().enumerate() {
            let score = similarity(a_bytes, b_bytes);
            if score >= RENAME_SIMILARITY {
                pairs.push((score, g, a));
            }
        }
    }
    pairs.sort_by(|x, y| y.0.total_cmp(&x.0));
    let (mut used_g, mut used_a) = (vec![false; gone.len()], vec![false; added.len()]);
    let mut dropped = Vec::new();
    for (_, g, a) in pairs {
        if used_g[g] || used_a[a] {
            continue;
        }
        used_g[g] = true;
        used_a[a] = true;
        let from = entries[gone[g]].path.clone();
        let e = &mut entries[added[a]];
        e.status = Status::Renamed;
        e.from = Some(from);
        e.stat = match (lines_of(&before[g]), lines_of(&after[a])) {
            (Some(x), Some(y)) => Some(stage::stat(&x, &y)),
            _ => None,
        };
        dropped.push(gone[g]);
    }
    dropped.sort_unstable();
    for i in dropped.into_iter().rev() {
        entries.remove(i);
    }
}

/// A line of the file tree.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Row {
    pub depth: usize,
    pub name: String,
    /// The entry a file row shows; `None` for a directory.
    pub file: Option<usize>,
}

/// Opens the comparison of one file: `old` against `new`, where `name`
/// picks the language and changes are written to `new` if `editable`.
pub fn load_diff(old: &Path, new: &Path, name: &str, editable: bool) -> Result<App, String> {
    let old = input::read(old, true)?;
    let new_text = input::read(new, true)?;
    let crlf = if new_text.lines.is_empty() {
        old.crlf
    } else {
        new_text.crlf
    };
    let final_newline = new_text
        .final_newline
        .or(old.final_newline)
        .unwrap_or(true);
    let mut app = App::new_diff(
        old.lines,
        new_text.lines,
        name,
        new.to_path_buf(),
        editable,
    );
    app.eol = if crlf { "\r\n" } else { "\n" };
    app.final_newline = final_newline;
    if editable {
        app.repo = crate::stage::Repo::find(new);
        app.refresh_index();
    }
    Ok(app)
}

/// All files below `dir`, relative to `root`. Links are followed, as git
/// links the files of the working tree into its temporary directory.
fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let meta = std::fs::metadata(&path)?;
        if meta.is_dir() {
            walk(root, &path, out)?;
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_path_buf());
        }
    }
    Ok(())
}

fn files_in(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    walk(dir, dir, &mut out).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    Ok(out)
}

/// The files that differ between two directories, in the order of the tree.
pub fn changed_files(old: &Path, new: &Path) -> Result<Vec<Entry>, String> {
    let mut paths: BTreeMap<PathBuf, (bool, bool)> = BTreeMap::new();
    for p in files_in(old)? {
        paths.entry(p).or_default().0 = true;
    }
    for p in files_in(new)? {
        paths.entry(p).or_default().1 = true;
    }
    let mut entries = Vec::new();
    for (path, in_both) in paths {
        let before = in_both.0.then(|| std::fs::read(old.join(&path)).unwrap_or_default());
        let after = in_both.1.then(|| std::fs::read(new.join(&path)).unwrap_or_default());
        let lines = |bytes: &Option<Vec<u8>>| match bytes {
            Some(b) => lines_of(b),
            None => Some(Vec::new()),
        };
        let status = match in_both {
            (true, true) if before == after => continue,
            (true, true) => Status::Modified,
            (false, _) => Status::Added,
            (true, false) => Status::Deleted,
        };
        let stat = match (lines(&before), lines(&after)) {
            (Some(a), Some(b)) => Some(stage::stat(&a, &b)),
            _ => None,
        };
        entries.push(Entry {
            path,
            status,
            from: None,
            stat,
        });
    }
    find_renames(&mut entries, old, new);
    Ok(tree(entries).0)
}

#[derive(Default)]
struct Node {
    dirs: BTreeMap<String, Node>,
    files: BTreeMap<String, Entry>,
}

/// Sorts the entries as the tree shows them, directories first, and lays
/// out the tree. A directory with nothing but one directory in it shares
/// that directory's row, as in `src/app`.
pub fn tree(entries: Vec<Entry>) -> (Vec<Entry>, Vec<Row>) {
    let mut root = Node::default();
    for e in entries {
        let mut node = &mut root;
        let parts: Vec<String> = e
            .path
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let Some((file, dirs)) = parts.split_last() else {
            continue;
        };
        for d in dirs {
            node = node.dirs.entry(d.clone()).or_default();
        }
        node.files.insert(file.clone(), e);
    }
    let mut entries = Vec::new();
    let mut rows = Vec::new();
    emit(root, 0, &mut entries, &mut rows);
    (entries, rows)
}

fn emit(node: Node, depth: usize, entries: &mut Vec<Entry>, rows: &mut Vec<Row>) {
    for (name, mut dir) in node.dirs {
        let mut name = name;
        while dir.files.is_empty() && dir.dirs.len() == 1 {
            let (sub, inner) = dir.dirs.pop_first().expect("one directory");
            name = format!("{name}/{sub}");
            dir = inner;
        }
        rows.push(Row {
            depth,
            name,
            file: None,
        });
        emit(dir, depth + 1, entries, rows);
    }
    for (name, entry) in node.files {
        rows.push(Row {
            depth,
            name,
            file: Some(entries.len()),
        });
        entries.push(entry);
    }
}

/// What every file of a directory comparison is opened with.
#[derive(Clone, Default)]
pub struct Options {
    /// Write a changed file when another one is shown and before quitting.
    pub autosave: bool,
    pub agent: Option<Agent>,
}

/// The files of a directory comparison, each opened once it is first shown
/// and kept open with its changes and undo history while others are shown.
pub struct DirDiff {
    old: PathBuf,
    new: PathBuf,
    pub entries: Vec<Entry>,
    pub rows: Vec<Row>,
    apps: Vec<Option<App>>,
    /// The entry on screen.
    pub current: usize,
    /// Whether keys go to the file tree instead of the panes.
    pub tree_focus: bool,
    /// First visible row of the tree.
    pub tree_top: usize,
    /// Exit code once the tool should quit.
    pub quit: Option<i32>,
    options: Options,
    /// Per entry: whether it is marked as viewed.
    pub viewed: Vec<bool>,
    /// Per entry: what git has staged of it when the tool started, as
    /// (some staged, some not staged).
    index_status: Vec<Option<(bool, bool)>>,
}

impl DirDiff {
    pub fn open(old: &Path, new: &Path, options: Options) -> Result<DirDiff, String> {
        let entries = changed_files(old, new)?;
        if entries.is_empty() {
            return Err("the directories have no differences".into());
        }
        Ok(DirDiff::with(old, new, entries, options))
    }

    /// The comparison of `entries` between two directories.
    pub fn with(old: &Path, new: &Path, entries: Vec<Entry>, options: Options) -> DirDiff {
        let (entries, rows) = tree(entries);
        let mut dd = DirDiff {
            old: old.to_path_buf(),
            new: new.to_path_buf(),
            apps: entries.iter().map(|_| None).collect(),
            entries,
            rows,
            current: 0,
            tree_focus: false,
            tree_top: 0,
            quit: None,
            options,
            viewed: Vec::new(),
            index_status: Vec::new(),
        };
        dd.viewed = vec![false; dd.entries.len()];
        dd.index_status = dd.read_index_status();
        dd.select(0);
        dd
    }

    pub fn app(&self) -> &App {
        self.apps[self.current].as_ref().expect("the shown file is open")
    }

    pub fn app_mut(&mut self) -> &mut App {
        self.apps[self.current].as_mut().expect("the shown file is open")
    }

    /// Whether the file of an entry has unsaved changes.
    pub fn modified(&self, idx: usize) -> bool {
        self.apps[idx].as_ref().is_some_and(|a| a.doc.modified)
    }

    /// Opens a file. It can be changed if git linked the working tree file
    /// into its directory, which it does for the new side when that is the
    /// working tree.
    /// What git has staged of each file, for the files git linked from
    /// its working tree.
    fn read_index_status(&self) -> Vec<Option<(bool, bool)>> {
        let real: Vec<Option<PathBuf>> = self
            .entries
            .iter()
            .map(|e| {
                let new = self.new.join(&e.path);
                let linked = std::fs::symlink_metadata(&new).ok()?.file_type().is_symlink();
                linked.then(|| new.canonicalize().ok()).flatten()
            })
            .collect();
        let Some(first) = real.iter().flatten().next() else {
            return vec![None; self.entries.len()];
        };
        let Some((top, status)) = first.parent().and_then(stage::repo_status) else {
            return vec![None; self.entries.len()];
        };
        real.iter()
            .map(|p| {
                let rel = p.as_ref()?.strip_prefix(&top).ok()?.to_str()?;
                Some(status.get(rel).copied().unwrap_or_default())
            })
            .collect()
    }

    /// Lines added and removed in a file, following the changes made to
    /// it here.
    pub fn stat(&self, idx: usize) -> Option<(usize, usize)> {
        match &self.apps[idx] {
            // A text file that is open: as it is now.
            Some(app) if self.entries[idx].stat.is_some() => Some(
                app.doc
                    .chunks
                    .iter()
                    .fold((0, 0), |(a, d), c| (a + c.out.len(), d + c.left.len())),
            ),
            _ => self.entries[idx].stat,
        }
    }

    /// Whether git has the file's differences staged: all of them
    /// (`Some(true)`), some (`Some(false)`) or none.
    pub fn staged(&self, idx: usize) -> Option<bool> {
        match &self.apps[idx] {
            Some(app) if app.repo.is_some() => {
                let (n, all) = (app.staged_count(), app.doc.chunks.len());
                (n > 0).then_some(n == all)
            }
            _ => match self.index_status[idx]? {
                (true, false) => Some(true),
                (true, true) => Some(false),
                _ => None,
            },
        }
    }

    /// Marks the file on screen as viewed, or not.
    fn toggle_viewed(&mut self) {
        let i = self.current;
        self.viewed[i] = !self.viewed[i];
        let left = self.viewed.iter().filter(|&&v| !v).count();
        let text = match (self.viewed[i], left) {
            (true, 0) => "Viewed; that was the last file".to_string(),
            (true, n) => format!("Viewed; {n} left (]f goes to the next)"),
            (false, _) => "No longer marked as viewed".to_string(),
        };
        self.app_mut().msg(text);
    }

    /// `]f` / `[f`: the next file not viewed yet, in that direction.
    fn step_unviewed(&mut self, by: isize) {
        let mut i = self.current;
        while let Some(next) = i.checked_add_signed(by).filter(|&n| n < self.entries.len()) {
            if !self.viewed[next] {
                return self.select(next);
            }
            i = next;
        }
        let msg = if self.viewed.iter().all(|&v| v) {
            "All files are viewed".to_string()
        } else {
            let at = if by > 0 { "after" } else { "before" };
            format!("No file left to view {at} this one")
        };
        self.app_mut().msg(msg);
    }

    fn load(&self, idx: usize) -> App {
        let e = &self.entries[idx];
        let name = e.path.display().to_string();
        let from = e.from.as_ref().unwrap_or(&e.path);
        let (old, new) = (self.old.join(from), self.new.join(&e.path));
        let linked = std::fs::symlink_metadata(&new).is_ok_and(|m| m.file_type().is_symlink());
        let editable = linked && e.status != Status::Deleted;
        let mut app = load_diff(&old, &new, &name, editable).unwrap_or_else(|err| {
            let mut app = App::new_diff(Vec::new(), Vec::new(), &name, new, false);
            app.titles[0] = format!("Old  {name}  (cannot be shown)");
            app.titles[1] = format!("New  {name}  (cannot be shown)");
            app.err(err);
            app
        });
        if let Some(from) = &e.from {
            app.titles[0] = format!("Old  {}", from.display());
        }
        app.in_dir = true;
        app.autosave = self.options.autosave;
        app.agent = self.options.agent.clone();
        app
    }

    /// Whether an agent is at work on any of the files.
    pub fn busy(&self) -> bool {
        self.apps.iter().flatten().any(|a| a.job.is_some())
    }

    /// Takes the answers of the agents that are done; returns whether any came.
    pub fn poll_agents(&mut self) -> bool {
        let mut came = false;
        for app in self.apps.iter_mut().flatten() {
            came |= app.poll_agent();
        }
        came
    }

    /// Shows another file. With autosave the one on screen is written
    /// first, and stays on screen if that fails.
    pub fn select(&mut self, idx: usize) {
        if self.options.autosave && idx != self.current && self.modified(self.current) {
            let app = self.app_mut();
            if !app.write() {
                return;
            }
        }
        if self.apps[idx].is_none() {
            self.apps[idx] = Some(self.load(idx));
        }
        self.current = idx;
    }

    /// Shows the next file (`by` = 1) or the previous one (-1).
    fn step(&mut self, by: isize) {
        match self.current.checked_add_signed(by) {
            Some(i) if i < self.entries.len() => self.select(i),
            _ => {
                let at = if by > 0 { "last" } else { "first" };
                self.app_mut().msg(format!("This is the {at} file"));
            }
        }
    }

    pub fn handle_key(&mut self, key: Key) {
        if self.tree_focus {
            return self.tree_key(key);
        }
        let app = self.app_mut();
        if app.mode == Mode::Normal {
            let to_tree = matches!(
                (app.keys.as_slice(), key),
                ([], Key::Ctrl('h'))
                    | ([Key::Ctrl('w')], Key::Char('h') | Key::Ctrl('h') | Key::Left)
            );
            let file = match (app.keys.as_slice(), key) {
                ([Key::Char(']')], Key::Char('f')) => Some(1),
                ([Key::Char('[')], Key::Char('f')) => Some(-1),
                _ => None,
            };
            if (to_tree && app.pane == LEFT) || file.is_some() {
                app.keys.clear();
                app.message = None;
                match file {
                    Some(by) => self.step_unviewed(by),
                    None => self.tree_focus = true,
                }
                return;
            }
        }
        if app.mode == Mode::Leader && key == Key::Char('v') {
            app.mode = Mode::Normal;
            app.message = None;
            return self.toggle_viewed();
        }
        let mut forced = false;
        if app.mode == Mode::Cmd && key == Key::Enter {
            let cmd = app.input.trim().to_string();
            match cmd.as_str() {
                "wa" | "wall" | "wqa" | "xa" | "wqa!" | "xa!" => {
                    app.input.clear();
                    app.mode = Mode::Normal;
                    app.message = None;
                    return self.write_all(!cmd.starts_with("wa"));
                }
                "q!" | "qa!" | "cq" | "cq!" => forced = true,
                _ => {}
            }
        }
        app.handle_key(key);
        if let Some(code) = app.quit.take() {
            self.request_quit(code, forced);
        }
    }

    fn tree_key(&mut self, key: Key) {
        self.app_mut().message = None;
        match key {
            Key::Char('j') | Key::Down | Key::Ctrl('n') => self.step(1),
            Key::Char('k') | Key::Up | Key::Ctrl('p') => self.step(-1),
            Key::Char('g') | Key::Home => self.select(0),
            Key::Char('G') | Key::End => self.select(self.entries.len() - 1),
            Key::Char('v') => self.toggle_viewed(),
            Key::Enter | Key::Char('l') | Key::Right | Key::Ctrl('l') | Key::Tab | Key::Esc => {
                self.tree_focus = false
            }
            Key::Char('q') => {
                if self.app().doc.modified && !self.options.autosave {
                    self.app_mut()
                        .err("No write since last change (:q! discards it, :wq writes)");
                } else {
                    self.request_quit(0, false);
                }
            }
            Key::Char(':') => {
                self.tree_focus = false;
                self.app_mut().handle_key(key);
            }
            _ => {}
        }
    }

    /// Quits unless files other than the one on screen have unsaved
    /// changes and the quit is not `forced`.
    fn request_quit(&mut self, code: i32, forced: bool) {
        if self.options.autosave && !forced && code == 0 {
            return self.write_all(true);
        }
        let unsaved: Vec<String> = (0..self.entries.len())
            .filter(|&i| i != self.current && self.modified(i))
            .map(|i| self.entries[i].path.display().to_string())
            .collect();
        if forced || code != 0 || unsaved.is_empty() {
            self.quit = Some(code);
            return;
        }
        let what = match unsaved.as_slice() {
            [one] => format!("{one} has"),
            many => format!("{} files have", many.len()),
        };
        self.app_mut().err(format!(
            "{what} unsaved changes (:wqa writes them, :qa! discards them)"
        ));
    }

    /// `:wa`: writes every changed file; with `quit` (`:wqa`) quits after.
    fn write_all(&mut self, quit: bool) {
        let mut written = 0;
        let mut failed = None;
        for i in 0..self.entries.len() {
            if !self.modified(i) {
                continue;
            }
            let app = self.apps[i].as_mut().expect("a changed file is open");
            if app.write() {
                written += 1;
            } else if failed.is_none() {
                failed = app.message.take();
            }
        }
        let app = self.app_mut();
        match failed {
            Some((text, _)) => app.err(text),
            None if quit => self.quit = Some(0),
            None if written == 1 => app.msg("1 file written"),
            None => app.msg(format!("{written} files written")),
        }
    }
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
