//! Search through all subfolders, on a background thread.
//!
//! Drives with a list of names (see `index`) are answered from it, then checked
//! for changes; other places are read from the disk. Results stream in all the
//! while. Starting a new search (or closing it) cancels the old one.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::app::Click;
use crate::gap::Gap;
use crossbeam_channel::{Receiver, Sender, unbounded};

use crate::filter::Filter;
use crate::fs::{self, Entry};
use crate::cleanup::Clock;
use crate::index::{self, At, DIR, Far, HIDDEN, Index, Live, Lost, Reading, Scan, Skip, Slot};

pub const MAX_RESULTS: usize = 20_000;

/// How results are ordered.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResultSort {
    /// Exact and prefix name matches first, folders before files, shallow
    /// before deep.
    Best,
    Name,
    /// The folder it is in.
    Folder,
    Kind,
    Modified,
    Size,
}

impl ResultSort {
    pub const ALL: [ResultSort; 6] = [Self::Best, Self::Name, Self::Folder, Self::Kind, Self::Modified, Self::Size];
    pub fn label(self) -> &'static str {
        match self {
            Self::Best => tr!("Best match"),
            Self::Name => tr!("Name"),
            Self::Folder => tr!("Folder"),
            Self::Kind => tr!("Type"),
            Self::Modified => tr!("Date"),
            Self::Size => tr!("Size"),
        }
    }
    pub fn direction(self, ascending: bool) -> &'static str {
        match (self, ascending) {
            (Self::Modified, true) => tr!("oldest first"),
            (Self::Modified, false) => tr!("newest first"),
            (Self::Size, true) => tr!("smallest first"),
            (Self::Size, false) => tr!("largest first"),
            (_, true) => tr!("A to Z"),
            (_, false) => tr!("Z to A"),
        }
    }
    /// The direction a first click gives.
    pub fn natural_ascending(self) -> bool {
        !matches!(self, Self::Modified | Self::Size)
    }
}

/// An order with up to `LEVELS` levels: what to sort by, and whether ascending.
pub type Levels = Vec<(ResultSort, bool)>;
pub const LEVELS: usize = 3;

/// Sort by `by` first, as a click on a column title does: the first level gives
/// way, the others stay. Once more the same turns it around. Many files share a
/// type, so by type the order there was goes on within each one.
pub fn sort_first(l: &mut Levels, by: ResultSort) {
    match l.first_mut() {
        Some(x) if x.0 == by => x.1 = by == ResultSort::Best || !x.1,
        _ => {
            let goes_on = by == ResultSort::Kind && l.first().is_some_and(|x| !matches!(x.0, ResultSort::Best | ResultSort::Name));
            if !goes_on {
                l.drain(..l.len().min(1));
            }
            l.retain(|x| x.0 != by);
            l.insert(0, (by, by.natural_ascending()));
            l.truncate(LEVELS);
        }
    }
    if by == ResultSort::Best {
        // It leaves nothing to the levels after it.
        l.truncate(1);
    }
}

/// Add a level after the others, or turn around the one there is (Shift+click).
pub fn sort_then(l: &mut Levels, by: ResultSort) {
    if by == ResultSort::Best || l.first().is_none_or(|x| x.0 == ResultSort::Best) {
        return sort_first(l, by);
    }
    match l.iter_mut().find(|x| x.0 == by) {
        Some(x) => x.1 = !x.1,
        None => {
            l.truncate(LEVELS - 1);
            l.push((by, by.natural_ascending()));
        }
    }
}

/// What ties on the day and all other `levels` goes by the time of day.
pub fn by_time(levels: &[(ResultSort, bool)], x: Option<SystemTime>, y: Option<SystemTime>) -> Ordering {
    match levels.iter().find(|l| l.0 == ResultSort::Modified) {
        Some((_, true)) => x.cmp(&y),
        Some(_) => y.cmp(&x),
        None => Ordering::Equal,
    }
}

/// `idx` put in the order of `levels`. What ties, and `Best`, goes by `best`.
pub fn sort_entries(all: &[Entry], idx: &mut [usize], levels: &[(ResultSort, bool)], best: impl Fn(usize, usize) -> Ordering) {
    let day = crate::app::day_of();
    idx.sort_by(|&a, &b| {
        let (x, y) = (&all[a], &all[b]);
        for (n, (by, up)) in levels.iter().enumerate() {
            let o = match by {
                ResultSort::Best => return best(a, b),
                ResultSort::Name => fs::natural_cmp(&x.name_lower, &y.name_lower),
                ResultSort::Folder => fs::by_folder(&x.path, &y.path),
                ResultSort::Kind => y.is_dir.cmp(&x.is_dir).then_with(|| fs::kind_label(x).cmp(&fs::kind_label(y))),
                // By the day if more follows, or that would never have a say.
                ResultSort::Modified if n + 1 < levels.len() => day(x.modified).cmp(&day(y.modified)),
                ResultSort::Modified => x.modified.cmp(&y.modified),
                ResultSort::Size => x.size.cmp(&y.size),
            };
            if o.is_ne() {
                return if *up { o } else { o.reverse() };
            }
        }
        by_time(levels, x.modified, y.modified).then_with(|| best(a, b))
    });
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
            Self::None => tr!("No groups"),
            Self::Kind => tr!("By type"),
            Self::Date => tr!("By date"),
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
    /// Each search keeps its own place in the list, also with several in tabs.
    pub id: u64,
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
    pub sort: Levels,
    /// A fixed list shows only what passes this filter.
    narrow: String,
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
    /// Results selected together (indices into `results`); empty when only
    /// the one under the cursor is.
    marked: HashSet<usize>,
    /// Where a Shift selection starts (index into `results`).
    anchor: Option<usize>,
    /// After a delete: nothing is selected, `sel` only keeps the place.
    gap: Option<Gap>,
    pub scroll_to_sel: bool,
    /// Open the sort menu in the next frame.
    pub open_sort: bool,
    pub last_offset: f32,
    pub last_view_h: f32,
    pub last_view_w: f32,
    scanned: Arc<AtomicUsize>,
    reading: Arc<Reading>,
    clock: Clock,
    /// The drive the clock is for.
    clock_for: Option<(PathBuf, Instant)>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Vec<Entry>>,
}

fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Search {
    /// Search under `root`.
    pub fn start(ctx: &egui::Context, root: PathBuf, query: String, show_hidden: bool) -> Self {
        Self::start_in(ctx, Some(root), None, query, show_hidden)
    }

    /// Search everywhere; what is in `home` comes first among equal matches.
    pub fn start_global(ctx: &egui::Context, home: Option<PathBuf>, query: String, show_hidden: bool) -> Self {
        Self::start_in(ctx, None, home, query, show_hidden)
    }

    fn start_in(ctx: &egui::Context, root: Option<PathBuf>, home: Option<PathBuf>, query: String, show_hidden: bool) -> Self {
        let (tx, rx) = unbounded::<Vec<Entry>>();
        let cancel = Arc::new(AtomicBool::new(false));
        let scanned = Arc::new(AtomicUsize::new(0));
        let reading = Arc::new(Reading::default());
        let filter = Filter::parse(&query);
        let words = filter.words();
        let job = Job {
            root: root.clone(),
            home,
            filter,
            words: words.clone(),
            show_hidden,
            started: SystemTime::now(),
            reading: reading.clone(),
            far: index::far(),
            cancel: cancel.clone(),
            scanned: scanned.clone(),
            tx,
            ctx: ctx.clone(),
            found: AtomicUsize::new(0),
            sent: Mutex::default(),
        };
        std::thread::Builder::new()
            .name("search".to_owned())
            .spawn(move || job.run(&index::slots()))
            .expect("spawn search thread");
        let root = root.unwrap_or_else(fs::root);
        Self {
            id: next_id(),
            root,
            query,
            title: None,
            results: Vec::new(),
            ranks: Vec::new(),
            rows: Vec::new(),
            sort: vec![(ResultSort::Best, true)],
            narrow: String::new(),
            group: Grouping::None,
            own_tab: false,
            words,
            dirty: false,
            last_build: Instant::now(),
            moved: false,
            gap: None,
            done: false,
            started: Instant::now(),
            elapsed: Duration::ZERO,
            sel: 0,
            marked: HashSet::new(),
            anchor: None,
            scroll_to_sel: true,
            open_sort: false,
            last_offset: 0.0,
            last_view_h: 400.0,
            last_view_w: 0.0,
            scanned,
            reading,
            clock: Clock::default(),
            clock_for: None,
            cancel,
            rx,
        }
    }

    /// A ready-made list (Recent, Starred). Best match keeps the given order.
    pub fn fixed(title: &str, entries: Vec<Entry>, group: Grouping) -> Self {
        let (_tx, rx) = unbounded::<Vec<Entry>>();
        let n = entries.len();
        let mut s = Self {
            id: next_id(),
            root: fs::root(),
            query: String::new(),
            title: Some(title.to_owned()),
            results: entries,
            ranks: (0..n).map(|k| (0, false, k, 0)).collect(),
            rows: Vec::new(),
            sort: vec![(ResultSort::Best, true)],
            narrow: String::new(),
            group,
            own_tab: false,
            words: Vec::new(),
            dirty: true,
            last_build: Instant::now(),
            moved: false,
            gap: None,
            done: true,
            started: Instant::now(),
            elapsed: Duration::ZERO,
            sel: 0,
            marked: HashSet::new(),
            anchor: None,
            scroll_to_sel: true,
            open_sort: false,
            last_offset: 0.0,
            last_view_h: 400.0,
            last_view_w: 0.0,
            scanned: Arc::new(AtomicUsize::new(0)),
            reading: Arc::default(),
            clock: Clock::default(),
            clock_for: None,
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
    pub fn set_order(&mut self, sort: Levels, group: Grouping) {
        self.sort = sort;
        self.group = group;
        self.rebuild();
    }

    /// Choose a sort the way a column title does: again flips the direction,
    /// `then` (Shift) adds a level.
    pub fn sort_by(&mut self, by: ResultSort, then: bool) {
        if then { sort_then(&mut self.sort, by) } else { sort_first(&mut self.sort, by) }
        self.rebuild();
    }

    /// Show only what passes the filter `query` (for a fixed list).
    pub fn narrow(&mut self, query: &str) {
        let query = query.trim().to_lowercase();
        if query != self.narrow {
            self.narrow = query;
            self.rebuild();
            // Nothing that can't be seen stays selected.
            let shown: HashSet<usize> = self.shown().collect();
            self.marked.retain(|k| shown.contains(k));
            self.anchor = self.anchor.filter(|k| shown.contains(k));
            self.collapse_single_mark();
        }
    }

    pub fn rebuild(&mut self) {
        self.dirty = false;
        self.last_build = Instant::now();
        let keep = self.entry_at(self.sel).map(|e| e.path.clone());
        let narrow = crate::filter::Filter::parse(&self.narrow);
        let (res, ranks) = (&self.results, &self.ranks);
        let mut idx: Vec<usize> = (0..res.len()).filter(|&k| narrow.is_empty() || narrow.matches_path(&res[k])).collect();
        sort_entries(res, &mut idx, &self.sort, |a, b| {
            ranks[a].cmp(&ranks[b]).then_with(|| fs::natural_cmp(&res[a].name_lower, &res[b].name_lower))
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

    pub fn is_narrowed(&self) -> bool {
        !self.narrow.is_empty()
    }

    /// The results that are shown, in display order.
    fn shown(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows.iter().filter_map(|r| match r {
            Row::Item(k) => Some(*k),
            Row::Header(..) => None,
        })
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
        let find = |p: &Path| items.iter().position(|&r| self.entry_at(r).is_some_and(|e| e.path == p));
        let next = self.gap.as_ref().and_then(|g| g.step(step, items.len(), find)).unwrap_or_else(|| {
            let cur = items.iter().position(|&r| r >= self.sel).unwrap_or(0) as isize;
            cur.saturating_add(step).clamp(0, items.len() as isize - 1) as usize
        });
        self.pick(items[next]);
        self.scroll_to_sel = true;
    }

    /// Move the cursor by `step` items and select everything from where the
    /// selection started up to it (Shift+arrows).
    pub fn step_range(&mut self, step: isize) {
        let (marked, anchor) = (std::mem::take(&mut self.marked), self.anchor);
        let from = self.item_at(self.sel).filter(|_| self.gap.is_none());
        self.step(step);
        self.marked = marked;
        self.anchor = anchor.or(from).or(self.item_at(self.sel));
        self.range_to(self.sel);
    }

    /// Move the cursor without touching what is selected (selection mode).
    pub fn step_cursor(&mut self, step: isize) {
        let (marked, anchor) = (std::mem::take(&mut self.marked), self.anchor);
        self.step(step);
        self.marked = marked;
        self.anchor = anchor;
    }

    fn item_at(&self, row: usize) -> Option<usize> {
        match self.rows.get(row)? {
            Row::Item(k) => Some(*k),
            Row::Header(..) => None,
        }
    }

    pub fn click(&mut self, row: usize, how: Click) {
        match how {
            Click::Only => self.pick(row),
            Click::Toggle => self.toggle_mark(row),
            Click::Range => self.range_to(row),
        }
    }

    /// A plain click: only the result on `row` is selected.
    pub fn pick(&mut self, row: usize) {
        self.sel = row;
        self.moved = true;
        self.gap = None;
        self.marked.clear();
        self.anchor = self.item_at(row);
    }

    /// Ctrl+click: add the result on `row` to the selection or take it out.
    pub fn toggle_mark(&mut self, row: usize) {
        let Some(k) = self.item_at(row) else { return };
        // The first result is under the cursor before anything was picked;
        // it only counts once the user has moved there.
        if self.marked.is_empty() && self.moved && self.gap.is_none() {
            self.marked.extend(self.item_at(self.sel));
        }
        if !self.marked.remove(&k) {
            self.marked.insert(k);
        }
        self.sel = row;
        self.moved = true;
        self.gap = None;
        self.anchor = Some(k);
        self.collapse_single_mark();
    }

    /// Shift+click: select from where the selection started up to `row`.
    pub fn range_to(&mut self, row: usize) {
        if self.item_at(row).is_none() {
            return;
        }
        let from = self
            .anchor
            .and_then(|a| self.rows.iter().position(|r| matches!(r, Row::Item(k) if *k == a)))
            .unwrap_or(if self.gap.is_some() { row } else { self.sel });
        self.gap = None;
        self.anchor = self.item_at(from);
        self.marked = (from.min(row)..=from.max(row)).filter_map(|r| self.item_at(r)).collect();
        self.sel = row;
        self.moved = true;
        self.collapse_single_mark();
    }

    /// A click on blank space: nothing is selected, and the arrow keys go on
    /// from the spot.
    pub fn clear_selection(&mut self) {
        let Some(at) = self.selected().map(|e| e.path.clone()) else { return };
        self.gap = Some(Gap::at(at));
        self.marked.clear();
        self.anchor = None;
        self.moved = true;
    }

    pub fn select_all(&mut self) {
        self.gap = None;
        self.marked = self.shown().collect();
        self.moved = true;
        self.collapse_single_mark();
    }

    /// Select the results `keep` says yes to, on top of the selection if `add`.
    /// Returns how many fit.
    pub fn select_where(&mut self, add: bool, keep: impl Fn(&Entry) -> bool) -> usize {
        let hits: Vec<usize> = self.shown().filter(|&k| keep(&self.results[k])).collect();
        if hits.is_empty() {
            return 0;
        }
        if !add {
            self.marked.clear();
        } else if self.marked.is_empty() && self.moved && self.gap.is_none() {
            self.marked.extend(self.item_at(self.sel));
        }
        self.gap = None;
        self.marked.extend(&hits);
        self.moved = true;
        self.collapse_single_mark();
        hits.len()
    }

    pub fn invert_selection(&mut self) {
        if self.marked.is_empty() && self.gap.is_none() {
            self.marked.extend(self.item_at(self.sel));
        }
        self.gap = None;
        self.marked = self.shown().filter(|k| !self.marked.contains(k)).collect();
        self.moved = true;
        self.collapse_single_mark();
    }

    /// One selected result is just the one under the cursor.
    fn collapse_single_mark(&mut self) {
        if self.marked.len() > 1 {
            return;
        }
        if let Some(k) = self.marked.drain().next() {
            if let Some(row) = self.rows.iter().position(|r| matches!(r, Row::Item(i) if *i == k)) {
                self.sel = row;
            }
        }
    }

    /// Whether result `k` is one of several selected ones.
    pub fn is_marked(&self, k: usize) -> bool {
        self.marked.contains(&k)
    }

    /// How many results are selected together (0: only the one under the cursor).
    pub fn marked_count(&self) -> usize {
        self.marked.len()
    }

    /// Files among the results selected together, and their size.
    pub fn marked_files(&self) -> (usize, u64) {
        self.marked
            .iter()
            .filter_map(|&k| self.results.get(k))
            .filter(|e| !e.is_dir)
            .fold((0, 0), |(n, bytes), e| (n + 1, bytes + e.size))
    }

    /// Everything selected, in the order shown.
    pub fn selection(&self) -> Vec<&Entry> {
        if self.marked.is_empty() {
            return self.selected().into_iter().collect();
        }
        self.rows
            .iter()
            .filter_map(|r| match r {
                Row::Item(k) if self.marked.contains(k) => self.results.get(*k),
                _ => None,
            })
            .collect()
    }

    /// Items were moved, renamed (to the path given) or deleted (None):
    /// bring the results up to date, with those inside such folders.
    pub fn update_paths(&mut self, changes: &HashMap<PathBuf, Option<PathBuf>>) {
        if changes.is_empty() {
            return;
        }
        let root_known = !self.root.as_os_str().is_empty();
        let mut kept = vec![None; self.results.len()];
        let mut results = Vec::with_capacity(self.results.len());
        let mut ranks = Vec::with_capacity(self.ranks.len());
        let mut changed = false;
        for (k, mut e) in std::mem::take(&mut self.results).into_iter().enumerate() {
            let hit = e.path.ancestors().find_map(|a| changes.get(a).map(|to| (a.to_path_buf(), to)));
            if let Some((from, to)) = hit {
                changed = true;
                let new = to.as_ref().map(|to| match e.path.strip_prefix(&from) {
                    Ok(rest) if !rest.as_os_str().is_empty() => to.join(rest),
                    _ => to.clone(),
                });
                match new.filter(|p| !root_known || p.starts_with(&self.root)).and_then(|p| fs::entry_of(&p)) {
                    Some(new) => e = new,
                    None => continue,
                }
            }
            kept[k] = Some(results.len());
            results.push(e);
            ranks.push(self.ranks[k]);
        }
        // The cursor goes to the nearest result that is still there.
        let cursor = (self.sel..self.rows.len())
            .chain((0..self.sel.min(self.rows.len())).rev())
            .find_map(|r| self.item_at(r).and_then(|k| kept[k]));
        self.results = results;
        self.ranks = ranks;
        if !changed {
            return;
        }
        self.marked = self.marked.iter().filter_map(|&k| kept[k]).collect();
        self.anchor = self.anchor.and_then(|k| kept[k]);
        // `rebuild` keeps the cursor on the item it is on now.
        self.rows = cursor.map(Row::Item).into_iter().collect();
        self.sel = 0;
        self.rebuild();
        self.collapse_single_mark();
    }

    /// Whether this searches everywhere rather than one folder.
    pub fn is_global(&self) -> bool {
        fs::is_root(&self.root) && self.title.is_none()
    }

    pub fn scanned(&self) -> usize {
        self.scanned.load(Relaxed)
    }

    /// How far the reading of folders is, and the seconds left where that can
    /// be told: only when it is known how many there are.
    pub fn progress(&mut self) -> Option<(At, Option<f64>)> {
        let at = self.reading.get().filter(|_| !self.done)?;
        let key = (at.root.clone(), at.started);
        if self.clock_for.as_ref() != Some(&key) {
            self.clock = Clock::default();
            self.clock_for = Some(key);
        }
        let spent = at.started.elapsed().as_secs_f64();
        let left = (at.sure && at.done >= 20 && spent > 2.0)
            .then(|| spent / at.done as f64 * at.total.saturating_sub(at.done) as f64)
            .map(|raw| self.clock.calm(raw, spent, Instant::now()));
        Some((at, left))
    }

    /// The result under the cursor. None right after a delete.
    pub fn selected(&self) -> Option<&Entry> {
        self.entry_at(self.cursor()?)
    }

    /// The row the cursor is on. None right after a delete.
    pub fn cursor(&self) -> Option<usize> {
        self.gap.is_none().then_some(self.sel)
    }

    /// These items are being deleted: when one of them (or something inside)
    /// is selected, nothing is any more, and the arrow keys go on from there.
    pub fn deselect_deleted(&mut self, gone: impl Fn(&Path) -> bool) {
        if !self.selection().iter().any(|e| gone(&e.path)) {
            return;
        }
        let shown = (0..self.rows.len()).filter_map(|r| self.entry_at(r)).map(|e| e.path.as_path());
        let Some(gap) = Gap::around(shown, gone) else { return };
        if let Some(row) = gap
            .neighbor()
            .and_then(|p| (0..self.rows.len()).find(|&r| self.entry_at(r).is_some_and(|e| e.path == p)))
        {
            self.sel = row;
        }
        self.moved = true;
        self.marked.clear();
        self.anchor = None;
        self.gap = Some(gap);
    }

    /// Number of results (not counting headers, nor what a filter hides).
    pub fn count(&self) -> usize {
        if self.narrow.is_empty() { self.results.len() } else { self.shown().count() }
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

/// One search: where it looks, what it wants and where the results go.
struct Job {
    /// None: everywhere.
    root: Option<PathBuf>,
    home: Option<PathBuf>,
    filter: Filter,
    words: Vec<String>,
    show_hidden: bool,
    started: SystemTime,
    reading: Arc<Reading>,
    far: Arc<Far>,
    cancel: Arc<AtomicBool>,
    scanned: Arc<AtomicUsize>,
    tx: Sender<Vec<Entry>>,
    ctx: egui::Context,
    found: AtomicUsize,
    /// Hashes of the paths already sent, for when a list is read twice.
    sent: Mutex<HashSet<u64>>,
}

/// An item that fits by name, before its details are read.
struct Candidate {
    path: PathBuf,
    name: String,
    hidden: bool,
}

/// A name's verdict: does it fit as a file, as a folder, and how well as each.
const FILE_OK: u8 = 1;
const DIR_OK: u8 = 2;

impl Job {
    fn run(&self, slots: &[Arc<Slot>]) {
        match &self.root {
            Some(root) => self.one_folder(root, slots),
            None => self.everywhere(slots),
        }
        self.ctx.request_repaint();
    }

    fn over(&self) -> bool {
        self.cancel.load(Relaxed) || self.found.load(Relaxed) >= MAX_RESULTS
    }

    fn one_folder(&self, root: &Path, slots: &[Arc<Slot>]) {
        if self.far.has(root) {
            let mut todo = vec![root.to_path_buf()];
            while let Some(p) = todo.pop() {
                todo.extend(self.known_far(&p).map(|k| self.read_far(&p, k, (1, 1))).unwrap_or_default());
            }
            return;
        }
        let slot = slots.iter().filter(|s| root.starts_with(&s.root)).max_by_key(|s| s.root.as_os_str().len());
        let left_out = slot.and_then(|slot| self.from_list(slot, root));
        // Not in a list (yet): read the folder itself, or what the list lacks.
        for p in left_out.unwrap_or_else(|| vec![root.to_path_buf()]) {
            self.live(p, &Skip::default(), (1, 1));
        }
    }

    /// What the list of a place on a network drive has already.
    fn known_far(&self, root: &Path) -> Option<(Arc<Slot>, Scan)> {
        // An answer for each result would take forever if it is not there.
        if self.over() || index::gone_away(root) {
            return None;
        }
        let slot = self.far.slot(root);
        let live = slot.current()?;
        let under = live.index.read().unwrap().find(root)?;
        let mut scan = Scan::new(live, under);
        self.pump(&mut scan);
        Some((slot, scan))
    }

    /// Read all of it again, and add what the list didn't have. Returns the
    /// folders in reach that were left out.
    fn read_far(&self, root: &Path, (slot, mut scan): (Arc<Slot>, Scan), nth: (usize, usize)) -> Vec<PathBuf> {
        if self.over() {
            return Vec::new();
        }
        self.reading.begin(root, nth, true);
        let (stop, done) = (AtomicBool::new(false), AtomicBool::new(false));
        std::thread::scope(|s| {
            let live = scan.live.clone();
            let (slot, stop, done) = (&slot, &stop, &done);
            s.spawn(move || {
                slot.reread(&live, root, self.show_hidden, self.started, stop, &self.reading);
                done.store(true, Release);
            });
            loop {
                let over = done.load(Acquire);
                self.pump(&mut scan);
                if over || self.over() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            stop.store(true, Relaxed);
        });
        self.reading.end();
        self.far.tidy(&slot);
        slot.save_if_due();
        scan.left_out
    }

    fn everywhere(&self, slots: &[Arc<Slot>]) {
        // First what is known, on every drive; then what changed since.
        let mut scans: Vec<Option<Scan>> = slots
            .iter()
            .map(|slot| {
                let mut scan = Scan::new(slot.current()?, 0);
                self.pump(&mut scan);
                Some(scan)
            })
            .collect();
        let skip = Skip::whole_disk();
        let mut rest: Vec<PathBuf> = Vec::new();
        for (slot, scan) in slots.iter().zip(&mut scans) {
            if self.over() {
                return;
            }
            let ready = scan.take().filter(|_| !slot.is_building());
            let left_out = match ready.map(|s| self.finish(slot, s, &slot.root)) {
                Some(Ok(l)) => l,
                // No list, or one too old to repair: read along while a new
                // one is made.
                Some(Err(Lost)) | None => {
                    let mut scan = Scan::new(slot.building(), 0);
                    self.reading.begin(&slot.root, (1, 1), false);
                    loop {
                        let done = scan.live.done.load(Acquire);
                        self.pump(&mut scan);
                        let (names, expected) = scan.live.grown();
                        self.reading.set(|at| {
                            (at.done, at.items, at.sure) = (names, true, expected > names);
                            at.total = if at.sure { expected } else { 0 };
                        });
                        if done || self.over() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(30));
                    }
                    self.reading.end();
                    scan.left_out
                }
            };
            rest.extend(left_out.into_iter().filter(|p| skip.network.contains(p)));
        }
        // Then the places without a list: memory cards, network drives.
        rest.extend(other_drives().into_iter().filter(|d| !slots.iter().any(|s| s.root == *d)));
        // What is known of the network drives, before any of them is read.
        let mut rest: Vec<_> = rest.into_iter().map(|p| if self.far.has(&p) { (self.known_far(&p), true, p) } else { (None, false, p) }).collect();
        let mut k = 0;
        while k < rest.len() {
            let nth = (k + 1, rest.len());
            let (known, far, p) = (rest[k].0.take(), rest[k].1, rest[k].2.clone());
            if let Some(known) = known {
                // Another network drive can be mounted inside it.
                let inside = self.read_far(&p, known, nth);
                rest.extend(inside.into_iter().filter(|p| skip.network.contains(p)).map(|p| (self.known_far(&p), true, p)));
            } else if !far {
                self.live(p, &skip, nth);
            }
            k += 1;
        }
    }

    /// Answer from the list of a drive. None when it doesn't cover `root`,
    /// else the folders in reach that it leaves out.
    fn from_list(&self, slot: &Arc<Slot>, root: &Path) -> Option<Vec<PathBuf>> {
        if slot.is_building() {
            return None;
        }
        let live = slot.current()?;
        let under = live.index.read().unwrap().find(root)?;
        let mut scan = Scan::new(live, under);
        self.pump(&mut scan);
        match self.finish(slot, scan, root) {
            Ok(left_out) => Some(left_out),
            Err(Lost) => {
                slot.building();
                None
            }
        }
    }

    /// Bring the list up to date and add what is new.
    fn finish(&self, slot: &Arc<Slot>, mut scan: Scan, root: &Path) -> Result<Vec<PathBuf>, Lost> {
        if self.over() {
            return Ok(Vec::new());
        }
        slot.catch_up(&scan.live, root, self.show_hidden, &self.cancel, false)?;
        // Tidied up or replaced meanwhile: go through the new one.
        if let Some(live) = slot.current().filter(|l| !Arc::ptr_eq(l, &scan.live)) {
            let under = live.index.read().unwrap().find(root);
            let Some(under) = under else { return Ok(Vec::new()) };
            scan = Scan::new(live, under);
        }
        self.pump(&mut scan);
        slot.save_if_due();
        Ok(scan.left_out)
    }

    /// Read a folder and everything in it from the disk.
    fn live(&self, root: PathBuf, skip: &Skip, nth: (usize, usize)) {
        if self.over() {
            return;
        }
        self.reading.begin(&root, nth, false);
        let live = Live::new(root);
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| live.fill(skip, self.show_hidden, &stop, &self.reading));
            let mut scan = Scan::new(live.clone(), 0);
            loop {
                let done = live.done.load(Acquire);
                self.pump(&mut scan);
                if done || self.over() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            stop.store(true, Relaxed);
        });
        self.reading.end();
    }

    /// Send what fits among the items the scan has not seen yet.
    fn pump(&self, scan: &mut Scan) {
        let details = self.filter.needs_details();
        // With details to check, most candidates fall away again: go in steps.
        let step = if details { 4 * MAX_RESULTS } else { usize::MAX };
        let live = scan.live.clone();
        while !self.over() {
            let ix = live.index.read().unwrap();
            let from = scan.position();
            let judge = |name: &[u8]| self.judge(name);
            let (mut hits, more) =
                scan.next(&ix, self.show_hidden, step, &judge, |v, is_dir| v & if is_dir { DIR_OK } else { FILE_OK } != 0);
            self.scanned.fetch_add(scan.position() - from, Relaxed);
            if !more {
                return;
            }
            if !details {
                self.best_first(&ix, scan, &mut hits);
            }
            let items: Vec<Candidate> = hits
                .iter()
                .map(|&n| Candidate {
                    path: ix.path(n),
                    name: String::from_utf8_lossy(ix.name_bytes(ix.name_of(n))).into_owned(),
                    hidden: ix.flags_of(n) & HIDDEN != 0,
                })
                .collect();
            drop(ix);
            self.send(&items);
        }
    }

    fn judge(&self, name: &[u8]) -> u8 {
        let name = String::from_utf8_lossy(name);
        let lower = name.to_lowercase();
        let side = |is_dir: bool| self.filter.matches_name(&lower, is_dir).then(|| tier(&self.words, &lower, is_dir));
        side(false).map_or(0, |t| FILE_OK | t << 2) | side(true).map_or(0, |t| DIR_OK | t << 5)
    }

    /// Order by how well items fit, your own folders first among equals, and
    /// keep only as many as are shown.
    fn best_first(&self, ix: &Index, scan: &Scan, hits: &mut Vec<u32>) {
        let home = self.home.as_ref().and_then(|h| ix.find(h));
        let mut keyed: Vec<_> = hits
            .iter()
            .map(|&n| {
                let is_dir = ix.flags_of(n) & DIR != 0;
                let v = scan.verdict(ix, n);
                let tier = if is_dir { v >> 5 } else { v >> 2 & 7 };
                let (depth, inside) = ix.place(n, home);
                (tier, !inside, !is_dir, depth, ix.name_bytes(ix.name_of(n)).len(), n)
            })
            .collect();
        if keyed.len() > MAX_RESULTS {
            keyed.select_nth_unstable(MAX_RESULTS);
            keyed.truncate(MAX_RESULTS);
        }
        keyed.sort_unstable();
        hits.clear();
        hits.extend(keyed.into_iter().map(|k| k.5));
    }

    /// Read the details of `items` on several threads and send what is still
    /// there and fits.
    fn send(&self, items: &[Candidate]) {
        // Reading a folder once beats asking for its files one by one when most
        // of them are candidates. Then a folder is not split between threads.
        let whole = cfg!(windows) && self.filter.needs_details();
        let parts = parts(items, whole);
        let at = AtomicUsize::new(0);
        let work = || {
            while !self.over() {
                let Some(&part) = parts.get(at.fetch_add(1, Relaxed)) else { return };
                let mut out = Vec::new();
                for same in part.chunk_by(same_folder) {
                    entries(same, whole, &mut out);
                }
                out.retain(|e| {
                    (self.show_hidden || !e.hidden) && self.filter.matches(e) && self.sent.lock().unwrap().insert(path_hash(&e.path))
                });
                let before = self.found.fetch_add(out.len(), Relaxed);
                out.truncate(MAX_RESULTS.saturating_sub(before));
                if !out.is_empty() {
                    if self.tx.send(out).is_err() {
                        return;
                    }
                    self.ctx.request_repaint();
                }
            }
        };
        let n = index::threads().min(parts.len());
        if n <= 1 {
            return work();
        }
        std::thread::scope(|s| {
            for _ in 0..n {
                s.spawn(work);
            }
        });
    }
}

fn path_hash(p: &Path) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    p.as_os_str().hash(&mut h);
    h.finish()
}

fn same_folder(a: &Candidate, b: &Candidate) -> bool {
    a.path.parent() == b.path.parent()
}

/// `items` in portions for the threads; with `whole`, neighbours from one
/// folder stay together.
fn parts(items: &[Candidate], whole: bool) -> Vec<&[Candidate]> {
    const PART: usize = 128;
    if !whole {
        return items.chunks(PART).collect();
    }
    let (mut out, mut from, mut to) = (Vec::new(), 0, 0);
    for same in items.chunk_by(same_folder) {
        to += same.len();
        if to - from >= PART || to == items.len() {
            out.push(&items[from..to]);
            from = to;
        }
    }
    out
}

/// The full entries of items in one folder.
fn entries(items: &[Candidate], whole: bool, out: &mut Vec<Entry>) {
    if whole && items.len() > 1 {
        if let Some(Ok(list)) = items[0].path.parent().map(fs::list_dir) {
            let want: HashSet<&Path> = items.iter().map(|c| c.path.as_path()).collect();
            out.extend(list.into_iter().filter(|e| want.contains(e.path.as_path())));
            return;
        }
    }
    out.extend(items.iter().filter_map(|c| {
        let mut e = fs::entry_listed(&c.path).or_else(|| {
            // A link to something that is gone is still there itself.
            std::fs::symlink_metadata(&c.path).ok()?;
            Some(Entry { path: c.path.clone(), ..Entry::default() })
        })?;
        e.name_lower = c.name.to_lowercase();
        e.name = c.name.clone();
        e.hidden |= c.hidden;
        Some(e)
    }));
}

/// The drives there are, network drives last (they can be slow to answer).
fn other_drives() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let remote = fs::remote_drives();
        let mut v: Vec<PathBuf> = fs::list_dir(&fs::root()).unwrap_or_default().into_iter().map(|e| e.path).collect();
        v.sort_by_key(|p| remote.contains(p));
        v
    }
    #[cfg(not(windows))]
    {
        vec![PathBuf::from("/")]
    }
}

/// How well a name matches (lower is better): exact name, exact name without
/// the extension, starts with the query, a word in the name starts with it,
/// contains it.
fn tier(words: &[String], name: &str, is_dir: bool) -> u8 {
    let stem = match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => &name[..i],
        _ => name,
    };
    let Some(first) = words.first() else { return 0 };
    let q = words.join(" ");
    let word_start = |w: &str| {
        name.match_indices(w)
            .any(|(i, _)| i == 0 || !name[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric()))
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
}

/// The order of results: best name match, then folders before files, shallow
/// before deep, short before long.
pub fn rank(words: &[String], e: &Entry, root: &Path) -> (u8, bool, usize, usize) {
    let depth = e
        .path
        .strip_prefix(root)
        .map(|p| p.components().count())
        .unwrap_or_else(|_| e.path.components().count());
    (tier(words, &e.name_lower, e.is_dir), !e.is_dir, depth, e.name_lower.chars().count())
}

fn kind_group(e: &Entry) -> (u8, &'static str) {
    if e.is_dir {
        return (0, tr!("Folders"));
    }
    let ext = match e.name_lower.rfind('.') {
        Some(i) => &e.name_lower[i + 1..],
        None => "",
    };
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "tif" | "tiff" | "heic" | "raw" | "cr2" | "nef" => (1, tr!("Images")),
        "pdf" | "doc" | "docx" | "odt" | "rtf" | "txt" | "md" | "xls" | "xlsx" | "ods" | "csv" | "ppt" | "pptx" | "odp" | "epub" => (2, tr!("Documents")),
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus" | "wma" => (3, tr!("Music and audio")),
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" | "m4v" => (4, tr!("Videos")),
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "iso" => (5, tr!("Archives")),
        "exe" | "msi" | "bat" | "cmd" | "ps1" | "com" | "lnk" | "appimage" | "sh" | "rpm" | "deb" => (6, tr!("Programs")),
        "rs" | "c" | "cpp" | "h" | "hpp" | "py" | "js" | "ts" | "json" | "toml" | "yaml" | "yml" | "html" | "css" | "cs" | "java" | "go" | "xml" => (7, tr!("Code")),
        _ => (8, tr!("Other files")),
    }
}

fn date_group(t: Option<std::time::SystemTime>, now: std::time::SystemTime) -> (u8, &'static str) {
    let Some(t) = t else { return (6, tr!("No date")) };
    let age = now.duration_since(t).map(|d| d.as_secs()).unwrap_or(0);
    // Calendar days in local time.
    let offset = jiff::tz::TimeZone::system().to_offset(jiff::Timestamp::now()).seconds() as i64;
    let day = |s: std::time::SystemTime| {
        s.duration_since(std::time::UNIX_EPOCH).map(|d| (d.as_secs() as i64 + offset).div_euclid(86_400)).unwrap_or(0)
    };
    match day(now) - day(t) {
        d if d <= 0 => (0, tr!("Today")),
        1 => (1, tr!("Yesterday")),
        _ if age < 7 * 86_400 => (2, tr!("Earlier this week")),
        _ if age < 31 * 86_400 => (3, tr!("Earlier this month")),
        _ if age < 365 * 86_400 => (4, tr!("This year")),
        _ => (5, tr!("Older")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        static FAR: std::cell::RefCell<Option<Arc<Far>>> = const { std::cell::RefCell::new(None) };
    }

    #[test]
    fn network_drives_answer_from_what_was_read_and_stay_right() {
        let base = std::env::temp_dir().join(format!("cb-farlist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (root, lists) = (base.join("nas"), base.join("lists"));
        std::fs::create_dir_all(&lists).unwrap();
        for d in ["a/b", "c", ".hid/in"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["a/b/pic1.jpg", "c/pic2.jpg", ".hid/in/pic3.jpg"] {
            std::fs::write(root.join(f), b"x").unwrap();
        }
        // The dot hides it on Linux, an attribute on Windows.
        let attrib = |how: &str, p: &str| {
            if cfg!(windows) {
                assert!(std::process::Command::new("attrib").arg(how).arg(root.join(p)).status().unwrap().success());
            }
        };
        attrib("+h", ".hid");
        let far = Far::new(lists.clone(), |_| true);
        FAR.set(Some(far.clone()));
        let find = |at: &Path, hidden| names(Some(at), &[], "pic", hidden);
        assert_eq!(find(&root.join("a"), false), ["pic1.jpg"]);
        assert_eq!(find(&root, false), ["pic1.jpg", "pic2.jpg"]);
        // One list for both; hidden folders are read when they are wanted.
        assert_eq!(std::fs::read_dir(&lists).unwrap().count(), 1);
        assert_eq!(find(&root, true), ["pic1.jpg", "pic2.jpg", "pic3.jpg"]);

        // Changed behind its back, also in folders it has known for long.
        far.slot(&root).age();
        std::fs::remove_file(root.join("c/pic2.jpg")).unwrap();
        std::fs::write(root.join("a/pic4.jpg"), b"x").unwrap();
        std::fs::create_dir_all(root.join("new/er")).unwrap();
        std::fs::write(root.join("new/er/pic5.jpg"), b"x").unwrap();
        std::fs::rename(root.join(".hid"), root.join("seen")).unwrap();
        attrib("-h", "seen");
        assert_eq!(find(&root, false), ["pic1.jpg", "pic3.jpg", "pic4.jpg", "pic5.jpg"]);

        // The same from the saved file, in a new session.
        far.slot(&root).age();
        std::fs::write(root.join("c/pic6.jpg"), b"x").unwrap();
        FAR.set(Some(Far::new(lists, |_| true)));
        assert_eq!(find(&root.join("c"), false), ["pic6.jpg"]);
        assert_eq!(find(&root, false).len(), 5);
        // Not there at the moment: nothing found, and nothing forgotten.
        std::fs::rename(&root, base.join("off")).unwrap();
        assert!(find(&root, false).is_empty());
        std::fs::rename(base.join("off"), &root).unwrap();
        assert_eq!(find(&root, false).len(), 5);
        FAR.set(None);
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// First and later searches on a slow drive: CB_SEARCH_BENCH=folder,
    /// CB_DELAY=milliseconds each folder takes longer.
    #[test]
    #[ignore]
    fn slow_drive_speed() {
        let root = PathBuf::from(std::env::var("CB_SEARCH_BENCH").expect("CB_SEARCH_BENCH=folder"));
        let ms: u64 = std::env::var("CB_DELAY").map_or(10, |v| v.parse().unwrap());
        index::tests::DELAY.store(ms * 1000, Relaxed);
        let lists = std::env::temp_dir().join("cb-slow-bench");
        let _ = std::fs::remove_dir_all(&lists);
        std::fs::create_dir_all(&lists).unwrap();
        let q = std::env::var("CB_QUERY").unwrap_or("readme".into());
        let run = |what: &str, far: Arc<Far>| {
            let (tx, rx) = unbounded();
            let filter = Filter::parse(&q);
            let reading = Arc::new(Reading::default());
            let job = Job {
                root: Some(root.clone()),
                home: None,
                words: filter.words(),
                filter,
                show_hidden: false,
                started: SystemTime::now(),
                reading: reading.clone(),
                far,
                cancel: Default::default(),
                scanned: Default::default(),
                tx,
                ctx: egui::Context::default(),
                found: Default::default(),
                sent: Default::default(),
            };
            let t = Instant::now();
            let h = std::thread::spawn(move || job.run(&[]));
            let (mut n, mut last, mut log) = (0, 0.0, Vec::new());
            while !h.is_finished() || !rx.is_empty() {
                while let Ok(b) = rx.try_recv() {
                    n += b.len();
                    last = t.elapsed().as_secs_f64();
                }
                if let Some(a) = reading.get().filter(|a| a.sure && a.done > 20) {
                    let spent = a.started.elapsed().as_secs_f64();
                    log.push((t.elapsed().as_secs_f64(), spent / a.done as f64 * a.total as f64));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            let all = t.elapsed().as_secs_f64();
            println!("{what}: {n} results, the last after {last:.2} s, finished after {all:.2} s");
            for part in [0.1, 0.25, 0.5, 0.75] {
                if let Some(e) = log.iter().find(|e| e.0 >= all * part) {
                    println!("   at {:.0}% of the time it expected {:.2} s in all", part * 100.0, e.1);
                }
            }
        };
        run("as before", Far::new(lists.clone(), |_| false));
        let far = Far::new(lists.clone(), |_| true);
        run("first", far.clone());
        far.slot(&root).age();
        run("later", far);
    }

    /// The names a search in `root` finds, answered from `slots`.
    fn names(root: Option<&Path>, slots: &[Arc<Slot>], query: &str, show_hidden: bool) -> Vec<String> {
        let (tx, rx) = unbounded();
        let filter = Filter::parse(query);
        Job {
            root: root.map(Path::to_path_buf),
            home: None,
            words: filter.words(),
            filter,
            show_hidden,
            started: SystemTime::now(),
            reading: Default::default(),
            far: FAR.with_borrow(|f| f.clone()).unwrap_or_else(index::far),
            cancel: Default::default(),
            scanned: Default::default(),
            tx,
            ctx: egui::Context::default(),
            found: Default::default(),
            sent: Default::default(),
        }
        .run(slots);
        let mut v: Vec<String> = rx.try_iter().flatten().map(|e| e.name).collect();
        v.sort();
        v
    }

    #[test]
    fn orders_have_levels_and_lists_a_filter() {
        let e = |name: &str, size| Entry { name: name.into(), name_lower: name.into(), path: Path::new("/x").join(name), size, ..Entry::default() };
        let mut s = Search::fixed("Recent", vec![e("b.txt", 1), e("a.jpg", 2), e("c.txt", 2), e("a.txt", 1)], Grouping::None);
        let order = |s: &Search| s.shown().map(|k| s.results[k].name.clone()).collect::<Vec<_>>().join(" ");
        assert_eq!(order(&s), "b.txt a.jpg c.txt a.txt");
        s.sort_by(ResultSort::Size, false);
        s.sort_by(ResultSort::Name, true);
        assert_eq!((order(&s).as_str(), s.sort.len()), ("a.jpg c.txt a.txt b.txt", 2));
        s.sort_by(ResultSort::Size, false);
        assert_eq!(order(&s), "a.txt b.txt a.jpg c.txt");
        // Only what can be seen is selected.
        s.select_all();
        s.narrow("type:doc");
        assert_eq!((order(&s).as_str(), s.count(), s.marked_count()), ("a.txt b.txt c.txt", 3, 3));
        s.narrow("");
        s.clear_selection();
        assert!(s.selection().is_empty() && s.count() == 4);
        s.sort_by(ResultSort::Best, false);
        assert_eq!((order(&s).as_str(), s.sort.len()), ("b.txt a.jpg c.txt a.txt", 1));
    }

    #[test]
    fn sorting_by_type_keeps_the_date_order() {
        let e = |name: &str, secs: u64| Entry {
            name: name.into(),
            name_lower: name.into(),
            path: Path::new("/x").join(name),
            is_dir: true,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + secs)),
            ..Entry::default()
        };
        let mut s = Search::fixed("Recent", vec![e("a", 1), e("b", 3), e("c", 2)], Grouping::None);
        let order = |s: &Search| s.shown().map(|k| s.results[k].name.clone()).collect::<String>();
        s.sort_by(ResultSort::Modified, false);
        s.sort_by(ResultSort::Kind, true);
        assert_eq!(order(&s), "bca");
        s.sort_by(ResultSort::Kind, false);
        assert_eq!(s.sort, [(ResultSort::Kind, true), (ResultSort::Modified, false)]);
        assert_eq!(order(&s), "bca");
        s.sort_by(ResultSort::Modified, false);
        assert_eq!(s.sort, [(ResultSort::Modified, false)]);
    }

    fn picked(s: &Search) -> Vec<&str> {
        s.selection().iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn several_results_can_be_selected() {
        let base = std::env::temp_dir().join(format!("cb-results-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("dir")).unwrap();
        let paths = ["a.txt", "b.txt", "c.txt", "d.jpg", "dir/e.txt"].map(|n| base.join(n));
        for p in &paths {
            std::fs::write(p, b"12345").unwrap();
        }
        let list = || Search::fixed("List", paths.iter().filter_map(|p| fs::entry_of(p)).collect(), Grouping::None);

        // Ctrl+click before anything was picked leaves the first result out.
        let mut s = list();
        s.toggle_mark(2);
        assert_eq!(picked(&s), ["c.txt"]);
        s.toggle_mark(4);
        assert_eq!(picked(&s), ["c.txt", "e.txt"]);
        assert_eq!(s.marked_files(), (2, 10));
        s.toggle_mark(4);
        assert_eq!((picked(&s), s.marked_count()), (vec!["c.txt"], 0));

        // Shift: from where it started, in both directions, headers left out.
        let mut s = list();
        s.set_order(vec![(ResultSort::Name, true)], Grouping::Kind);
        let rows: Vec<usize> = (0..s.rows.len()).filter(|&r| s.entry_at(r).is_some()).collect();
        s.pick(rows[2]);
        s.range_to(rows[4]);
        assert_eq!(picked(&s).len(), 3);
        s.range_to(rows[1]);
        assert_eq!(picked(&s).len(), 2);
        s.step_range(-1);
        assert_eq!(picked(&s).len(), 3);
        s.step(1);
        assert_eq!(picked(&s).len(), 1);

        // Ctrl+A, and the selection outlives another order.
        let mut s = list();
        s.select_all();
        s.toggle_mark(0);
        s.set_order(vec![(ResultSort::Name, false)], Grouping::None);
        assert_eq!(picked(&s), ["e.txt", "d.jpg", "c.txt", "b.txt"]);
        s.invert_selection();
        assert_eq!(picked(&s), ["a.txt"]);
        assert_eq!(s.select_where(false, |e| e.name.ends_with(".txt")), 4);

        // Deleting deselects; the arrow keys go on from the same spot, before
        // and after the results are really gone.
        for k in 0..8 {
            let (listed, range) = (k & 1 == 0, k & 2 == 0);
            let (step, to) = if k & 4 == 0 { (1, "c.txt") } else { (-1, "a.txt") };
            let mut s = list();
            s.pick(1);
            s.deselect_deleted(|p| p == paths[1]);
            assert!(picked(&s).is_empty() && s.selected().is_none());
            if !listed {
                s.update_paths(&HashMap::from([(paths[1].clone(), None)]));
                assert!(picked(&s).is_empty() && s.count() == 4);
            }
            if range { s.step_range(step) } else { s.step(step) }
            assert_eq!(picked(&s), [to]);
        }
        // Deleting something else leaves the selection alone.
        let mut s = list();
        s.pick(1);
        s.deselect_deleted(|p| p == paths[0]);
        assert_eq!(picked(&s), ["b.txt"]);

        // Deleted, renamed and moved with their folder.
        let mut s = list();
        s.pick(1);
        std::fs::remove_file(&paths[1]).unwrap();
        std::fs::rename(&paths[0], base.join("new.txt")).unwrap();
        std::fs::rename(base.join("dir"), base.join("other")).unwrap();
        s.update_paths(&HashMap::from([
            (paths[1].clone(), None),
            (paths[0].clone(), Some(base.join("new.txt"))),
            (base.join("dir"), Some(base.join("other"))),
        ]));
        assert_eq!(picked(&s), ["c.txt"]);
        s.select_all();
        assert_eq!(picked(&s), ["new.txt", "c.txt", "d.jpg", "e.txt"]);
        assert_eq!(s.selection()[3].path, base.join("other/e.txt"));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn portions_keep_folders_together() {
        let c = |p: String| Candidate { path: p.into(), name: String::new(), hidden: false };
        let mut items: Vec<Candidate> = (0..300).map(|i| c(format!("/big/{i}"))).collect();
        items.extend((0..200).map(|i| c(format!("/small{i}/x"))));
        for whole in [true, false] {
            assert_eq!(parts(&items, whole).iter().map(|p| p.len()).sum::<usize>(), items.len());
        }
        let p = parts(&items, true);
        assert_eq!(p[0].len(), 300);
        assert_eq!(p.len(), 3);
        assert!(parts(&[], true).is_empty());
    }

    #[test]
    fn the_list_and_the_disk_give_the_same_results() {
        let base = std::env::temp_dir().join(format!("cb-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        // As Windows writes it (no short names).
        let base = base.canonicalize().unwrap();
        let base = PathBuf::from(base.to_string_lossy().trim_start_matches(r"\\?\"));
        let root = base.join("tree");
        std::fs::create_dir_all(root.join("one/Report folder")).unwrap();
        std::fs::create_dir_all(root.join("two")).unwrap();
        std::fs::write(root.join("one/report.txt"), vec![0; 5000]).unwrap();
        std::fs::write(root.join("one/Report folder/REPORT.pdf"), b"x").unwrap();
        std::fs::write(root.join("two/other.txt"), b"x").unwrap();
        if !cfg!(windows) {
            std::fs::create_dir_all(root.join(".secret")).unwrap();
            std::fs::write(root.join(".secret/report.key"), b"x").unwrap();
        }
        let slot = Slot::for_test(root.clone(), &base);
        slot.wait_built();
        let slots = [slot];
        let same = |dir: &Path, q: &str, hidden: bool| {
            let listed = names(Some(dir), &slots, q, hidden);
            assert_eq!(listed, names(Some(dir), &[], q, hidden), "{q}");
            listed
        };
        assert_eq!(same(&root, "report", false), ["REPORT.pdf", "Report folder", "report.txt"]);
        assert_eq!(same(&root, "report size:>1KB", false), ["report.txt"]);
        assert_eq!(same(&root, "type:folder", false), ["Report folder", "one", "two"]);
        assert_eq!(same(&root.join("two"), "date:today", false), ["other.txt"]);
        if !cfg!(windows) {
            assert_eq!(same(&root, "key", true), ["report.key"]);
            // Searching inside a hidden folder looks into it.
            assert_eq!(same(&root.join(".secret"), "report", false), ["report.key"]);
        }
        // Changes since the list was made.
        std::fs::remove_file(root.join("one/report.txt")).unwrap();
        std::fs::create_dir_all(root.join("three")).unwrap();
        std::fs::write(root.join("three/report 3.txt"), b"x").unwrap();
        std::thread::sleep(Duration::from_millis(750));
        assert_eq!(same(&root, "report", false), ["REPORT.pdf", "Report folder", "report 3.txt"]);
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// Times searches under CB_SEARCH_BENCH, from the disk and from a list.
    #[test]
    #[ignore]
    fn search_speed() {
        let root = PathBuf::from(std::env::var("CB_SEARCH_BENCH").expect("CB_SEARCH_BENCH=folder"));
        let dir = std::env::temp_dir().join("cb-search-bench");
        std::fs::create_dir_all(&dir).unwrap();
        let time = |what: &str, slots: &[Arc<Slot>], q: &str| {
            let t = Instant::now();
            let n = names(Some(&root), slots, q, true).len();
            println!("{what:12} {q:16} {n:6} results {:9.1} ms", t.elapsed().as_secs_f64() * 1000.0);
        };
        let queries = ["report", "e", "ext:pdf", "zzzz-nothing", "size:>1MB"];
        for q in queries {
            time("disk", &[], q);
        }
        let slot = Slot::for_test(root.clone(), &dir);
        let t = Instant::now();
        let live = slot.wait_built();
        println!("list of {} names made in {:.0} ms", live.index.read().unwrap().len(), t.elapsed().as_secs_f64() * 1000.0);
        let slots = [slot];
        for q in queries {
            std::thread::sleep(Duration::from_millis(800));
            time("list", &slots, q);
        }
    }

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
