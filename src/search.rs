//! Search through all subfolders, on a background thread.
//!
//! Results stream in while the walk runs, so the first matches show up right
//! away. Starting a new search (or closing it) cancels the old walk.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, unbounded};

use crate::filter::Filter;
use crate::fs::{self, Entry};

pub const MAX_RESULTS: usize = 20_000;

/// How results are ordered.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResultSort {
    /// Exact and prefix name matches first, folders before files, shallow
    /// before deep.
    Best,
    Name,
    Kind,
    Modified,
    Size,
}

impl ResultSort {
    pub const ALL: [ResultSort; 5] = [Self::Best, Self::Name, Self::Kind, Self::Modified, Self::Size];
    pub fn label(self) -> &'static str {
        match self {
            Self::Best => "Best match",
            Self::Name => "Name",
            Self::Kind => "Type",
            Self::Modified => "Date",
            Self::Size => "Size",
        }
    }
    pub fn direction(self, ascending: bool) -> &'static str {
        match (self, ascending) {
            (Self::Modified, true) => "oldest first",
            (Self::Modified, false) => "newest first",
            (Self::Size, true) => "smallest first",
            (Self::Size, false) => "largest first",
            (_, true) => "A to Z",
            (_, false) => "Z to A",
        }
    }
    /// The direction a first click gives.
    pub fn natural_ascending(self) -> bool {
        !matches!(self, Self::Modified | Self::Size)
    }
}

/// How results are split into sections.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Grouping {
    None,
    /// Folders, Images, Documents, ...
    Kind,
    /// Today, Yesterday, This week, ...
    Date,
}

impl Grouping {
    pub const ALL: [Grouping; 3] = [Self::None, Self::Kind, Self::Date];
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "No groups",
            Self::Kind => "By type",
            Self::Date => "By date",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::None => Self::Kind,
            Self::Kind => Self::Date,
            Self::Date => Self::None,
        }
    }
}

/// One line of the result list.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Header(String, usize),
    Item(usize),
}

pub struct Search {
    pub root: PathBuf,
    pub query: String,
    /// A fixed list (Recent, Starred) shows this instead of "results for".
    pub title: Option<String>,
    /// Results in the order they were found.
    pub results: Vec<Entry>,
    /// Rank of each result (lower is better), for `ResultSort::Best`.
    ranks: Vec<(u8, bool, usize, usize)>,
    /// What is shown: headers and results, in display order.
    pub rows: Vec<Row>,
    pub sort: ResultSort,
    pub ascending: bool,
    pub group: Grouping,
    /// The search has its own tab (Esc closes the tab).
    pub own_tab: bool,
    words: Vec<String>,
    dirty: bool,
    last_build: Instant,
    /// The user moved the cursor: keep it on the same item as results come in.
    pub moved: bool,
    pub done: bool,
    pub started: Instant,
    pub elapsed: Duration,
    /// Cursor in `rows` (always on an item while there are results).
    pub sel: usize,
    pub scroll_to_sel: bool,
    pub last_offset: f32,
    pub last_view_h: f32,
    scanned: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Vec<Entry>>,
}

impl Search {
    /// Search under `root`.
    pub fn start(ctx: &egui::Context, root: PathBuf, query: String, show_hidden: bool) -> Self {
        Self::start_in(ctx, root.clone(), vec![root], query, show_hidden)
    }

    /// Search everywhere: home first (where most wanted files are), then every
    /// drive. `root` is only the label shown with the results.
    pub fn start_global(ctx: &egui::Context, home: Option<PathBuf>, query: String, show_hidden: bool) -> Self {
        let mut roots: Vec<PathBuf> = home.into_iter().collect();
        roots.extend(global_roots());
        Self::start_in(ctx, fs::root(), roots, query, show_hidden)
    }

    fn start_in(
        ctx: &egui::Context,
        root: PathBuf,
        roots: Vec<PathBuf>,
        query: String,
        show_hidden: bool,
    ) -> Self {
        let (tx, rx) = unbounded::<Vec<Entry>>();
        let cancel = Arc::new(AtomicBool::new(false));
        let scanned = Arc::new(AtomicUsize::new(0));
        let filter = Filter::parse(&query);
        let words = filter.words();
        {
            let (cancel, scanned, ctx) = (cancel.clone(), scanned.clone(), ctx.clone());
            std::thread::Builder::new()
                .name("search".to_owned())
                .spawn(move || walk(&roots, &filter, show_hidden, &cancel, &scanned, &tx, &ctx))
                .expect("spawn search thread");
        }
        Self {
            root,
            query,
            title: None,
            results: Vec::new(),
            ranks: Vec::new(),
            rows: Vec::new(),
            sort: ResultSort::Best,
            ascending: true,
            group: Grouping::None,
            own_tab: false,
            words,
            dirty: false,
            last_build: Instant::now(),
            moved: false,
            done: false,
            started: Instant::now(),
            elapsed: Duration::ZERO,
            sel: 0,
            scroll_to_sel: true,
            last_offset: 0.0,
            last_view_h: 400.0,
            scanned,
            cancel,
            rx,
        }
    }

    /// A ready-made list (Recent, Starred). Best match keeps the given order.
    pub fn fixed(title: &str, entries: Vec<Entry>, group: Grouping) -> Self {
        let (_tx, rx) = unbounded::<Vec<Entry>>();
        let n = entries.len();
        let mut s = Self {
            root: fs::root(),
            query: String::new(),
            title: Some(title.to_owned()),
            results: entries,
            ranks: (0..n).map(|k| (0, false, k, 0)).collect(),
            rows: Vec::new(),
            sort: ResultSort::Best,
            ascending: true,
            group,
            own_tab: false,
            words: Vec::new(),
            dirty: true,
            last_build: Instant::now(),
            moved: false,
            done: true,
            started: Instant::now(),
            elapsed: Duration::ZERO,
            sel: 0,
            scroll_to_sel: true,
            last_offset: 0.0,
            last_view_h: 400.0,
            scanned: Arc::new(AtomicUsize::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            rx,
        };
        s.rebuild();
        s
    }

    /// Pull in new results and keep the list ordered. Call once per frame.
    pub fn poll(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(batch) => {
                    for e in &batch {
                        let r = rank(&self.words, e, &self.root);
                        self.ranks.push(r);
                    }
                    self.results.extend(batch);
                    self.dirty = true;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    if !self.done {
                        self.done = true;
                        self.elapsed = self.started.elapsed();
                        self.dirty = true;
                    }
                    break;
                }
            }
        }
        // Re-sorting a big list every frame is wasted work while it grows.
        let wait = if self.results.len() > 2000 { 250 } else { 60 };
        if self.dirty && (self.done || self.rows.is_empty() || self.last_build.elapsed() >= Duration::from_millis(wait)) {
            self.rebuild();
        }
    }

    /// Change the order or grouping; the cursor stays on its item.
    pub fn set_order(&mut self, sort: ResultSort, ascending: bool, group: Grouping) {
        self.sort = sort;
        self.ascending = ascending;
        self.group = group;
        self.rebuild();
    }

    /// Choose a sort the way a column title does: again flips the direction.
    pub fn toggle_sort(&mut self, sort: ResultSort) {
        let asc = if self.sort == sort && sort != ResultSort::Best {
            !self.ascending
        } else {
            sort.natural_ascending()
        };
        self.set_order(sort, asc, self.group);
    }

    pub fn rebuild(&mut self) {
        self.dirty = false;
        self.last_build = Instant::now();
        let keep = self.selected().map(|e| e.path.clone());
        let mut idx: Vec<usize> = (0..self.results.len()).collect();
        let (res, ranks) = (&self.results, &self.ranks);
        let by_name = |a: usize, b: usize| fs::natural_cmp(&res[a].name_lower, &res[b].name_lower);
        idx.sort_by(|&a, &b| {
            use std::cmp::Ordering;
            let o = match self.sort {
                ResultSort::Best => ranks[a].cmp(&ranks[b]),
                ResultSort::Name => by_name(a, b),
                ResultSort::Kind => res[b].is_dir.cmp(&res[a].is_dir).then_with(|| {
                    fs::kind_label(&res[a]).cmp(&fs::kind_label(&res[b]))
                }),
                ResultSort::Modified => res[a].modified.cmp(&res[b].modified),
                ResultSort::Size => res[a].size.cmp(&res[b].size),
            };
            let o = if self.ascending || self.sort == ResultSort::Best { o } else { o.reverse() };
            if o != Ordering::Equal { o } else { ranks[a].cmp(&ranks[b]).then_with(|| by_name(a, b)) }
        });
        let mut rows = Vec::with_capacity(idx.len() + 8);
        match self.group {
            Grouping::None => rows.extend(idx.into_iter().map(Row::Item)),
            g => {
                let now = std::time::SystemTime::now();
                let key = |e: &Entry| match g {
                    Grouping::Kind => kind_group(e),
                    _ => date_group(e.modified, now),
                };
                // Sections in a fixed order; items keep the chosen sort inside.
                let mut sections: Vec<(u8, &'static str, Vec<usize>)> = Vec::new();
                for k in idx {
                    let (order, label) = key(&self.results[k]);
                    match sections.iter_mut().find(|s| s.0 == order) {
                        Some(s) => s.2.push(k),
                        None => sections.push((order, label, vec![k])),
                    }
                }
                sections.sort_by_key(|s| s.0);
                for (_, label, items) in sections {
                    rows.push(Row::Header(label.to_owned(), items.len()));
                    rows.extend(items.into_iter().map(Row::Item));
                }
            }
        }
        self.rows = rows;
        let found = keep
            .filter(|_| self.moved)
            .and_then(|p| self.rows.iter().position(|r| matches!(r, Row::Item(k) if self.results[*k].path == p)));
        self.sel = match found {
            Some(pos) => pos,
            None => self.first_item(),
        };
        self.scroll_to_sel = true;
    }

    fn first_item(&self) -> usize {
        self.rows.iter().position(|r| matches!(r, Row::Item(_))).unwrap_or(0)
    }

    /// The result on display row `row`.
    pub fn entry_at(&self, row: usize) -> Option<&Entry> {
        match self.rows.get(row)? {
            Row::Item(k) => self.results.get(*k),
            Row::Header(..) => None,
        }
    }

    /// Move the cursor by `step` items (headers are skipped).
    pub fn step(&mut self, step: isize) {
        let items: Vec<usize> = (0..self.rows.len())
            .filter(|&r| matches!(self.rows[r], Row::Item(_)))
            .collect();
        if items.is_empty() {
            return;
        }
        let cur = items.iter().position(|&r| r >= self.sel).unwrap_or(0) as isize;
        let next = cur.saturating_add(step).clamp(0, items.len() as isize - 1);
        self.sel = items[next as usize];
        self.moved = true;
        self.scroll_to_sel = true;
    }

    /// Whether this searches everywhere rather than one folder.
    pub fn is_global(&self) -> bool {
        fs::is_root(&self.root) && self.title.is_none()
    }

    pub fn scanned(&self) -> usize {
        self.scanned.load(Ordering::Relaxed)
    }

    pub fn selected(&self) -> Option<&Entry> {
        self.entry_at(self.sel)
    }

    /// Number of results (not counting headers).
    pub fn count(&self) -> usize {
        self.results.len()
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Every drive on Windows; `/` elsewhere.
fn global_roots() -> Vec<PathBuf> {
    if cfg!(windows) {
        fs::list_dir(&fs::root())
            .map(|v| v.into_iter().map(|e| e.path).collect())
            .unwrap_or_default()
    } else {
        vec![PathBuf::from("/")]
    }
}

/// Folders a whole-disk search never enters: virtual file systems and
/// places full of system files nobody searches for.
fn skip_dir(p: &Path) -> bool {
    if cfg!(windows) {
        let s = p.to_string_lossy().to_lowercase();
        s.ends_with(r":\$recycle.bin") || s.ends_with(r":\system volume information")
    } else {
        ["/proc", "/sys", "/dev", "/run", "/tmp", "/var/lib", "/snap"]
            .iter()
            .any(|x| p == Path::new(x))
    }
}

fn walk(
    roots: &[PathBuf],
    filter: &Filter,
    show_hidden: bool,
    cancel: &AtomicBool,
    scanned: &AtomicUsize,
    tx: &crossbeam_channel::Sender<Vec<Entry>>,
    ctx: &egui::Context,
) {
    let mut batch = Vec::new();
    let mut last_send = Instant::now();
    let mut found = 0usize;
    // One breadth-first walk over every root together (home first), so a
    // folder two levels under C:\ shows up long before the deep corners of
    // the home folder are done. A root met inside another root is not walked twice.
    let mut queue: VecDeque<PathBuf> = roots.iter().cloned().collect();
    while let Some(dir) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(entries) = fs::list_dir(&dir) else {
            continue;
        };
        scanned.fetch_add(entries.len(), Ordering::Relaxed);
        for e in entries {
            if e.hidden && !show_hidden {
                continue;
            }
            if e.is_dir
                && !is_link(&e.path)
                && !(roots.len() > 1 && (skip_dir(&e.path) || roots.contains(&e.path)))
            {
                queue.push_back(e.path.clone());
            }
            if filter.matches(&e) {
                batch.push(e);
                found += 1;
            }
        }
        if !batch.is_empty() && last_send.elapsed() > Duration::from_millis(60) {
            if tx.send(std::mem::take(&mut batch)).is_err() {
                return;
            }
            ctx.request_repaint();
            last_send = Instant::now();
        }
        if found >= MAX_RESULTS {
            break;
        }
    }
    if !batch.is_empty() {
        let _ = tx.send(batch);
    }
    ctx.request_repaint();
}

/// Don't follow symlinks / junctions (they can loop).
fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// How well a name matches (lower is better): exact name, exact name without
/// the extension, starts with the query, a word in the name starts with it,
/// contains it. Then folders before files, shallow before deep, short before long.
pub fn rank(words: &[String], e: &Entry, root: &Path) -> (u8, bool, usize, usize) {
    let name = e.name_lower.as_str();
    let stem = match name.rfind('.') {
        Some(i) if i > 0 && !e.is_dir => &name[..i],
        _ => name,
    };
    let tier = if words.is_empty() {
        0
    } else {
        let q = words.join(" ");
        let first = &words[0];
        let word_start = |w: &str| {
            name.match_indices(w).any(|(i, _)| {
                i == 0 || !name[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric())
            })
        };
        if name == q {
            0
        } else if stem == q {
            1
        } else if name.starts_with(&q) {
            2
        } else if name.starts_with(first.as_str()) {
            3
        } else if words.iter().all(|w| word_start(w)) {
            4
        } else {
            5
        }
    };
    let depth = e
        .path
        .strip_prefix(root)
        .map(|p| p.components().count())
        .unwrap_or_else(|_| e.path.components().count());
    (tier, !e.is_dir, depth, name.chars().count())
}

fn kind_group(e: &Entry) -> (u8, &'static str) {
    if e.is_dir {
        return (0, "Folders");
    }
    let ext = match e.name_lower.rfind('.') {
        Some(i) => &e.name_lower[i + 1..],
        None => "",
    };
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "tif" | "tiff" | "heic" | "raw" | "cr2" | "nef" => (1, "Images"),
        "pdf" | "doc" | "docx" | "odt" | "rtf" | "txt" | "md" | "xls" | "xlsx" | "ods" | "csv" | "ppt" | "pptx" | "odp" | "epub" => (2, "Documents"),
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus" | "wma" => (3, "Music and audio"),
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" | "m4v" => (4, "Videos"),
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "iso" => (5, "Archives"),
        "exe" | "msi" | "bat" | "cmd" | "ps1" | "com" | "lnk" | "appimage" | "sh" | "rpm" | "deb" => (6, "Programs"),
        "rs" | "c" | "cpp" | "h" | "hpp" | "py" | "js" | "ts" | "json" | "toml" | "yaml" | "yml" | "html" | "css" | "cs" | "java" | "go" | "xml" => (7, "Code"),
        _ => (8, "Other files"),
    }
}

fn date_group(t: Option<std::time::SystemTime>, now: std::time::SystemTime) -> (u8, &'static str) {
    let Some(t) = t else { return (6, "No date") };
    let age = now.duration_since(t).map(|d| d.as_secs()).unwrap_or(0);
    // Calendar days in local time.
    let offset = jiff::tz::TimeZone::system().to_offset(jiff::Timestamp::now()).seconds() as i64;
    let day = |s: std::time::SystemTime| {
        s.duration_since(std::time::UNIX_EPOCH).map(|d| (d.as_secs() as i64 + offset).div_euclid(86_400)).unwrap_or(0)
    };
    match day(now) - day(t) {
        d if d <= 0 => (0, "Today"),
        1 => (1, "Yesterday"),
        _ if age < 7 * 86_400 => (2, "Earlier this week"),
        _ if age < 31 * 86_400 => (3, "Earlier this month"),
        _ if age < 365 * 86_400 => (4, "This year"),
        _ => (5, "Older"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, is_dir: bool) -> Entry {
        let p = PathBuf::from(path);
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        Entry {
            name_lower: name.to_lowercase(),
            name,
            path: p,
            is_dir,
            ..Entry::default()
        }
    }

    #[test]
    fn ranking_puts_the_named_folder_first() {
        let words = vec!["tomma".to_owned()];
        let root = Path::new("/");
        let mut v = vec![
            entry("/Users/x/Documents/notes about tommaso.txt", false),
            entry("/Users/x/tommaso-cv.pdf", false),
            entry("/Users/x/a/b/c/tomma", true),
            entry("/data/tomma", true),
            entry("/data/tomma.txt", false),
            entry("/data/old/atommaxyz", true),
        ];
        v.sort_by_key(|e| rank(&words, e, root));
        let names: Vec<_> = v.iter().map(|e| e.path.display().to_string()).collect();
        assert_eq!(names[0], "/data/tomma");
        assert_eq!(names[1], "/Users/x/a/b/c/tomma");
        assert_eq!(names[2], "/data/tomma.txt");
        assert_eq!(names[3], "/Users/x/tommaso-cv.pdf");
        assert_eq!(names.last().unwrap(), "/data/old/atommaxyz");
    }
}
