//! The Clean up page, in place of the files: pick drives, scan them, clear
//! what is safe at once, and review the rest group by group.

use super::list_tools::{Click, filter_menu, find_box, has_token, pick_token, sort_menu_button, typed_filter};
use super::results_ui::cell_text;
use super::*;
use crate::filter::Filter;
use crate::cleanup_memory::{self, Last, Memory};
use crate::cleanup::{self, Checked, Clock, Known, Item, Kind, Places, Progress, Report, Step, Swept};
use crate::info::DriveKind;
use crate::search::ResultSort;
use crossbeam_channel::{Receiver, bounded};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// How long the clean button waits for the second click.
const ARMED_FOR: Duration = Duration::from_secs(5);
const CARD_H: f32 = 104.0;
/// Room for the tick box in front of a row.
const TICK_W: f32 = 26.0;
/// The files of one set next to each other, under the list.
const COMPARE_H: f32 = 158.0;

/// Something the keyboard can stand on, on the first page.
#[derive(Clone, PartialEq, Debug)]
enum Stop {
    Drive(PathBuf),
    Scan,
    Log,
    Safe(Kind),
    Clean,
    Card(Kind),
}

type RowsFor = (u64, String, Vec<(ResultSort, bool)>, Option<usize>);

struct Review {
    kind: Kind,
    query: String,
    /// The levels of the order, up to three. Empty: the biggest first.
    sort: Vec<(ResultSort, bool)>,
    /// The folders that are opened, when the list is grouped by folder.
    unfolded: HashSet<PathBuf>,
    /// Row the keyboard is on, and where Shift+click started.
    cursor: usize,
    anchor: usize,
    reveal: bool,
    /// Open the sort menu, or go to the search box, in the next frame.
    open_sort: bool,
    find: bool,
    page: usize,
    /// Items that pass the filter, and the lines shown for them.
    items: Vec<usize>,
    rows: Vec<Row>,
    folders: Vec<Folder>,
    /// Duplicates that aren't grouped by folder: the copies of each file that
    /// stays, as far as they pass the filter.
    sets: Vec<Vec<usize>>,
    /// For the files next to each other: how many of the sets have one in the
    /// same folder. And what that was worked out for.
    alike: Vec<usize>,
    alike_for: Option<(RowsFor, usize)>,
    /// What that was made for. The last is how often a folder was opened or
    /// closed, or None when the list isn't grouped.
    rows_for: Option<RowsFor>,
    folds: usize,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Row {
    /// An index into the folders.
    Folder(usize),
    /// An index into the items of the group.
    Item(usize),
    /// An index into the sets of copies.
    Set(usize),
}

/// The items of a list that lie in one folder.
struct Folder {
    path: PathBuf,
    items: Vec<usize>,
    bytes: u64,
    /// Where most of the files are that stay, and how many other folders there are.
    stays: Option<(PathBuf, usize)>,
}

impl Review {
    fn new(kind: Kind) -> Self {
        Self { kind, query: String::new(), sort: Vec::new(), unfolded: HashSet::new(), cursor: 0, anchor: 0, reveal: false, open_sort: false, find: false, page: 10, items: Vec::new(), rows: Vec::new(), folders: Vec::new(), sets: Vec::new(), alike: Vec::new(), alike_for: None, rows_for: None, folds: 0 }
    }
}

impl Review {
    fn levels(&self) -> Vec<(ResultSort, bool)> {
        if self.sort.is_empty() { vec![(ResultSort::Size, false)] } else { self.sort.clone() }
    }

    /// Sort by it first; once more the same turns it around.
    fn sort_by(&mut self, by: ResultSort) {
        let mut l = self.levels();
        crate::search::sort_first(&mut l, by);
        self.sort = l;
    }

    /// Open or close a folder.
    fn fold(&mut self, k: usize) {
        if let Some(f) = self.folders.get(k) {
            if !self.unfolded.remove(&f.path) {
                self.unfolded.insert(f.path.clone());
            }
            self.folds += 1;
        }
    }

    /// The items a line stands for.
    fn at(&self, row: usize) -> &[usize] {
        match self.rows.get(row) {
            Some(Row::Folder(k)) => &self.folders[*k].items,
            Some(Row::Item(k)) => std::slice::from_ref(k),
            Some(Row::Set(k)) => &self.sets[*k],
            None => &[],
        }
    }

    /// Work out the lines anew.
    fn arrange(&mut self, all: &[Item], grouped: bool) {
        let f = Filter::parse(&self.query.trim().to_lowercase());
        self.items = (0..all.len()).filter(|&k| f.is_empty() || f.matches_path(&as_entry(&all[k]))).collect();
        let levels = self.levels();
        if !self.sort.is_empty() {
            sort_items(all, &mut self.items, &levels);
        }
        self.folders.clear();
        self.sets.clear();
        if !grouped && self.kind == Kind::Duplicates {
            let mut at: HashMap<&Path, usize> = HashMap::new();
            // Each set as one file: the one that stays, with what the copies take.
            let mut stand: Vec<Item> = Vec::new();
            for &k in &self.items {
                let i = &all[k];
                let Some(keep) = &i.keep else { continue };
                let n = *at.entry(&keep.path).or_insert_with(|| {
                    self.sets.push(Vec::new());
                    stand.push(Item { bytes: 0, ..stays(i) });
                    stand.len() - 1
                });
                self.sets[n].push(k);
                stand[n].bytes += i.bytes;
            }
            let mut order: Vec<usize> = (0..stand.len()).collect();
            sort_items(&stand, &mut order, &levels);
            self.rows = order.into_iter().map(Row::Set).collect();
            return;
        }
        if !grouped {
            self.rows = self.items.iter().map(|&k| Row::Item(k)).collect();
            return;
        }
        let mut at: HashMap<&Path, usize> = HashMap::new();
        for &k in &self.items {
            let dir = all[k].path.parent().unwrap_or(&all[k].path);
            let n = *at.entry(dir).or_insert_with(|| {
                self.folders.push(Folder { path: dir.to_path_buf(), items: Vec::new(), bytes: 0, stays: None });
                self.folders.len() - 1
            });
            self.folders[n].items.push(k);
            self.folders[n].bytes += all[k].bytes;
        }
        for f in &mut self.folders {
            let mut to: HashMap<&Path, usize> = HashMap::new();
            for k in f.items.iter().filter_map(|&k| all[k].keep.as_ref()) {
                *to.entry(k.path.parent().unwrap_or(&k.path)).or_default() += 1;
            }
            let most = to.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)));
            f.stays = most.map(|(p, _)| (p.to_path_buf(), to.len() - 1));
        }
        // The folders go by the first level, as far as it says something about them.
        let (by, up) = levels[0];
        let newest = |f: &Folder| f.items.iter().filter_map(|&k| all[k].modified).max();
        self.folders.sort_by(|a, b| {
            let path = || fs::natural_cmp(&a.path.to_string_lossy().to_lowercase(), &b.path.to_string_lossy().to_lowercase());
            let o = match by {
                ResultSort::Size => a.bytes.cmp(&b.bytes),
                ResultSort::Modified => newest(a).cmp(&newest(b)),
                ResultSort::Folder => path(),
                _ => return path(),
            };
            (if up { o } else { o.reverse() }).then_with(path)
        });
        self.rows.clear();
        for (n, f) in self.folders.iter().enumerate() {
            self.rows.push(Row::Folder(n));
            if self.unfolded.contains(&f.path) {
                self.rows.extend(f.items.iter().map(|&k| Row::Item(k)));
            }
        }
    }
}

/// The file that stays, for a copy of it (or the copy, if none does).
fn stays(i: &Item) -> Item {
    let Some(k) = &i.keep else { return i.clone() };
    let name = k.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Item { path: k.path.clone(), name, bytes: k.raw.unwrap_or(i.bytes), modified: k.modified, ticked: false, keep: None, ..i.clone() }
}

/// All the files of the set that `one` is in: the file that stays (None) and
/// its copies. In an order that a choice doesn't change.
fn set_of(items: &[Item], one: usize) -> Vec<(Option<usize>, Item)> {
    let Some(keep) = items.get(one).and_then(|i| i.keep.as_ref()) else { return Vec::new() };
    let same = |i: &Item| i.keep.as_ref().is_some_and(|k| k.path == keep.path);
    let mut v: Vec<(Option<usize>, Item)> = items.iter().enumerate().filter(|(_, i)| same(i)).map(|(k, i)| (Some(k), i.clone())).collect();
    v.push((None, stays(&items[one])));
    v.sort_by(|a, b| a.1.path.cmp(&b.1.path));
    v
}

/// The folder of `p` without what it shares with that of `other`.
fn folder_from<'a>(p: &'a Path, other: &Path) -> &'a Path {
    let dir = p.parent().unwrap_or(p);
    let shared = dir.components().zip(other.parent().unwrap_or(other).components()).take_while(|(a, b)| a == b).count();
    let rest: &Path = {
        let mut c = dir.components();
        c.by_ref().take(shared).for_each(drop);
        c.as_path()
    };
    if rest.as_os_str().is_empty() { dir } else { rest }
}

/// A click on a line. Its box or Ctrl+click ticks it, Shift+click ticks all from
/// the last click up to it: returns the lines to tick. A plain click (true) only
/// goes there, so that ticks are never lost by it.
fn click_line(ui: &Ui, resp: &egui::Response, row: usize, cursor: &mut usize, anchor: &mut usize) -> (Option<(usize, usize, Option<bool>)>, bool) {
    let on_box = resp.interact_pointer_pos().is_some_and(|p| p.x < resp.rect.left() + TICK_W + 8.0);
    let how = Click::of(ui.input(|i| i.modifiers), on_box);
    *cursor = row;
    match how {
        Click::Range => return (Some((*anchor, row, Some(true))), false),
        _ => *anchor = row,
    }
    if how == Click::Toggle { (Some((row, row, None)), false) } else { (None, true) }
}

fn sort_items(all: &[Item], items: &mut [usize], levels: &[(ResultSort, bool)]) {
    let day = super::day_of();
    // Working out names and types over and over takes long for many files.
    let keys: HashMap<usize, (String, String, String)> = items
        .iter()
        .map(|&k| {
            let i = &all[k];
            let kind = if levels.iter().any(|l| l.0 == ResultSort::Kind) { fs::kind_label(&as_entry(i)) } else { String::new() };
            let dir = i.path.parent().map(|d| d.to_string_lossy().to_lowercase()).unwrap_or_default();
            (k, (i.name.to_lowercase(), kind, dir))
        })
        .collect();
    items.sort_by(|a, b| {
        let (x, y, kx, ky) = (&all[*a], &all[*b], &keys[a], &keys[b]);
        for (n, (by, up)) in levels.iter().enumerate() {
            let o = match by {
                ResultSort::Size => x.bytes.cmp(&y.bytes),
                // By the day if more follows, or that would never have a say.
                ResultSort::Modified if n + 1 < levels.len() => day(x.modified).cmp(&day(y.modified)),
                ResultSort::Modified => x.modified.cmp(&y.modified),
                ResultSort::Folder => fs::natural_cmp(&kx.2, &ky.2),
                ResultSort::Kind => kx.1.cmp(&ky.1),
                ResultSort::Name | ResultSort::Best => fs::natural_cmp(&kx.0, &ky.0),
            };
            if o.is_ne() {
                return if *up { o } else { o.reverse() };
            }
        }
        crate::search::by_time(levels, x.modified, y.modified)
    });
}

fn as_entry(i: &Item) -> Entry {
    Entry {
        name: i.name.clone(),
        name_lower: i.name.to_lowercase(),
        path: i.path.clone(),
        is_dir: i.is_dir,
        size: i.bytes,
        modified: i.modified,
        ..Entry::default()
    }
}

struct Scan {
    progress: Arc<Progress>,
    clock: Clock,
    places: Places,
    rx: Receiver<Report>,
}

/// Something that runs, as the panel with the file operations shows it.
pub(super) struct Work {
    pub title: String,
    /// How far it is, once that can be said.
    pub part: Option<f32>,
    pub info: String,
    pub current: String,
    pub stop: Option<Action>,
}

struct Check {
    id: u64,
    since: Instant,
    kind: Kind,
    items: Vec<Item>,
    progress: Arc<Progress>,
    clock: Clock,
    rx: Receiver<Checked>,
}

/// Nobody waits for the answer any more.
impl Drop for Check {
    fn drop(&mut self) {
        self.progress.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Page {
    pub open: bool,
    /// The folder and search it is over: going elsewhere in this tab closes
    /// it (None: whatever its tab shows next). Another tab in front only
    /// hides it, see `TabState::cleanup`.
    pub over: Option<(PathBuf, Option<String>)>,
    /// Ticked drives (None: the built-in ones).
    picked: Option<HashSet<PathBuf>>,
    scan: Option<Scan>,
    report: Option<Report>,
    /// Where the report is from.
    places: Places,
    /// Changes when the lists do.
    rev: u64,
    review: Option<Review>,
    /// The lists are grouped by folder.
    by_folder: bool,
    at: Option<Stop>,
    reveal: bool,
    /// What the keyboard can reach, as drawn last frame.
    stops: Vec<(Rect, Stop)>,
    /// Safe groups that were unticked.
    off: HashSet<Kind>,
    armed: Option<Instant>,
    sweep: Option<(Arc<AtomicUsize>, usize, Receiver<Swept>)>,
    swept: Option<Swept>,
    /// Items of a group, looked at again before they go.
    checking: Vec<Check>,
    /// The number for the next one.
    next_check: u64,
    /// What was read in full for that.
    known: Arc<Known>,
    /// Sent to the Recycle Bin by this job, and gone from their place.
    pending: Vec<(u64, Kind, Item)>,
    /// What is on its way, of both: it can't be ticked.
    going: HashSet<PathBuf>,
    removed: Vec<(Kind, Item)>,
    trash: Option<Receiver<Vec<(Kind, Vec<Item>)>>>,
    /// The lists from before the app was closed, once the page is first opened.
    asked_last: bool,
    last: Option<Receiver<Option<Last>>>,
    /// When the lists changed since they were saved, and saving going on.
    unsaved: Option<Instant>,
    saving: Option<Receiver<()>>,
    log: Option<Receiver<String>>,
}

impl Page {
    /// The items of a group are showing.
    pub fn reviewing(&self) -> bool {
        self.review.is_some()
    }

    /// The lists are not what they were.
    fn changed(&mut self) {
        self.rev += 1;
        self.unsaved = Some(Instant::now());
    }

    fn to_save(&self) -> Option<Last> {
        Some(Last::new(self.report.clone()?, &self.places))
    }

    fn busy(&self) -> bool {
        self.scan.is_some() || self.sweep.is_some()
    }

    fn drop_paths(&mut self, gone: &HashSet<PathBuf>) -> Vec<(Kind, Item)> {
        self.changed();
        self.report.as_mut().map(|r| r.take(gone)).unwrap_or_default()
    }
}

/// Runs `f` on its own thread; the answer comes through the channel.
fn background<T: Send + 'static>(ctx: &egui::Context, f: impl FnOnce() -> T + Send + 'static) -> Option<Receiver<T>> {
    let (tx, rx) = bounded(1);
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("cleanup".into())
        .spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        })
        .ok()
        .map(|_| rx)
}

pub(super) fn tick_box(p: &egui::Painter, pal: &Palette, c: egui::Pos2, on: bool, ink: Color32) {
    let r = Rect::from_center_size(c, Vec2::splat(15.0));
    let round = pal.r.min(4.0);
    if on {
        p.rect_filled(r, round, ink);
        paint_glyph(p, r.shrink(2.0), Glyph::Check, theme::on_color(ink));
    } else {
        p.rect_stroke(r, round, Stroke::new(1.2, pal.muted), egui::StrokeKind::Inside);
    }
}

pub(super) fn line(p: &egui::Painter, at: egui::Pos2, w: f32, text: &str, font: FontId, color: Color32) -> Rect {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(w.max(20.0));
    let g = p.layout_job(job);
    let r = Rect::from_min_size(at, g.size());
    p.galley(at, g, color);
    r
}

/// What matters is how many there are, not their size.
fn counted(k: Kind) -> bool {
    matches!(k, Kind::Empty | Kind::Sidecars)
}

/// Their lines say where the file that stays is, or the photo.
fn two_lines(k: Kind) -> bool {
    k.compared() || k == Kind::Sidecars
}

fn group_size(g: &cleanup::Group) -> String {
    if counted(g.kind) { crate::i18n::items(g.items.len()) } else { fs::format_size(g.bytes()) }
}

/// Actions that show something else, so a page in front of it closes.
pub(super) fn leaves(a: &Action) -> bool {
    matches!(
        a,
        Action::Navigate(_)
            | Action::ApplyView(_)
            | Action::ShowRecent
            | Action::ShowStarred
            | Action::FocusSearch
            | Action::StartSearch
            | Action::SetFilter(_)
            | Action::SetView(_)
            | Action::ToggleSplit
            | Action::OpenSplit
            | Action::Compare
            | Action::FocusPane(_)
    )
}

/// Actions on the files behind a page, which can't be seen.
pub(super) fn about_files(a: &Action) -> bool {
    matches!(
        a,
        Action::Up
            | Action::Forward
            | Action::LeftKey
            | Action::Copy
            | Action::Cut
            | Action::Paste(_)
            | Action::Rename
            | Action::Delete { .. }
            | Action::NewFolder(_)
            | Action::NewTextFile(_)
            | Action::Compress
            | Action::Extract { .. }
            | Action::ExtractDialog
            | Action::SendNearby
            | Action::CopySelectedPaths
            | Action::PropertiesOfSelection
            | Action::ShellMenu
            | Action::StartDrag(_)
            | Action::ToggleStar
            | Action::FolderColor(_)
            | Action::SelectAll
            | Action::SelectPatternDialog
            | Action::SelectPattern { .. }
            | Action::InvertSelection
            | Action::MarkCursor { .. }
            | Action::ToggleSelectionMode
            | Action::CopyToOther { .. }
            | Action::SortPicker
    )
}

impl App {
    pub(super) fn all_drives(&mut self) -> Vec<PathBuf> {
        let root = fs::root();
        if cfg!(windows) {
            self.loader.get(&root).map(|l| l.entries.iter().map(|e| e.path.clone()).collect()).unwrap_or_default()
        } else {
            platform_drives(&root)
        }
    }

    /// Built-in drives are ticked to begin with. Cloud drives show up as local
    /// ones with a simple format (Google Drive) or as "fuse" mounts; comparing
    /// their files would download them.
    fn scanned_by_default(&self, d: &Path) -> bool {
        self.drives.get(d).is_some_and(|i| {
            i.kind == DriveKind::Local && !i.format.starts_with("fuse.") && !(cfg!(windows) && i.format.starts_with("FAT"))
        })
    }

    fn drive_ticked(&self, d: &Path) -> bool {
        match &self.cleanup.picked {
            Some(p) => p.contains(d),
            None => self.scanned_by_default(d),
        }
    }

    fn cleanup_place(&self) -> (PathBuf, Option<String>) {
        (self.current_dir(), self.search.as_ref().map(|s| s.title.clone().unwrap_or_else(|| s.query.clone())))
    }

    /// Show the page; with a drive, that one is the only one ticked.
    pub(super) fn cleanup_open(&mut self, drive: Option<PathBuf>) {
        // There is one page: it moves here from the tab that had it.
        self.tabs.iter_mut().for_each(|t| t.cleanup = false);
        self.cleanup.over = Some(self.cleanup_place());
        self.cleanup.open = true;
        self.usage.open = false;
        self.cleanup.review = None;
        self.cleanup.at = None;
        self.quick_look = None;
        if let Some(d) = drive {
            self.cleanup.picked = Some(HashSet::from([d]));
        }
        let c = &mut self.cleanup;
        if !std::mem::replace(&mut c.asked_last, true) && c.report.is_none() && c.scan.is_none() {
            c.last = background(&self.ctx, || Last::load(&cleanup_memory::dir()?));
        }
    }

    /// The lists from before the app was closed are read.
    fn cleanup_last(&mut self, l: Last) {
        let c = &mut self.cleanup;
        c.picked.get_or_insert_with(|| l.roots.iter().cloned().collect());
        c.places = Places { network: l.network, ..Places::system(l.roots, l.drives) };
        c.report = Some(l.report);
        c.rev += 1;
        let places = c.places.clone();
        c.trash = background(&self.ctx, move || cleanup::safe_groups(&places, &Progress::default(), SystemTime::now()));
    }

    /// Save the lists a moment after they changed.
    fn cleanup_save(&mut self) {
        const QUIET: Duration = Duration::from_secs(2);
        let c = &mut self.cleanup;
        if c.saving.as_ref().is_some_and(|rx| !matches!(rx.try_recv(), Err(crossbeam_channel::TryRecvError::Empty))) {
            c.saving = None;
        }
        let Some(t) = c.unsaved else { return };
        if t.elapsed() < QUIET || c.saving.is_some() {
            self.ctx.request_repaint_after(QUIET);
            return;
        }
        c.unsaved = None;
        if let (Some(l), Some(dir)) = (c.to_save(), cleanup_memory::dir()) {
            c.saving = background(&self.ctx, move || l.save(&dir));
        }
    }

    /// The app closes.
    pub(super) fn cleanup_exit(&mut self) {
        if (self.cleanup.unsaved.is_some() || self.cleanup.saving.is_some())
            && let (Some(l), Some(dir)) = (self.cleanup.to_save(), cleanup_memory::dir())
        {
            l.save(&dir);
        }
    }

    /// Actions while the page is in front. The files behind it can't be seen,
    /// so nothing may act on them. True: the action is dealt with.
    pub(super) fn cleanup_gate(&mut self, a: &Action) -> bool {
        if !self.cleanup.open {
            return false;
        }
        match (a, &mut self.cleanup.review) {
            (Action::SortPicker, Some(v)) => {
                v.open_sort = true;
                return true;
            }
            (Action::FocusSearch, Some(v)) => {
                v.find = true;
                return true;
            }
            _ => {}
        }
        match a {
            Action::Back => {
                self.cleanup_back();
                true
            }
            Action::Refresh => {
                self.cleanup_scan();
                true
            }
            Action::CloseTab(k) if *k == self.tab => {
                self.cleanup.open = false;
                true
            }
            a if leaves(a) => {
                self.cleanup.open = false;
                false
            }
            a => about_files(a),
        }
    }

    /// One step back: from a group to the first page, from there to the files.
    fn cleanup_back(&mut self) {
        let c = &mut self.cleanup;
        match c.review.take() {
            Some(r) => {
                c.at = Some(Stop::Card(r.kind));
                c.reveal = true;
            }
            None => c.open = false,
        }
    }

    fn cleanup_scan(&mut self) {
        let drives = self.all_drives();
        let roots: Vec<PathBuf> = drives.iter().filter(|d| self.drive_ticked(d)).cloned().collect();
        if self.cleanup.busy() || roots.is_empty() {
            return;
        }
        let mut places = Places::system(roots, drives);
        places.network = places.roots.iter().filter(|d| self.drives.get(d).is_some_and(|i| i.kind == DriveKind::Network)).cloned().collect();
        let progress = Arc::new(Progress::default());
        let (p, pr) = (places.clone(), progress.clone());
        let c = &mut self.cleanup;
        if let Some(rx) = background(&self.ctx, move || cleanup::scan(&p, &pr, &Memory::open(cleanup_memory::dir()), SystemTime::now())) {
            c.scan = Some(Scan { progress, clock: Clock::default(), places, rx });
            (c.report, c.review, c.swept, c.armed) = (None, None, None, None);
            c.removed.clear();
            // An answer about the lists before is of no use to the new ones.
            (c.trash, c.last) = (None, None);
            if !c.checking.is_empty() {
                self.status = Some((tr!("Stopped, so nothing was removed. What was compared so far is remembered").to_owned(), false));
            }
            c.checking.clear();
            self.cleanup_note_going();
        }
    }

    /// Put a log of what was found on the clipboard.
    fn cleanup_log(&mut self) {
        let c = &mut self.cleanup;
        let Some(r) = c.report.clone().filter(|_| c.log.is_none()) else { return };
        let (places, known) = (c.places.clone(), c.known.clone());
        // Asks the drives what they are, which can take a moment.
        c.log = background(&self.ctx, move || crate::cleanup_log::text(&r, &places, &known));
    }

    /// What goes on here and can't be seen on the page now, for the panel with
    /// the file operations. The comparison before a removal is always there: it
    /// is the first part of the removal, and can take longer than the rest.
    pub(super) fn cleanup_work(&mut self) -> Vec<Work> {
        let c = &mut self.cleanup;
        let page = c.open && c.review.is_none();
        let mut out = Vec::new();
        for k in &mut c.checking {
            // Most lists need only a glance: that isn't worth a flicker.
            if !k.kind.compared() && k.since.elapsed() < Duration::from_millis(700) {
                continue;
            }
            let st = k.progress.status();
            let left = k.clock.update(&st, Instant::now());
            out.push(Work {
                title: trf!("Comparing before removing: {}", crate::i18n::items(k.items.len())),
                part: left.map(|_| k.clock.fraction),
                info: left.map(|l| super::nearby_ui::time_left(l.as_secs_f64())).unwrap_or_default(),
                current: st.folder.display().to_string(),
                stop: Some(Action::CleanupStop(Some(k.id))),
            });
        }
        if let Some((done, all, _)) = c.sweep.as_ref().filter(|_| !page) {
            let done = done.load(Ordering::Relaxed);
            out.push(Work {
                title: trf!("Deleting for good: {}", crate::i18n::items(*all)),
                part: Some(done as f32 / (*all).max(1) as f32),
                info: String::new(),
                current: String::new(),
                stop: None,
            });
        }
        if let Some(s) = c.scan.as_mut().filter(|_| !page) {
            let st = s.progress.status();
            let left = s.clock.update(&st, Instant::now());
            let step = match st.step {
                Step::Listing => 1,
                Step::Sampling => 2,
                Step::Comparing => 3,
            };
            out.push(Work {
                title: trf!("Clean up scan, step {step} of 3"),
                part: left.map(|_| s.clock.fraction),
                info: left.map(|l| super::nearby_ui::time_left(l.as_secs_f64())).unwrap_or_default(),
                current: st.folder.display().to_string(),
                stop: Some(Action::CleanupStop(None)),
            });
        }
        out
    }

    /// Stop the comparison with this number, or the scan.
    pub(super) fn cleanup_stop_work(&mut self, id: Option<u64>) {
        match id {
            Some(id) => self.cleanup.checking.iter().filter(|c| c.id == id).for_each(|c| c.progress.stop()),
            None => self.cleanup_stop(),
        }
    }

    /// Stop all removals that still compare.
    pub(super) fn cleanup_stop_checks(&mut self) {
        self.cleanup.checking.iter().for_each(|c| c.progress.stop());
    }

    fn cleanup_stop(&mut self) {
        if let Some(s) = &self.cleanup.scan {
            s.progress.stop();
        }
    }

    /// Clear the ticked safe groups: the first press asks, the second does it.
    fn cleanup_clean(&mut self) {
        let c = &mut self.cleanup;
        if c.busy() {
            return;
        }
        if c.armed.take().is_none_or(|t| t.elapsed() > ARMED_FOR) {
            c.armed = Some(Instant::now());
            return;
        }
        let items: Vec<(Kind, Item)> = c
            .report
            .iter()
            .flat_map(|r| &r.groups)
            .filter(|g| g.kind.safe() && !c.off.contains(&g.kind))
            .flat_map(|g| g.items.iter().map(|i| (g.kind, i.clone())))
            .collect();
        if items.is_empty() {
            return;
        }
        let done = Arc::new(AtomicUsize::new(0));
        let (n, d) = (items.len(), done.clone());
        c.swept = None;
        c.sweep = background(&self.ctx, move || cleanup::sweep(&items, &d, SystemTime::now())).map(|rx| (done, n, rx));
    }

    /// Send the ticked items of the open group to the Recycle Bin.
    fn cleanup_remove(&mut self) {
        // Nothing is under way or asked any more: what is left of it stays.
        if self.ops.jobs.is_empty() && self.dialog.is_none() && self.ask_delete.is_empty() {
            self.cleanup.pending.clear();
        }
        let (Some(r), Some(v)) = (&self.cleanup.report, &self.cleanup.review) else { return };
        let kind = v.kind;
        let c = &self.cleanup;
        let mut items: Vec<Item> = r.group(kind).iter().flat_map(|g| &g.items).filter(|i| i.ticked && !c.going.contains(&i.path)).cloned().collect();
        if items.is_empty() {
            return;
        }
        if kind == Kind::Sidecars {
            self.cleanup_reunite(items);
            return;
        }
        // Of a set of copies one must stay, also when they go in several
        // rounds: neither the one that another round relies on, nor one that
        // relies on a file that is leaving.
        let before = items.len();
        let leaving = c.checking.iter().flat_map(|k| &k.items).chain(c.pending.iter().map(|p| &p.2));
        let (gone, needed): (HashSet<&PathBuf>, HashSet<Option<&PathBuf>>) = leaving.map(|i| (&i.path, i.keep.as_ref().map(|k| &k.path))).unzip();
        items.retain(|i| !needed.contains(&Some(&i.path)) && !i.keep.as_ref().is_some_and(|k| gone.contains(&k.path)));
        if items.len() < before {
            self.status = Some((trf!("Left alone for now, because another copy is being removed: {}", crate::i18n::items(before - items.len())), true));
        }
        if items.is_empty() {
            return;
        }
        let sent = items.clone();
        let progress = Arc::new(Progress::default());
        let (places, pr, known) = (self.cleanup.places.clone(), progress.clone(), self.cleanup.known.clone());
        let rx = background(&self.ctx, move || cleanup::still_true(items, &places, &pr, &known));
        self.cleanup.next_check += 1;
        let id = self.cleanup.next_check;
        self.cleanup.checking.extend(rx.map(|rx| Check { id, since: Instant::now(), kind, items: sent, progress, clock: Clock::default(), rx }));
        self.cleanup_note_going();
    }

    /// Move edits (XMP) next to their photos.
    fn cleanup_reunite(&mut self, mut items: Vec<Item>) {
        // One for each photo: the last edits, if several are ticked.
        items.sort_by_key(|i| std::cmp::Reverse(i.modified));
        let place = |i: &Item| crate::sidecars::beside(&i.name, &i.keep.as_ref()?.path);
        let on_way: HashSet<PathBuf> = self.cleanup.pending.iter().filter(|p| p.1 == Kind::Sidecars && self.ops.active(p.0)).filter_map(|p| place(&p.2)).collect();
        let mut to = on_way;
        let before = items.len();
        items.retain(|i| place(i).is_some_and(|p| to.insert(p)));
        if items.len() < before {
            self.status = Some((trf!("Left alone, because newer edits go to the same photo: {}", crate::i18n::items(before - items.len())), true));
        }
        let beside = items.iter().filter_map(|i| Some(crate::ops::Beside { from: i.path.clone(), to: place(i)?, over: i.clash })).collect::<Vec<_>>();
        if beside.is_empty() {
            return;
        }
        let again: HashSet<&PathBuf> = items.iter().map(|i| &i.path).collect();
        self.cleanup.pending.retain(|p| !again.contains(&p.2.path));
        let id = self.ops.submit(Op::Reunite { items: beside });
        self.cleanup.pending.extend(items.into_iter().map(|i| (id, Kind::Sidecars, i)));
        self.cleanup_note_going();
    }

    /// Bring up to date what is on its way to the Recycle Bin.
    fn cleanup_note_going(&mut self) {
        let c = &mut self.cleanup;
        let checked = c.checking.iter().flat_map(|k| &k.items);
        let sent = c.pending.iter().filter(|p| self.ops.active(p.0)).map(|p| &p.2);
        c.going = checked.chain(sent).map(|i| i.path.clone()).collect();
    }

    /// File operations ended: take out what is gone, put back what Undo
    /// returned, and see what is in the Recycle Bin now.
    /// `job` is the one that ended, `asked` what it can only delete for good.
    pub(super) fn cleanup_ops_done(&mut self, job: u64, asked: &[PathBuf]) {
        let gone = |p: &Path| p.symlink_metadata().is_err();
        let asked: HashSet<&PathBuf> = asked.iter().collect();
        let c = &mut self.cleanup;
        if c.pending.is_empty() && c.removed.is_empty() {
            return;
        }
        // What other jobs still work on is for later.
        let ops = &self.ops;
        let (ended, mut rest): (Vec<_>, Vec<_>) = std::mem::take(&mut c.pending).into_iter().partition(|p| !ops.active(p.0));
        let mut out = Vec::new();
        for p in ended {
            if gone(&p.2.path) {
                out.push((p.1, p.2));
            } else if p.0 != job || asked.contains(&p.2.path) {
                // May still go: where there is no Trash, the user is asked first.
                rest.push(p);
            }
        }
        c.pending = rest;
        self.cleanup_note_going();
        let c = &mut self.cleanup;
        if c.report.is_none() {
            return;
        }
        let (still_gone, back): (Vec<_>, Vec<_>) = std::mem::take(&mut c.removed).into_iter().partition(|(_, i)| gone(&i.path));
        c.removed = still_gone;
        if out.is_empty() && back.is_empty() {
            return;
        }
        let paths = out.into_iter().map(|(_, i)| i.path).collect();
        let taken = c.drop_paths(&paths);
        c.removed.extend(taken);
        if let Some(r) = &mut c.report {
            for (k, i) in back {
                r.put_back(k, i);
            }
        }
        let places = c.places.clone();
        c.trash = background(&self.ctx, move || vec![(Kind::Trash, cleanup::trash_items(&places))]);
    }

    pub(super) fn cleanup_poll(&mut self) {
        if let Some(l) = self.cleanup.last.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.cleanup.last = None;
            l.into_iter().for_each(|l| self.cleanup_last(l));
        }
        self.cleanup_save();
        let c = &mut self.cleanup;
        if let Some(s) = c.scan.take() {
            match s.rx.try_recv() {
                Ok(r) => {
                    c.report = Some(r);
                    c.places = s.places;
                    c.changed();
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    self.ctx.request_repaint_after(Duration::from_millis(if c.open { 100 } else { 500 }));
                    c.scan = Some(s);
                }
                Err(_) => self.status = Some((tr!("The scan failed").to_owned(), true)),
            }
        }
        if let Some(sweep) = c.sweep.take() {
            match sweep.2.try_recv() {
                Ok(s) => {
                    c.drop_paths(&s.gone);
                    c.swept = Some(s);
                    self.drives.expire();
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    self.ctx.request_repaint_after(Duration::from_millis(100));
                    c.sweep = Some(sweep);
                }
                Err(_) => {}
            }
        }
        if let Some(items) = c.trash.as_ref().and_then(|rx| rx.try_recv().ok()) {
            c.trash = None;
            if let Some(r) = &mut c.report {
                for (k, items) in items {
                    r.set(k, items);
                }
                c.rev += 1;
            }
        }
        if let Some(t) = c.log.as_ref().and_then(|rx| rx.try_recv().ok()) {
            c.log = None;
            self.copy_text = Some(t);
            self.status = Some((tr!("The log is on the clipboard: paste it where you need it").to_owned(), false));
        }
        let mut checked = false;
        while let Some((k, Checked { fine: items, changed, differ, same_file, clash, along, stopped })) = c.checking.iter().enumerate().find_map(|(k, x)| Some((k, x.rx.try_recv().ok()?))) {
            let kind = c.checking.remove(k).kind;
            if let Some(r) = &mut c.report {
                r.trace.left_alone.extend(differ.iter().cloned());
                for i in r.group_mut(kind).into_iter().flat_map(|g| &mut g.items) {
                    if clash.contains_key(&i.path) {
                        (i.clash, i.decided, i.ticked) = (true, false, false);
                    }
                }
                for g in r.groups.iter().filter(|g| g.kind == kind) {
                    for i in &g.items {
                        if let (Some([mine, theirs]), Some(k)) = (clash.get(&i.path), &i.keep) {
                            r.trace.edits.extend(mine.map(|t| (i.path.clone(), t)));
                            r.trace.edits.extend(theirs.map(|t| (k.path.clone(), t)));
                        }
                    }
                }
            }
            if stopped {
                self.status = Some((tr!("Stopped, so nothing was removed. What was compared so far is remembered").to_owned(), false));
            } else if !clash.is_empty() && kind == Kind::RawJpg {
                self.status = Some((trf!("Left alone, because they have edits of their own (XMP): {}", crate::i18n::items(clash.len())), true));
                c.changed();
            } else if !clash.is_empty() {
                self.status = Some((trf!("Left alone, because their edits (XMP) differ from those of the photo that stays: {}. Click the one to keep", crate::i18n::items(clash.len())), true));
                c.changed();
            } else if !same_file.is_empty() {
                self.status = Some((trf!("Left alone, because it is the file that stays, reached by another path: {}", crate::i18n::items(same_file.len())), true));
            } else if !differ.is_empty() {
                self.status = Some((trf!("Not the same after all, so left alone: {}", crate::i18n::items(differ.len())), true));
            } else if changed > 0 {
                self.status = Some((trf!("Changed since the scan, so left alone: {}", crate::i18n::items(changed)), true));
            }
            for gone in [&same_file, &differ] {
                if !stopped && !gone.is_empty() {
                    c.drop_paths(gone);
                }
            }
            if !items.is_empty() {
                // Each photo together with its edits, so that both come back with Undo.
                let paths: Vec<PathBuf> = items.iter().map(|i| i.path.clone()).chain(along).collect();
                let again: HashSet<&PathBuf> = paths.iter().collect();
                c.pending.retain(|p| !again.contains(&p.2.path));
                let id = self.ops.submit(Op::Trash { paths });
                c.pending.extend(items.into_iter().map(|i| (id, kind, i)));
            }
            checked = true;
        }
        if !self.cleanup.checking.is_empty() {
            self.ctx.request_repaint_after(Duration::from_millis(200));
        }
        if checked {
            self.cleanup_note_going();
        }
        if self.cleanup.open {
            let place = self.cleanup_place();
            if self.cleanup.over.get_or_insert_with(|| place.clone()) != &place {
                self.cleanup.open = false;
            }
        }
    }

    /// The file under the cursor in a group, for the preview.
    pub(super) fn cleanup_entry(&self) -> Option<Entry> {
        let v = self.cleanup.review.as_ref()?;
        let g = self.cleanup.report.as_ref()?.group(v.kind)?;
        match v.rows.get(v.cursor)? {
            Row::Item(k) => g.items.get(*k).map(as_entry),
            Row::Set(k) => g.items.get(*v.sets.get(*k)?.first()?).map(|i| as_entry(&stays(i))),
            Row::Folder(_) => None,
        }
    }

    /// Open the folder the cursor is on, or close it or the one around it.
    /// False when there is nothing to open or close.
    fn cleanup_fold(&mut self, open: bool) -> bool {
        let Some(v) = &mut self.cleanup.review else { return false };
        // The line of the folder is above its items.
        let line = (0..=v.cursor.min(v.rows.len().saturating_sub(1))).rev().find_map(|r| match v.rows.get(r) {
            Some(Row::Folder(k)) => Some((r, *k)),
            _ => None,
        });
        let Some((row, k)) = line else { return false };
        if v.unfolded.contains(&v.folders[k].path) == open {
            return false;
        }
        v.fold(k);
        (v.cursor, v.anchor, v.reveal) = (row, row, true);
        true
    }

    pub(super) fn cleanup_step(&mut self, step: isize) {
        if let Some(v) = &mut self.cleanup.review
            && !v.rows.is_empty()
        {
            v.cursor = step_pos(step, Some(v.cursor), v.rows.len());
            v.anchor = v.cursor;
            v.reveal = true;
        }
    }

    /// The order of the list that is showing.
    /// The first level of it, and how many more there are.
    pub(super) fn cleanup_sort(&self) -> Option<(ResultSort, bool, usize)> {
        self.cleanup.review.as_ref().filter(|_| self.cleanup.open).map(|v| {
            let l = v.levels();
            (l[0].0, l[0].1, l.len() - 1)
        })
    }

    /// Tick or untick the rows `from..=to` of the open group.
    fn cleanup_tick(&mut self, from: usize, to: usize, on: Option<bool>) {
        let c = &mut self.cleanup;
        let (Some(r), Some(v)) = (&mut c.report, &c.review) else { return };
        let Some(g) = r.group_mut(v.kind) else { return };
        let kind = v.kind;
        for row in from.min(to)..=from.max(to) {
            let these = v.at(row);
            let many = from != to || these.len() > 1;
            // A folder with some of its files ticked gets all of them ticked.
            let on = on.unwrap_or_else(|| !these.iter().all(|&k| g.items.get(k).is_none_or(|i| i.ticked || !i.can_go(kind, many) || c.going.contains(&i.path))));
            for &k in these {
                if let Some(i) = g.items.get_mut(k).filter(|i| !c.going.contains(&i.path) && (!on || i.can_go(kind, many))) {
                    i.ticked = on;
                }
            }
        }
        c.unsaved = Some(Instant::now());
    }

    /// Tick what isn't, and untick the rest, of what the list shows.
    fn cleanup_invert(&mut self) {
        let c = &mut self.cleanup;
        let (Some(r), Some(v)) = (&mut c.report, &c.review) else { return };
        let Some(g) = r.group_mut(v.kind) else { return };
        for &k in &v.items {
            if let Some(i) = g.items.get_mut(k).filter(|i| !c.going.contains(&i.path) && (i.ticked || i.can_go(v.kind, true))) {
                i.ticked = !i.ticked;
            }
        }
        c.unsaved = Some(Instant::now());
    }

    /// These files stay, and the other copies in their sets are ticked.
    fn cleanup_stay(&mut self, paths: HashSet<PathBuf>) -> usize {
        let c = &mut self.cleanup;
        let paths = paths.into_iter().filter(|p| !c.going.contains(p)).collect();
        let n = c.report.as_mut().map_or(0, |r| r.stay(&paths));
        c.changed();
        // The lines stay where they are: jumping away on a choice would lose the place.
        if let Some(v) = &mut c.review
            && !v.sets.is_empty()
            && let Some(f) = &mut v.rows_for
        {
            f.0 = c.rev;
        }
        n
    }

    /// The number of a file was pressed: that one stays.
    fn cleanup_choose(&mut self, n: usize) {
        let c = &self.cleanup;
        let (Some(r), Some(v)) = (&c.report, &c.review) else { return };
        if v.kind != Kind::Duplicates {
            return;
        }
        let Some(g) = r.group(v.kind) else { return };
        let one = match v.rows.get(v.cursor) {
            Some(Row::Folder(_)) | None => return,
            Some(_) => v.at(v.cursor)[0],
        };
        let Some((_, i)) = set_of(&g.items, one).into_iter().nth(n) else { return };
        let on = matches!(v.rows[v.cursor], Row::Set(_));
        if self.cleanup_stay(HashSet::from([i.path])) > 0 && on {
            self.cleanup_step(1);
        }
    }

    fn cleanup_press(&mut self, s: Stop) {
        self.cleanup.at = Some(s.clone());
        match s {
            Stop::Drive(d) => {
                if self.cleanup.scan.is_some() {
                    return;
                }
                let mut set: HashSet<PathBuf> = self.all_drives().into_iter().filter(|d| self.drive_ticked(d)).collect();
                if !set.remove(&d) {
                    set.insert(d);
                }
                self.cleanup.picked = Some(set);
            }
            Stop::Scan if self.cleanup.scan.is_some() => self.cleanup_stop(),
            Stop::Scan => self.cleanup_scan(),
            Stop::Log => self.cleanup_log(),
            Stop::Safe(k) => {
                self.cleanup.armed = None;
                if !self.cleanup.off.remove(&k) {
                    self.cleanup.off.insert(k);
                }
            }
            Stop::Clean => self.cleanup_clean(),
            Stop::Card(k) => self.cleanup.review = Some(Review::new(k)),
        }
    }

    pub(super) fn cleanup_keys(&mut self, ctx: &egui::Context) {
        // An open menu has the keyboard: Esc closes only that.
        if egui::Popup::is_any_open(ctx) {
            return;
        }
        let keys = self.keymap.clone();
        let mut acts = Vec::new();
        let mut moves: Vec<(Key, bool)> = Vec::new();
        let mut number = None;
        let (mut press, mut enter, mut esc, mut all, mut invert, mut delete) = (false, false, false, false, false, false);
        let mut typed = String::new();
        ctx.input_mut(|i| {
            use keymap::Command as C;
            if keys.pressed(i, C::Undo) {
                acts.push(Action::Undo);
            }
            esc = keys.pressed(i, C::Back)
                | i.consume_key(Modifiers::NONE, Key::Escape)
                | i.consume_key(Modifiers::NONE, Key::Backspace);
            all = keys.pressed(i, C::SelectAll);
            invert = keys.pressed(i, C::InvertSelection);
            delete = keys.pressed(i, C::Delete);
            if let Some(v) = &mut self.cleanup.review {
                v.open_sort |= keys.pressed(i, C::SortMenu);
                for (cmd, by) in [
                    (C::SortName, ResultSort::Name),
                    (C::SortDate, ResultSort::Modified),
                    (C::SortType, ResultSort::Kind),
                    (C::SortSize, ResultSort::Size),
                ] {
                    if keys.pressed(i, cmd) {
                        v.sort_by(by);
                    }
                }
            }
            enter = i.consume_key(Modifiers::NONE, Key::Enter);
            press = i.consume_key(Modifiers::NONE, Key::Space);
            for k in [Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight, Key::PageUp, Key::PageDown, Key::Home, Key::End] {
                if i.consume_key(Modifiers::SHIFT, k) {
                    moves.push((k, true));
                }
                if i.consume_key(Modifiers::NONE, k) {
                    moves.push((k, false));
                }
            }
            for (n, k) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9].into_iter().enumerate() {
                if i.consume_key(Modifiers::NONE, k) {
                    number = Some(n);
                }
            }
            if !press && number.is_none() {
                typed = typed_filter(i);
            }
            // Nothing typed here is meant for the files behind the page.
            i.events.retain(|e| !matches!(e, egui::Event::Text(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_)));
        });
        for a in acts {
            self.apply(a);
        }
        if esc {
            // As in folders: first the filter goes.
            if let Some(v) = self.cleanup.review.as_mut().filter(|v| !v.query.is_empty()) {
                v.query.clear();
            } else if self.cleanup.scan.is_some() && self.cleanup.review.is_none() {
                self.cleanup_stop();
            } else {
                self.cleanup_back();
            }
            return;
        }
        if let Some(v) = &mut self.cleanup.review
            && !typed.is_empty()
        {
            // Typing starts a filter, as in folders.
            v.query.push_str(&typed);
            v.find = true;
        }
        if let Some(v) = &self.cleanup.review {
            let (page, last) = (v.page as isize, v.rows.len().saturating_sub(1));
            for (k, shift) in moves {
                let step = match k {
                    Key::ArrowUp => -1,
                    Key::ArrowDown => 1,
                    Key::PageUp => -page,
                    Key::PageDown => page,
                    Key::Home => isize::MIN,
                    Key::End => isize::MAX,
                    Key::ArrowLeft | Key::ArrowRight if !shift && self.cleanup_fold(k == Key::ArrowRight) => return,
                    Key::ArrowLeft if !shift => {
                        self.cleanup_back();
                        return;
                    }
                    _ => continue,
                };
                let from = self.cleanup.review.as_ref().map_or(0, |v| v.cursor);
                self.cleanup_step(step);
                if shift {
                    let to = self.cleanup.review.as_ref().map_or(0, |v| v.cursor);
                    self.cleanup_tick(from, to, Some(true));
                }
            }
            if let Some(n) = number {
                self.cleanup_choose(n);
            }
            let at = self.cleanup.review.as_ref().map_or(0, |v| v.cursor);
            if press {
                self.cleanup_tick(at, at, None);
            }
            if all {
                let on = !self.cleanup_all_ticked();
                self.cleanup_tick(0, last, Some(on));
            }
            if invert {
                self.cleanup_invert();
            }
            if delete {
                self.cleanup_remove();
            }
            if enter {
                let v = self.cleanup.review.as_mut();
                match v.as_ref().and_then(|v| v.rows.get(v.cursor)).copied() {
                    Some(Row::Folder(k)) => v.into_iter().for_each(|v| v.fold(k)),
                    _ => self.apply(Action::QuickLook),
                }
            }
            return;
        }
        for (k, _) in moves {
            self.cleanup_move(k);
        }
        if press || enter {
            let at = self.cleanup.at.clone().filter(|s| self.cleanup.stops.iter().any(|x| x.1 == *s));
            self.cleanup_press(at.unwrap_or(Stop::Scan));
        }
    }

    /// Arrow keys on the first page.
    fn cleanup_move(&mut self, k: Key) {
        let c = &mut self.cleanup;
        let Some(at) = c.at.as_ref().and_then(|s| c.stops.iter().position(|x| x.1 == *s)) else {
            c.at = c.stops.first().map(|s| s.1.clone());
            c.reveal = true;
            return;
        };
        let to = match k {
            Key::ArrowLeft => at.saturating_sub(1),
            Key::ArrowRight => at + 1,
            Key::Home | Key::PageUp => 0,
            Key::End | Key::PageDown => usize::MAX,
            _ => {
                let (down, here) = (k == Key::ArrowDown, c.stops[at].0);
                let nearest = c
                    .stops
                    .iter()
                    .enumerate()
                    .filter(|(_, (r, _))| if down { r.top() >= here.bottom() - 1.0 } else { r.bottom() <= here.top() + 1.0 })
                    .min_by(|a, b| {
                        let far = |r: &Rect| {
                            let y = if down { r.top() - here.bottom() } else { here.top() - r.bottom() };
                            // The closest row first, then what is right above or below.
                            (y / 8.0).round() * 10_000.0 + (r.center().x - here.center().x).abs()
                        };
                        far(&a.1.0).total_cmp(&far(&b.1.0))
                    });
                nearest.map_or(at, |(k, _)| k)
            }
        };
        c.at = c.stops.get(to.min(c.stops.len() - 1)).map(|s| s.1.clone());
        c.reveal = true;
    }

    fn cleanup_all_ticked(&self) -> bool {
        let c = &self.cleanup;
        let (Some(r), Some(v)) = (&c.report, &c.review) else { return false };
        r.group(v.kind).is_some_and(|g| v.items.iter().all(|&k| g.items.get(k).is_some_and(|i| i.ticked || !i.can_go(v.kind, true) || c.going.contains(&i.path))))
    }

    // ------------------------------------------------------------------
    // Drawing

    pub(super) fn cleanup_view(&mut self, ui: &mut Ui) {
        let full = ui.available_rect_before_wrap();
        ui.painter().rect_filled(full, 0.0, self.pal.over_sheet());
        // The group is empty now: back to the others.
        if let Some(k) = self.cleanup.review.as_ref().map(|v| v.kind)
            && self.cleanup.report.as_ref().is_none_or(|r| r.group(k).is_none())
        {
            self.cleanup.review = None;
        }
        let mut body = ui.new_child(egui::UiBuilder::new().max_rect(full).layout(egui::Layout::top_down(egui::Align::Min)));
        body.set_clip_rect(full.intersect(ui.clip_rect()));
        if self.cleanup.review.is_some() {
            self.cleanup_review(&mut body, full);
        } else {
            self.cleanup_overview(&mut body, full);
        }
    }

    /// A place for the keyboard: remembers where it is and draws the ring.
    fn cleanup_stop_at(&mut self, ui: &Ui, rect: Rect, s: Stop) {
        if self.cleanup.at.as_ref() == Some(&s) {
            ui.painter().rect_stroke(rect.expand(2.0), self.pal.r + 2.0, Stroke::new(1.5, self.pal.accent), egui::StrokeKind::Outside);
            if std::mem::take(&mut self.cleanup.reveal) {
                ui.scroll_to_rect(rect.expand(theme::SP_L), None);
            }
        }
        self.cleanup.stops.push((rect, s));
    }

    fn cleanup_overview(&mut self, ui: &mut Ui, full: Rect) {
        let pal = self.pal;
        let drives = self.all_drives();
        self.drives.refresh(&drives);
        self.cleanup.stops.clear();
        let mut pressed: Option<Stop> = None;
        let pad = theme::SP_XL.min(full.width() * 0.04);
        egui::ScrollArea::vertical().id_salt("cleanup_scroll").auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(pad as i8, theme::SP_L as i8)).show(ui, |ui| {
                ui.set_max_width((full.width() - 2.0 * pad - 8.0).clamp(200.0, 1000.0));
                ui.spacing_mut().item_spacing = vec2(theme::SP_S, theme::SP_XS);
                ui.label(RichText::new(tr!("Clean up")).font(theme::heading(theme::TEXT_XL + 4.0)).color(pal.text));
                ui.add(
                    egui::Label::new(
                        RichText::new(tr!(
                            "Finds duplicates, large files and other things that take up space. Programs, system folders and hidden folders are left out."
                        ))
                        .color(pal.muted),
                    )
                    .wrap(),
                );
                ui.add_space(theme::SP_M);
                self.cleanup_drives(ui, &drives, &mut pressed);
                ui.add_space(theme::SP_S);
                self.cleanup_scan_row(ui, &drives, &mut pressed);
                if self.cleanup.report.is_some() {
                    ui.add_space(theme::SP_L);
                    self.cleanup_safe(ui, &mut pressed);
                    ui.add_space(theme::SP_L);
                    self.cleanup_cards(ui, &mut pressed);
                    self.cleanup_nothing(ui);
                }
                ui.add_space(theme::SP_L);
            });
        });
        if let Some(s) = pressed {
            self.cleanup_press(s);
            // The ring is for the keyboard.
            self.cleanup.at = None;
        }
    }

    fn cleanup_drives(&mut self, ui: &mut Ui, drives: &[PathBuf], pressed: &mut Option<Stop>) {
        let pal = self.pal;
        let scanning = self.cleanup.scan.is_some();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(theme::SP_S);
            for d in drives {
                let on = match &self.cleanup.scan {
                    Some(s) => s.places.roots.contains(d),
                    None => self.drive_ticked(d),
                };
                let info = self.drives.get(d).cloned();
                let w = 236.0f32.min(ui.max_rect().width());
                let (rect, resp) = ui.allocate_exact_size(vec2(w, 48.0), if scanning { Sense::hover() } else { Sense::click() });
                let p = ui.painter();
                p.rect_filled(rect, pal.r, if on { pal.tint(0.14) } else if resp.hovered() && !scanning { pal.hover } else { pal.chrome });
                p.rect_stroke(rect, pal.r, Stroke::new(1.0, if on { pal.accent } else { pal.border }), egui::StrokeKind::Inside);
                tick_box(p, &pal, rect.left_center() + vec2(18.0, 0.0), on, pal.accent);
                let x = rect.left() + 36.0;
                let room = rect.right() - theme::SP_S - x;
                line(p, egui::pos2(x, rect.top() + 7.0), room, &platform_drive_name(d), FontId::proportional(theme::TEXT_M), pal.text);
                let (text, color) = match &info {
                    Some(i) if i.total > 0 => (
                        trf!("{} free of {}", fs::format_size(i.free), fs::format_size(i.total)),
                        if i.nearly_full() { drives_ui::FULL } else { pal.muted },
                    ),
                    Some(i) => (i.kind.label().to_owned(), pal.muted),
                    None => (String::new(), pal.muted),
                };
                line(p, egui::pos2(x, rect.top() + 26.0), room, &text, FontId::proportional(theme::TEXT_S), color);
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, !scanning, on, platform_drive_name(d)));
                if resp.on_hover_text(d.display().to_string()).clicked() {
                    *pressed = Some(Stop::Drive(d.clone()));
                }
                self.cleanup_stop_at(ui, rect, Stop::Drive(d.clone()));
            }
        });
        if !scanning && drives.iter().any(|d| self.drive_ticked(d) && self.drives.answered(d) && !self.scanned_by_default(d)) {
            ui.add(
                egui::Label::new(
                    RichText::new(tr!("To find duplicates, parts of files are read. Before a copy is removed, both files are read in full. On network and cloud drives that means downloading them."))
                        .size(theme::TEXT_S)
                        .color(pal.muted),
                )
                .wrap(),
            );
        }
    }

    fn cleanup_scan_row(&mut self, ui: &mut Ui, drives: &[PathBuf], pressed: &mut Option<Stop>) {
        let pal = self.pal;
        let any = drives.iter().any(|d| self.drive_ticked(d));
        let running = self.cleanup.scan.as_mut().map(|s| {
            let st = s.progress.status();
            let left = s.clock.update(&st, Instant::now());
            (st, left, s.clock.fraction, s.progress.files.load(Ordering::Relaxed))
        });
        ui.horizontal(|ui| {
            let text = match (&running, &self.cleanup.report) {
                (Some(_), _) => tr!("Stop"),
                (None, Some(_)) => tr!("Scan again"),
                (None, None) => tr!("Scan"),
            };
            let enabled = running.is_some() || any && self.cleanup.sweep.is_none();
            let button = if running.is_some() { egui::Button::new(text) } else { primary_button(ui, text) };
            let r = ui.add_enabled(enabled, button.min_size(vec2(96.0, 30.0)));
            if r.clicked() {
                *pressed = Some(Stop::Scan);
            }
            self.cleanup_stop_at(ui, r.rect, Stop::Scan);
            if running.is_none() && self.cleanup.report.is_some() {
                let r = ui.add(egui::Button::new(tr!("Copy log")).min_size(vec2(0.0, 30.0)));
                let rect = r.rect;
                if r.on_hover_text(tr!("What was found, how, and which copy stays, as text to paste somewhere")).clicked() {
                    *pressed = Some(Stop::Log);
                }
                self.cleanup_stop_at(ui, rect, Stop::Log);
            }
            let note = |t: String| egui::Label::new(RichText::new(t).size(theme::TEXT_S).color(pal.muted)).truncate();
            if let Some((st, left, fraction, _)) = &running {
                ui.spinner();
                let mut t = match st.step {
                    Step::Listing => tr!("Step 1 of 3: looking through the folders"),
                    Step::Sampling => tr!("Step 2 of 3: comparing files of the same size"),
                    Step::Comparing => tr!("Step 3 of 3: taking a closer look at large files"),
                }
                .to_owned();
                if let Some(left) = left {
                    let left = super::nearby_ui::time_left(left.as_secs_f64());
                    t.push_str(&format!(" · {:.0}% · ", fraction * 100.0));
                    t.push_str(&if st.step == Step::Comparing { left } else { trf!("{left} in this step") });
                } else {
                    t.push_str(" · ");
                    t.push_str(tr!("Working out how long it takes…"));
                }
                ui.add(egui::Label::new(RichText::new(t).size(theme::TEXT_M).color(pal.text)).truncate());
            } else if let Some(r) = &self.cleanup.report {
                let n = crate::i18n::files(r.files as u64);
                let mut t = if r.stopped { trf!("Stopped after {n}: there may be more to find") } else { trf!("{n} checked") };
                if r.trace.remembered > 0 {
                    t.push_str(" · ");
                    t.push_str(&trf!("not read again, as nothing changed: {}", crate::i18n::files(r.trace.remembered as u64)));
                }
                if r.unread > 0 {
                    t.push_str(" · ");
                    t.push_str(&trf!("folders that could not be read: {}", r.unread));
                }
                if r.trace.started.is_some() {
                    t = format!("{} · {t}", fs::format_time(r.trace.started));
                }
                ui.add(note(t));
            } else if !any {
                ui.add(note(tr!("Pick at least one drive").to_owned()));
            }
        });
        if let Some((st, left, fraction, files)) = &running {
            ui.add_space(theme::SP_S);
            thin_bar(ui, &pal, if left.is_some() { *fraction } else { 0.0 }, ui.available_width(), pal.accent);
            ui.add_space(theme::SP_XS);
            let n = crate::i18n::files(*files as u64);
            let t = format!("{n} · {}", st.folder.display());
            ui.add(egui::Label::new(RichText::new(t).size(theme::TEXT_S).color(pal.muted)).truncate());
        }
    }

    /// What can go at once.
    fn cleanup_safe(&mut self, ui: &mut Ui, pressed: &mut Option<Stop>) {
        let pal = self.pal;
        let rows: Vec<(Kind, String, u64)> = self
            .cleanup
            .report
            .iter()
            .flat_map(|r| &r.groups)
            .filter(|g| g.kind.safe())
            .map(|g| (g.kind, group_size(g), g.bytes()))
            .collect();
        if self.cleanup.armed.is_some_and(|t| t.elapsed() > ARMED_FOR) {
            self.cleanup.armed = None;
        }
        egui::Frame::new()
            .fill(if pal.glass() { pal.pane } else { pal.chrome })
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(pal.r + 3.0)
            .inner_margin(egui::Margin::same(theme::SP_L as i8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(tr!("Safe to clean now")).size(theme::TEXT_L).color(pal.text));
                if let Some(s) = &self.cleanup.swept {
                    let mut t = trf!("Freed {}", fs::format_size(s.freed));
                    if s.failed > 0 {
                        t.push_str(" · ");
                        t.push_str(&trf!("In use, so left alone: {}", crate::i18n::items(s.failed)));
                    }
                    ui.label(RichText::new(t).color(pal.accent));
                }
                if rows.is_empty() {
                    ui.label(RichText::new(tr!("Nothing here, all clean.")).color(pal.muted));
                    return;
                }
                ui.add_space(theme::SP_XS);
                let sweeping = self.cleanup.sweep.is_some();
                let mut sum = 0;
                for (k, size, bytes) in rows {
                    let on = !self.cleanup.off.contains(&k);
                    if on {
                        sum += bytes;
                    }
                    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), if sweeping { Sense::hover() } else { Sense::click() });
                    let p = ui.painter();
                    if resp.hovered() && !sweeping {
                        p.rect_filled(rect, pal.r, pal.hover);
                    }
                    tick_box(p, &pal, rect.left_center() + vec2(14.0, 0.0), on, pal.accent);
                    let size = p.text(rect.right_center() - vec2(theme::SP_S, 0.0), Align2::RIGHT_CENTER, size, FontId::proportional(theme::TEXT_M), pal.text);
                    let x = rect.left() + 32.0;
                    let name = line(p, egui::pos2(x, rect.center().y - 8.0), size.left() - x - theme::SP_S, k.label(), FontId::proportional(theme::TEXT_M), pal.text);
                    let x = name.right() + theme::SP_M;
                    if size.left() - x > 120.0 {
                        line(p, egui::pos2(x, rect.center().y - 7.0), size.left() - x - theme::SP_M, k.hint(), FontId::proportional(theme::TEXT_S), pal.muted);
                    }
                    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, !sweeping, on, k.label()));
                    if resp.on_hover_text(k.hint()).clicked() {
                        *pressed = Some(Stop::Safe(k));
                    }
                    self.cleanup_stop_at(ui, rect, Stop::Safe(k));
                }
                ui.add_space(theme::SP_S);
                if let Some((done, all, _)) = &self.cleanup.sweep {
                    let done = done.load(Ordering::Relaxed);
                    labeled_bar(ui, &pal, done as f32 / (*all).max(1) as f32, &format!("{done} / {all}"), ui.available_width().min(420.0), pal.accent);
                    return;
                }
                ui.horizontal(|ui| {
                    let size = fs::format_size(sum);
                    let armed = self.cleanup.armed.is_some();
                    let b = if armed {
                        ui.ctx().request_repaint_after(ARMED_FOR);
                        egui::Button::new(RichText::new(trf!("Delete {size} for good? Click again")).color(Color32::WHITE)).fill(drives_ui::FULL)
                    } else {
                        primary_button(ui, &trf!("Clean {size}"))
                    };
                    let r = ui.add_enabled(sum > 0 && !self.cleanup.busy(), b.min_size(vec2(96.0, 30.0)));
                    if r.clicked() {
                        *pressed = Some(Stop::Clean);
                    }
                    self.cleanup_stop_at(ui, r.rect, Stop::Clean);
                    ui.add(egui::Label::new(RichText::new(tr!("This can't be undone")).size(theme::TEXT_S).color(pal.muted)).truncate());
                });
            });
    }

    /// What needs a decision, as cards.
    fn cleanup_cards(&mut self, ui: &mut Ui, pressed: &mut Option<Stop>) {
        let pal = self.pal;
        let mut cards: Vec<(Kind, String, usize, u64)> = self
            .cleanup
            .report
            .iter()
            .flat_map(|r| &r.groups)
            .filter(|g| !g.kind.safe())
            .map(|g| (g.kind, group_size(g), g.items.len(), g.bytes()))
            .collect();
        // Work that may seem lost comes before what only takes up space.
        cards.sort_by_key(|c| (c.0 != Kind::Sidecars, std::cmp::Reverse(c.3)));
        ui.label(RichText::new(tr!("Worth a look")).size(theme::TEXT_L).color(pal.text));
        if cards.is_empty() {
            ui.label(RichText::new(tr!("Nothing found that is worth removing.")).color(pal.muted));
            return;
        }
        let to = if cfg!(windows) { tr!("You choose what goes. It moves to the Recycle Bin.") } else { tr!("You choose what goes. It moves to the Trash.") };
        ui.label(RichText::new(to).size(theme::TEXT_S).color(pal.muted));
        ui.add_space(theme::SP_XS);
        let gap = theme::SP_S;
        let cols = ((ui.available_width() + gap) / (220.0 + gap)).floor().max(1.0);
        let w = (ui.available_width() - gap * (cols - 1.0)) / cols;
        for row in cards.chunks(cols as usize) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (k, size, n, _) in row {
                    let (rect, resp) = ui.allocate_exact_size(vec2(w, CARD_H), Sense::click());
                    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                    p.rect_filled(rect, pal.r + 3.0, if pal.glass() { pal.pane } else { pal.chrome });
                    if resp.hovered() {
                        p.rect_filled(rect, pal.r + 3.0, pal.hover);
                    }
                    p.rect_stroke(rect, pal.r + 3.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
                    let at = rect.min + vec2(theme::SP_L, theme::SP_M);
                    let room = w - 2.0 * theme::SP_L;
                    line(&p, at, room, size, theme::heading(theme::TEXT_XL + 2.0), pal.text);
                    line(&p, at + vec2(0.0, 31.0), room, k.label(), FontId::proportional(theme::TEXT_M), pal.text);
                    let small = FontId::proportional(theme::TEXT_S);
                    // Empty folders are counted in the big number already.
                    let mut y = 50.0;
                    if !counted(*k) {
                        line(&p, at + vec2(0.0, y), room, &crate::i18n::files(*n as u64), small.clone(), pal.muted);
                        y += 16.0;
                    }
                    line(&p, at + vec2(0.0, y), room, k.hint(), small, pal.muted);
                    let arrow = Rect::from_center_size(rect.right_top() + vec2(-20.0, 24.0), Vec2::splat(12.0));
                    paint_glyph(&p, arrow, Glyph::Chevron, pal.muted);
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{} {size}", k.label())));
                    if resp.on_hover_text(k.hint()).clicked() {
                        *pressed = Some(Stop::Card(*k));
                    }
                    self.cleanup_stop_at(ui, rect, Stop::Card(*k));
                }
            });
            ui.add_space(gap - theme::SP_XS);
        }
    }

    /// What was looked for and not found, so that no card seems to be missing.
    fn cleanup_nothing(&self, ui: &mut Ui) {
        let Some(r) = &self.cleanup.report else { return };
        // The line at the bottom is soon taken by the next message.
        if !r.trace.left_alone.is_empty() {
            ui.add_space(theme::SP_S);
            let t = trf!("Not the same after all, so left alone: {}", crate::i18n::items(r.trace.left_alone.len()));
            ui.label(RichText::new(t).size(theme::TEXT_S).color(self.pal.text));
        }
        if r.trace.sidecars_same > 0 {
            ui.add_space(theme::SP_S);
            let t = trf!("XMP files left behind, with the same edits already next to their photo: {}", crate::i18n::files(r.trace.sidecars_same as u64));
            ui.label(RichText::new(t).size(theme::TEXT_S).color(self.pal.muted));
        }
        let none: Vec<&str> = Kind::ALL.into_iter().filter(|k| !k.safe() && r.group(*k).is_none()).map(Kind::label).collect();
        if !none.is_empty() {
            ui.add_space(theme::SP_S);
            let t = trf!("Nothing listed under: {}", none.join(", "));
            ui.label(RichText::new(t).size(theme::TEXT_S).color(self.pal.muted));
        }
    }

    /// The items of one group, to tick what goes.
    fn cleanup_review(&mut self, ui: &mut Ui, full: Rect) {
        let pal = self.pal;
        let Some(mut v) = self.cleanup.review.take() else { return };
        let rev = self.cleanup.rev;
        let Some(g) = self.cleanup.report.as_ref().and_then(|r| r.group(v.kind)) else { return };

        // The rows, when something about them changed.
        let grouped = self.cleanup.by_folder;
        let key = (rev, v.query.trim().to_lowercase(), v.sort.clone(), grouped.then_some(v.folds));
        if v.rows_for.as_ref() != Some(&key) {
            v.arrange(&g.items, grouped);
            v.cursor = v.cursor.min(v.rows.len().saturating_sub(1));
            v.anchor = v.anchor.min(v.cursor);
            v.rows_for = Some(key);
        }
        let going = &self.cleanup.going;
        let (n, bytes) = g.items.iter().filter(|i| i.ticked && !going.contains(&i.path)).fold((0usize, 0u64), |(n, b), i| (n + 1, b + i.bytes));
        let all = !v.items.is_empty() && v.items.iter().all(|&k| g.items[k].ticked || !g.items[k].can_go(v.kind, true) || going.contains(&g.items[k].path));
        // How many of those can be seen now.
        let shown = v.items.iter().filter(|&&k| g.items[k].ticked && !going.contains(&g.items[k].path)).count();

        let (mut back, mut tick_all, mut remove, mut copy_log) = (false, false, false, false);
        // Head: what this is, a search box and "Select all".
        let head = Rect::from_min_size(full.min, vec2(full.width(), 84.0));
        let mut h = ui.new_child(egui::UiBuilder::new().max_rect(head.shrink2(vec2(theme::SP_S, theme::SP_XS))).layout(egui::Layout::top_down(egui::Align::Min)));
        h.horizontal(|ui| {
            back = icon_button(ui, &pal, Glyph::Back, true, false).on_hover_text(tr!("Back")).clicked();
            ui.label(RichText::new(v.kind.label()).font(theme::heading(theme::TEXT_XL)).color(pal.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let log = ui.add(egui::Button::new(tr!("Copy log")).min_size(vec2(0.0, 26.0)));
                copy_log = log.on_hover_text(tr!("What was found, how, and which copy stays, as text to paste somewhere")).clicked();
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(v.kind.hint()).size(theme::TEXT_S).color(pal.muted)).truncate());
                });
            });
        });
        h.add_space(theme::SP_XS);
        h.horizontal(|ui| {
            ui.add_space(theme::SP_S);
            let w = (ui.available_width() - 440.0).clamp(90.0, 320.0);
            find_box(ui, Id::unique("cleanup_find"), &mut v.query, tr!("Find in this list"), w, &mut v.find);
            filter_menu(ui, &pal, &mut v.query, |ui, query| {
                let drives: Vec<String> = self.cleanup.places.roots.iter().map(|d| d.display().to_string()).filter(|d| !d.contains(char::is_whitespace)).collect();
                // The root of a Linux system is in every path.
                if drives.len() > 1 {
                    ui.separator();
                    for d in drives.iter().filter(|d| *d != "/") {
                        if menu_pick(ui, &pal, d, has_token(query, d)).clicked() {
                            *query = pick_token(query, d, |x| drives.iter().any(|d| d.eq_ignore_ascii_case(x)));
                        }
                    }
                }
            });
            let mut levels = v.levels();
            if sort_menu_button(ui, &pal, &mut levels, &ResultSort::ALL[1..], ResultSort::label, std::mem::take(&mut v.open_sort)) {
                v.sort = levels;
            }
            let t = if all { tr!("Select none") } else { tr!("Select all") };
            tick_all = ui.add(egui::Button::new(t).min_size(vec2(0.0, 26.0))).clicked();
            let group = egui::Button::new(tr!("Group by folder")).min_size(vec2(0.0, 26.0)).selected(grouped);
            let group = ui.add(group);
            if group.clicked() {
                self.cleanup.by_folder = !grouped;
            }
            self.news.place(ui, &pal, news_ui::Spot::CleanupFolders, &group, false);
        });

        // Foot: what goes, and the button.
        let foot = Rect::from_min_max(egui::pos2(full.left(), full.bottom() - 46.0), full.max);
        ui.painter().hline(foot.x_range(), foot.top(), Stroke::new(1.0, pal.divider));
        let mut f = ui.new_child(egui::UiBuilder::new().max_rect(foot.shrink2(vec2(theme::SP_L, theme::SP_XS))).layout(egui::Layout::right_to_left(egui::Align::Center)));
        let label = if v.kind == Kind::Sidecars { tr!("Move to their photos") } else if cfg!(windows) { tr!("Move to Recycle Bin") } else { tr!("Move to Trash") };
        let b = primary_button(&f, label).min_size(vec2(96.0, 30.0));
        let r = f.add_enabled(n > 0, b).on_hover_text(self.keymap.label(keymap::Command::Delete));
        remove |= r.clicked();
        if g.items.iter().any(|i| going.contains(&i.path)) {
            f.spinner();
        }
        f.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let mut t = if n > 0 { trf!("{n} selected · {}", fs::format_size(bytes)) } else { tr!("Nothing selected").to_owned() };
            // They go too: that must not come as a surprise.
            if n > shown {
                t.push_str(" · ");
                t.push_str(&trf!("{} of them hidden by the filter", n - shown));
            }
            ui.add(egui::Label::new(RichText::new(t).color(if n > 0 { pal.accent } else { pal.muted })).truncate());
        });

        // The files of the line the cursor is on, next to each other.
        let mut body = Rect::from_min_max(head.left_bottom(), foot.right_top());
        let mut chosen: Option<HashSet<PathBuf>> = None;
        let mut tick_one: Option<usize> = None;
        let mut acts = Vec::new();
        let one = match v.rows.get(v.cursor) {
            Some(Row::Folder(_)) | None => None,
            Some(_) => v.at(v.cursor).first().copied(),
        };
        if v.kind.compared() && body.height() > COMPARE_H + 170.0 {
            let panel = body.with_min_y(body.bottom() - COMPARE_H);
            body.set_bottom(panel.top());
            ui.painter().rect_filled(panel, 0.0, pal.text.gamma_multiply(0.03));
            ui.painter().hline(panel.x_range(), panel.top(), Stroke::new(1.0, pal.divider));
            let set = one.map(|k| set_of(&g.items, k)).unwrap_or_default();
            let now = v.rows_for.clone().map(|f| (f, v.cursor));
            if v.alike_for != now {
                let listed: HashSet<&Path> = v.items.iter().filter_map(|&k| g.items[k].keep.as_ref()).map(|k| k.path.as_path()).collect();
                v.alike = set
                    .iter()
                    .map(|(_, f)| {
                        let dir = f.path.parent();
                        let there = g.items.iter().filter_map(|i| i.keep.as_ref().map(|k| (i, k.path.as_path())));
                        there.filter(|(i, k)| listed.contains(k) && (k.parent() == dir || i.path.parent() == dir)).map(|(_, k)| k).collect::<HashSet<_>>().len()
                    })
                    .collect();
                v.alike_for = now;
            }
            let mut p = ui.new_child(egui::UiBuilder::new().max_rect(panel.shrink2(vec2(theme::SP_M, theme::SP_XS))).layout(egui::Layout::top_down(egui::Align::Min)));
            let hint = if v.kind == Kind::Duplicates { tr!("Click the one to keep, or press its number. The others are ticked.") } else { tr!("The raw photo stays. Click the JPG to tick it.") };
            p.add(egui::Label::new(RichText::new(if set.is_empty() { "" } else { hint }).size(theme::TEXT_S).color(pal.muted)).truncate());
            let w = ((p.available_width() - theme::SP_S * (set.len().max(1) - 1) as f32) / set.len().max(1) as f32).clamp(190.0, 420.0);
            egui::ScrollArea::horizontal().id_salt("cleanup_compare").auto_shrink([false, false]).show(&mut p, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SP_S;
                    let other = |n: usize| &set[if n == 0 { 1 } else { 0 }].1;
                    let clash = set.iter().any(|(_, i)| i.clash);
                    for (n, (at, f)) in set.iter().enumerate() {
                        let thumb = self.thumbs.get(&as_entry(f), 96.0 * ui.pixels_per_point());
                        let away = going.contains(&f.path);
                        let c = Card { n, file: f, other: other(n), stays: at.is_none(), fixed: v.kind != Kind::Duplicates, alike: v.alike.get(n).copied().unwrap_or(0), edits: clash.then(|| self.cleanup.report.as_ref()?.trace.edits.get(&f.path).copied()) };
                        ui.push_id(&f.path, |ui| {
                            let r = ui.add_enabled_ui(!away, |ui| compare_card(ui, &pal, w, &c, thumb)).inner;
                            match r.1 {
                                Some(Pick::This) if c.fixed => tick_one = *at,
                                Some(Pick::This) => chosen = Some(HashSet::from([f.path.clone()])),
                                Some(Pick::Tick) => tick_one = *at,
                                Some(Pick::Folder) => {
                                    let dir = f.path.parent();
                                    let listed: HashSet<&Path> = v.items.iter().filter_map(|&k| g.items[k].keep.as_ref()).map(|k| k.path.as_path()).collect();
                                    let sets = g.items.iter().filter_map(|i| i.keep.as_ref().map(|k| (i, k.path.as_path()))).filter(|(_, k)| listed.contains(k));
                                    chosen = Some(sets.flat_map(|(i, k)| [i.path.as_path(), k]).filter(|p| p.parent() == dir).map(Path::to_path_buf).collect());
                                }
                                None => {}
                            }
                            r.0.context_menu(|ui| {
                                menu_look(ui);
                                if ui.button(tr!("Show in its folder")).clicked() {
                                    acts.push(Action::ShowFile(f.path.clone()));
                                    ui.close();
                                }
                                if ui.button(tr!("Copy path")).clicked() {
                                    acts.push(Action::CopyPath(f.path.clone()));
                                    ui.close();
                                }
                            });
                        });
                    }
                });
            });
        }

        // The list.
        let mut list = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
        list.spacing_mut().item_spacing = Vec2::ZERO;
        let mut titles = list.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(body.min + vec2(TICK_W, 0.0), body.max)).layout(egui::Layout::top_down(egui::Align::Min)));
        let mut levels = v.levels();
        if result_titles(&mut titles, &pal, &mut self.result_cols, &mut levels, ResultSort::label) {
            v.sort = levels;
        }
        list.add_space(results_ui::TITLES_H);
        let cols = self.result_cols;
        let row_h = if two_lines(v.kind) { 42.0 } else { ROW_H };
        let mut area = egui::ScrollArea::vertical().id_salt(("cleanup_list", v.kind)).auto_shrink([false, false]);
        let view_h = body.height() - results_ui::TITLES_H;
        v.page = ((view_h / row_h) as usize).max(1);
        let offset_id = Id::unique(("cleanup_offset", v.kind));
        if std::mem::take(&mut v.reveal) {
            let now: f32 = ui.data(|d| d.get_temp(offset_id)).unwrap_or(0.0);
            let top = v.cursor as f32 * row_h;
            if top < now {
                area = area.vertical_scroll_offset(top);
            } else if top + row_h > now + view_h {
                area = area.vertical_scroll_offset(top + row_h - view_h);
            }
        }
        if v.rows.is_empty() {
            list.label(RichText::new(tr!("    No matches")).color(pal.muted));
        }
        let mut ticks: Option<(usize, usize, Option<bool>)> = None;
        let mut keep: Option<PathBuf> = None;
        let mut keep_these: Option<HashSet<PathBuf>> = None;
        let mut fold = None;
        let items = &g.items;
        let edits = &self.cleanup.report.as_ref().unwrap().trace.edits;
        let out = area.show_rows(&mut list, row_h, v.rows.len(), |ui, range| {
            for row in range {
                let i = match v.rows[row] {
                    Row::Item(k) => &items[k],
                    Row::Set(k) => {
                        let set = &v.sets[k];
                        let copies: Vec<&Item> = set.iter().map(|&k| &items[k]).collect();
                        let leaving = copies.iter().all(|i| going.contains(&i.path));
                        let opacity = ui.opacity();
                        if leaving {
                            ui.multiply_opacity(0.45);
                        }
                        let keep = stays(copies[0]);
                        let resp = set_row(ui, &pal, &cols, &keep, &copies, row_h, row == v.cursor);
                        ui.set_opacity(opacity);
                        if resp.clicked() {
                            ticks = click_line(ui, &resp, row, &mut v.cursor, &mut v.anchor).0;
                        }
                        if resp.secondary_clicked() {
                            (v.cursor, v.anchor) = (row, row);
                        }
                        resp.context_menu(|ui| {
                            menu_look(ui);
                            if ui.add(egui::Button::new(tr!("Full-screen preview")).shortcut_text(tr!("Enter"))).clicked() {
                                acts.push(Action::QuickLook);
                                ui.close();
                            }
                            if ui.button(tr!("Show the copy that stays")).clicked() {
                                acts.push(Action::ShowFile(keep.path.clone()));
                                ui.close();
                            }
                            ui.separator();
                            for i in &copies {
                                let dir = folder_from(&i.path, &keep.path).display();
                                if ui.add_enabled(!leaving, egui::Button::new(trf!("Keep the one in {dir}"))).clicked() {
                                    chosen = Some(HashSet::from([i.path.clone()]));
                                    ui.close();
                                }
                            }
                        });
                        continue;
                    }
                    Row::Folder(k) => {
                        let f = &v.folders[k];
                        let ticked = f.items.iter().filter(|&&k| items[k].ticked).count();
                        let busy = f.items.iter().all(|&k| going.contains(&items[k].path));
                        let opacity = ui.opacity();
                        if busy {
                            ui.multiply_opacity(0.45);
                        }
                        let resp = folder_row(ui, &pal, &cols, f, row_h, row == v.cursor, ticked, v.unfolded.contains(&f.path), v.kind);
                        ui.set_opacity(opacity);
                        if resp.clicked() {
                            let (tick, plain) = click_line(ui, &resp, row, &mut v.cursor, &mut v.anchor);
                            ticks = tick;
                            fold = plain.then_some(k);
                        }
                        if resp.secondary_clicked() {
                            (v.cursor, v.anchor) = (row, row);
                        }
                        resp.context_menu(|ui| {
                            menu_look(ui);
                            if ui.button(tr!("Show in its folder")).clicked() {
                                acts.push(Action::ShowFile(f.path.clone()));
                                ui.close();
                            }
                            if let Some((to, _)) = &f.stays
                                && ui.button(tr!("Show the folder of the files that stay")).clicked()
                            {
                                acts.push(Action::ShowFile(to.clone()));
                                ui.close();
                            }
                            if v.kind == Kind::Duplicates && ui.add_enabled(!busy, egui::Button::new(tr!("Keep the ones in this folder instead"))).clicked() {
                                keep_these = Some(f.items.iter().map(|&k| items[k].path.clone()).filter(|p| !going.contains(p)).collect());
                                ui.close();
                            }
                            if ui.button(tr!("Copy path")).clicked() {
                                acts.push(Action::CopyPath(f.path.clone()));
                                ui.close();
                            }
                        });
                        continue;
                    }
                };
                let leaving = going.contains(&i.path);
                let opacity = ui.opacity();
                if leaving {
                    ui.multiply_opacity(0.45);
                }
                let under = under_item(v.kind, i, edits);
                let resp = item_row(ui, &pal, &cols, i, row_h, row == v.cursor, !leaving, under.as_ref().map(|u| (u.0.as_str(), u.1)));
                ui.set_opacity(opacity);
                if resp.clicked() {
                    ticks = click_line(ui, &resp, row, &mut v.cursor, &mut v.anchor).0;
                }
                if resp.secondary_clicked() {
                    (v.cursor, v.anchor) = (row, row);
                }
                resp.context_menu(|ui| {
                    menu_look(ui);
                    if ui.add(egui::Button::new(tr!("Full-screen preview")).shortcut_text(tr!("Enter"))).clicked() {
                        acts.push(Action::QuickLook);
                        ui.close();
                    }
                    if ui.button(tr!("Show in its folder")).clicked() {
                        acts.push(Action::ShowFile(i.path.clone()));
                        ui.close();
                    }
                    if let Some(k) = &i.keep {
                        let show = if v.kind == Kind::Sidecars { tr!("Show the photo") } else { tr!("Show the copy that stays") };
                        if ui.button(show).clicked() {
                            acts.push(Action::ShowFile(k.path.clone()));
                            ui.close();
                        }
                        if v.kind == Kind::Duplicates && k.raw.is_none() && ui.add_enabled(!leaving, egui::Button::new(tr!("Keep this one instead"))).clicked() {
                            keep = Some(i.path.clone());
                            ui.close();
                        }
                    }
                    if ui.button(tr!("Copy path")).clicked() {
                        acts.push(Action::CopyPath(i.path.clone()));
                        ui.close();
                    }
                });
            }
        });
        ui.data_mut(|d| d.insert_temp(offset_id, out.state.clamped_offset().y));
        if let Some(k) = fold {
            v.fold(k);
        }
        let last = v.rows.len().saturating_sub(1);
        let kind = v.kind;
        self.cleanup.review = Some(v);
        self.actions.extend(acts);
        if let Some((a, b, on)) = ticks {
            self.cleanup_tick(a, b, on);
        }
        if tick_all {
            self.cleanup_tick(0, last, Some(!all));
        }
        if let Some(p) = chosen {
            let n = self.cleanup_stay(p);
            if n > 1 {
                self.status = Some((trf!("Decided for {n} files at once: look through them, then remove the ticked copies"), false));
            }
        }
        if let Some(k) = tick_one {
            let c = &mut self.cleanup;
            if let Some(i) = c.report.as_mut().and_then(|r| r.group_mut(kind)).and_then(|g| g.items.get_mut(k)).filter(|i| !c.going.contains(&i.path)) {
                i.ticked = !i.ticked;
                // The dates of both edits are right there.
                i.decided = i.clash && i.ticked;
                c.unsaved = Some(Instant::now());
            }
        }
        if let Some(p) = keep
            && let Some(r) = &mut self.cleanup.report
        {
            r.keep_instead(&p);
            self.cleanup.changed();
        }
        if let Some(p) = keep_these
            && let Some(r) = &mut self.cleanup.report
        {
            r.keep_these(&p);
            self.cleanup.changed();
        }
        if remove {
            self.cleanup_remove();
        }
        if copy_log {
            self.cleanup_log();
        }
        if back {
            self.cleanup_back();
        }
    }
}

/// A folder of a grouped list: `ticked` of its items are.
#[allow(clippy::too_many_arguments)]
fn folder_row(ui: &mut Ui, pal: &Palette, cols: &ResultCols, f: &Folder, h: f32, cursor: bool, ticked: usize, open: bool, kind: Kind) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    let row = rect.shrink2(vec2(6.0, 1.0));
    let all = ticked == f.items.len();
    ui.painter().rect_filled(row, pal.r, if all { pal.tint(0.14) } else { pal.hover.gamma_multiply(if resp.hovered() { 1.0 } else { 0.5 }) });
    if cursor {
        ui.painter().rect_stroke(row, pal.r, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
    }
    let at = rect.left_center() + vec2(20.0, 0.0);
    tick_box(ui.painter(), pal, at, all, pal.accent);
    if ticked > 0 && !all {
        ui.painter().rect_filled(Rect::from_center_size(at, Vec2::splat(7.0)), 1.5, pal.accent);
    }
    let left = rect.left() + TICK_W;
    let first = Rect::from_min_size(rect.min, vec2(rect.width(), if f.stays.is_some() { 24.0 } else { h }));
    let [_, date, size] = cols.edges(left, rect.right());
    let y = first.center().y;
    paint_arrow_right(ui.painter(), egui::pos2(left + 8.0, y), open, pal.muted);
    paint_icon(ui.painter(), Rect::from_center_size(egui::pos2(left + 26.0, y), Vec2::splat(15.0)), IconKind::Folder, false);
    let cell = |l: f32, r: f32| Rect::from_min_max(egui::pos2(l, first.top()), egui::pos2(r.max(l), first.bottom()));
    let n = crate::i18n::files(f.items.len() as u64);
    let count = if ticked > 0 && !all { format!("{ticked} / {n}") } else { n };
    cell_text(ui, cell(left + 40.0, date), &f.path.display().to_string(), theme::TEXT_M, pal.text, false);
    cell_text(ui, cell(date, size), &count, theme::TEXT_S, pal.muted, true);
    cell_text(ui, cell(size, rect.right() - 8.0), &fs::format_size(f.bytes), theme::TEXT_S, pal.text, true);
    if let Some((to, more)) = &f.stays {
        let under = Rect::from_min_max(egui::pos2(left + 40.0, rect.top() + 20.0), rect.max - vec2(8.0, 3.0));
        let to = to.display();
        let t = if kind == Kind::Sidecars && *more > 0 {
            trf!("Photos in: {to} · further folders: {more}")
        } else if kind == Kind::Sidecars {
            trf!("Photos in: {to}")
        } else if *more > 0 { 
            trf!("Stay in: {to} · further folders: {more}")
        } else { trf!("Stay in: {to}") };
        cell_text(ui, under, &t, theme::TEXT_S, pal.muted, false);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, all, f.path.display().to_string()));
    resp
}

/// Points right, or down when open.
fn paint_arrow_right(p: &egui::Painter, c: egui::Pos2, open: bool, color: Color32) {
    let pts = if open { [vec2(-4.0, -2.0), vec2(0.0, 2.0), vec2(4.0, -2.0)] } else { [vec2(-2.0, -4.0), vec2(2.0, 0.0), vec2(-2.0, 4.0)] };
    p.add(egui::Shape::line(pts.map(|v| c + v).to_vec(), Stroke::new(1.4, color)));
}

/// The second line of an item, and whether it stands out.
fn under_item(kind: Kind, i: &Item, edits: &HashMap<PathBuf, SystemTime>) -> Option<(String, bool)> {
    let Some(k) = &i.keep else { return (kind == Kind::Sidecars).then(|| (tr!("No photo with this name, time and camera found on the drives that were scanned").to_owned(), false)) };
    Some(match (kind == Kind::Sidecars, i.clash) {
        (true, true) => (trf!("The photo has other edits already, from {}: {}", fs::format_time(edits.get(&k.path).copied()), k.path.display()), true),
        (true, false) => (trf!("Photo: {}", k.path.display()), false),
        (false, true) => (format!("{} · {}", tr!("Edits (XMP) differ"), trf!("Stays: {}", k.path.display())), true),
        (false, false) => (trf!("Stays: {}", k.path.display()), false),
    })
}

#[allow(clippy::too_many_arguments)]
fn item_row(ui: &mut Ui, pal: &Palette, cols: &ResultCols, i: &Item, h: f32, cursor: bool, enabled: bool, under: Option<(&str, bool)>) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    let row = rect.shrink2(vec2(6.0, 1.0));
    if i.ticked {
        ui.painter().rect_filled(row, pal.r, pal.tint(0.14));
    } else if resp.hovered() {
        ui.painter().rect_filled(row, pal.r, pal.hover);
    }
    if cursor {
        ui.painter().rect_stroke(row, pal.r, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
    }
    tick_box(ui.painter(), pal, rect.left_center() + vec2(20.0, 0.0), i.ticked, pal.accent);
    let left = rect.left() + TICK_W;
    let kind = if i.is_dir { IconKind::Folder } else { file_kind(&i.name) };
    let first = Rect::from_min_size(rect.min, vec2(rect.width(), if under.is_some() { 24.0 } else { h }));
    paint_icon(ui.painter(), Rect::from_center_size(egui::pos2(left + 24.0, first.center().y), Vec2::splat(15.0)), kind, false);
    let [name, date, size] = cols.edges(left, rect.right());
    let cell = |l: f32, r: f32| Rect::from_min_max(egui::pos2(l, first.top()), egui::pos2(r.max(l), first.bottom()));
    cell_text(ui, cell(left + 32.0, name), &i.name, theme::TEXT_M, pal.text, false);
    let mut folder = i.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
    if i.managed {
        folder = trf!("Part of a program or project · {folder}");
    }
    cell_text(ui, cell(name, date), &folder, theme::TEXT_S, pal.muted, false);
    cell_text(ui, cell(date, size), &fs::format_short_time(i.modified), theme::TEXT_S, pal.muted, true);
    if !i.is_dir {
        cell_text(ui, cell(size, rect.right() - 8.0), &fs::format_size(i.bytes), theme::TEXT_S, pal.text, true);
    }
    if let Some((text, warn)) = under {
        let under = Rect::from_min_max(egui::pos2(left + 32.0, rect.top() + 20.0), rect.max - vec2(8.0, 3.0));
        cell_text(ui, under, text, theme::TEXT_S, if warn { pal.accent } else { pal.muted }, false);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, i.ticked, &i.name));
    resp
}

/// One file of a set, for the files next to each other.
struct Card<'a> {
    n: usize,
    file: &'a Item,
    /// Another one of the set, to show in what the folders differ.
    other: &'a Item,
    stays: bool,
    /// Which one stays can't be changed.
    fixed: bool,
    /// How many sets have a file in the same folder.
    alike: usize,
    /// The edits of the files differ: when these were changed.
    edits: Option<Option<SystemTime>>,
}

enum Pick {
    This,
    Tick,
    /// The ones in this folder, in all the sets.
    Folder,
}

fn compare_card(ui: &mut Ui, pal: &Palette, w: f32, c: &Card, thumb: Option<(egui::TextureId, Vec2)>) -> (egui::Response, Option<Pick>) {
    let mut pick = None;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 112.0), Sense::click());
    let goes = !c.stays && c.file.ticked;
    let edge = if c.stays { Stroke::new(1.5, pal.accent) } else { Stroke::new(1.0, pal.border) };
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    p.rect_filled(rect, pal.r + 2.0, if resp.hovered() { pal.hover } else if c.stays { pal.tint(0.12) } else { pal.chrome });
    p.rect_stroke(rect, pal.r + 2.0, edge, egui::StrokeKind::Inside);
    let pic = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(if w < 250.0 { 54.0 } else { 96.0 }, 96.0));
    let dim = if goes { 0.45 } else { 1.0 };
    match thumb {
        Some((id, size)) => {
            p.image(id, crate::thumbs::fit(pic, size), Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(dim));
        }
        None => paint_icon(&p, Rect::from_center_size(pic.center(), Vec2::splat(44.0)), file_kind(&c.file.name), false),
    }
    let x = pic.right() + theme::SP_S;
    let room = rect.right() - theme::SP_S - x;
    let ink = pal.text.gamma_multiply(if goes { 0.6 } else { 1.0 });
    let name = if c.fixed { c.file.name.clone() } else { format!("{}  {}", c.n + 1, c.file.name) };
    line(&p, egui::pos2(x, rect.top() + 7.0), room, &name, FontId::proportional(theme::TEXT_M), ink);
    let dir = folder_from(&c.file.path, &c.other.path).display().to_string();
    line(&p, egui::pos2(x, rect.top() + 27.0), room, &dir, FontId::proportional(theme::TEXT_S), ink);
    let when = if room < 150.0 { fs::format_short_time(c.file.modified) } else { fs::format_time(c.file.modified) };
    let about = match c.edits {
        Some(Some(t)) => trf!("Edits (XMP) from {}", fs::format_time(Some(t))),
        Some(None) => tr!("Edits (XMP) differ").to_owned(),
        None => format!("{when} · {}", fs::format_size(c.file.bytes)),
    };
    line(&p, egui::pos2(x, rect.top() + 44.0), room, &about, FontId::proportional(theme::TEXT_S), if c.edits.is_some() { pal.accent } else { pal.muted });
    let at = egui::pos2(x, rect.top() + 63.0);
    if c.stays {
        line(&p, at, room, tr!("Stays##card"), FontId::proportional(theme::TEXT_M), pal.accent);
    } else {
        let hit = Rect::from_min_size(at - vec2(2.0, 2.0), vec2(room.min(110.0), 20.0));
        let b = ui.interact(hit, ui.scope_id().with("tick"), Sense::click());
        tick_box(&p, pal, at + vec2(7.5, 8.0), goes, pal.accent);
        line(&p, at + vec2(21.0, 0.0), room - 21.0, tr!("Remove##card"), FontId::proportional(theme::TEXT_M), pal.text);
        b.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, goes, &c.file.name));
        if b.clicked() {
            pick = Some(Pick::Tick);
        }
    }
    if !c.fixed && c.alike > 1 {
        let r = Rect::from_min_size(egui::pos2(x, rect.bottom() - 27.0), vec2(room, 20.0));
        let t = RichText::new(trf!("Keep all here ({})", c.alike)).size(theme::TEXT_S);
        let mut b = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::left_to_right(egui::Align::Center)));
        b.spacing_mut().button_padding = vec2(5.0, 0.0);
        let b = b.add(egui::Button::new(t).truncate());
        if b.on_hover_text(tr!("In every set of this list with a file in this folder, that one stays and the others are ticked")).clicked() {
            pick = Some(Pick::Folder);
        }
    }
    let label = if c.stays { trf!("Stays: {}", c.file.path.display()) } else { c.file.path.display().to_string() };
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, c.stays, &label));
    if resp.clicked() && pick.is_none() {
        pick = Some(Pick::This);
    }
    (resp.on_hover_text(c.file.path.display().to_string()), pick)
}

/// A file with its copies, on one line of the list.
fn set_row(ui: &mut Ui, pal: &Palette, cols: &ResultCols, keep: &Item, copies: &[&Item], h: f32, cursor: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    let row = rect.shrink2(vec2(6.0, 1.0));
    let ticked = copies.iter().filter(|i| i.ticked).count();
    let all = ticked == copies.len();
    if ticked > 0 {
        ui.painter().rect_filled(row, pal.r, pal.tint(0.14));
    } else if resp.hovered() {
        ui.painter().rect_filled(row, pal.r, pal.hover);
    }
    if cursor {
        ui.painter().rect_stroke(row, pal.r, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
    }
    let at = rect.left_center() + vec2(20.0, 0.0);
    tick_box(ui.painter(), pal, at, all, pal.accent);
    if ticked > 0 && !all {
        ui.painter().rect_filled(Rect::from_center_size(at, Vec2::splat(7.0)), 1.5, pal.accent);
    }
    let left = rect.left() + TICK_W;
    paint_icon(ui.painter(), Rect::from_center_size(egui::pos2(left + 24.0, rect.top() + 12.0), Vec2::splat(15.0)), file_kind(&keep.name), false);
    let [name, date, size] = cols.edges(left, rect.right());
    let cell = |l: f32, r: f32, y: f32| Rect::from_min_size(egui::pos2(l, rect.top() + y), vec2((r - l).max(0.0), 24.0));
    let dir = |p: &Path| p.parent().map(|p| p.display().to_string()).unwrap_or_default();
    cell_text(ui, cell(left + 32.0, name, 0.0), &keep.name, theme::TEXT_M, pal.text, false);
    cell_text(ui, cell(name, date, 0.0), &dir(&keep.path), theme::TEXT_S, pal.muted, false);
    cell_text(ui, cell(date, size, 0.0), &fs::format_short_time(keep.modified), theme::TEXT_S, pal.muted, true);
    let bytes = copies.iter().map(|i| i.bytes).sum();
    cell_text(ui, cell(size, rect.right() - 8.0, 0.0), &fs::format_size(bytes), theme::TEXT_S, pal.text, true);
    let folders: Vec<String> = copies.iter().map(|i| folder_from(&i.path, &keep.path).display().to_string()).collect();
    let n = copies.len();
    let n = trf!("{n} {n|copy|copies}");
    let mut under = format!("{n}: {}", folders.join("  ·  "));
    let clash = copies.iter().any(|i| i.clash);
    if clash {
        under = format!("{} · {under}", tr!("Edits (XMP) differ"));
    }
    cell_text(ui, cell(left + 32.0, date, 18.0), &under, theme::TEXT_S, if clash { pal.accent } else { pal.muted }, false);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, all, &keep.name));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn then_by(v: &mut Review, by: ResultSort) {
        let mut l = v.levels();
        crate::search::sort_then(&mut l, by);
        v.sort = l;
    }

    fn item(p: &str, bytes: u64, day: u64, keep: Option<&str>) -> Item {
        let at = |d: u64| Some(SystemTime::UNIX_EPOCH + Duration::from_secs(d * 86_400 + 40_000));
        Item {
            path: p.into(),
            name: p.rsplit('/').next().unwrap().into(),
            is_dir: false,
            bytes,
            modified: at(day),
            ticked: false,
            keep: keep.map(|k| cleanup::Kept { path: k.into(), raw: None, modified: None }),
            managed: false,
            trash_id: None,
            clash: false,
            decided: false,
        }
    }

    #[test]
    fn lists_are_sorted_by_several_levels() {
        let all = [item("/b/2.raf", 5, 1, None), item("/a/9.raf", 5, 2, None), item("/b/1.jpg", 7, 1, None), item("/a/1.raf", 1, 2, None)];
        let mut v = Review::new(Kind::Large);
        let names = |v: &Review| v.items.iter().map(|&k| all[k].path.to_str().unwrap()).collect::<Vec<_>>();
        v.sort_by(ResultSort::Folder);
        then_by(&mut v, ResultSort::Name);
        assert_eq!(v.levels(), [(ResultSort::Folder, true), (ResultSort::Name, true)]);
        v.arrange(&all, false);
        assert_eq!(names(&v), ["/a/1.raf", "/a/9.raf", "/b/1.jpg", "/b/2.raf"]);
        v.sort_by(ResultSort::Modified);
        v.arrange(&all, false);
        // The newest day first, by name within it.
        assert_eq!(names(&v), ["/a/1.raf", "/a/9.raf", "/b/1.jpg", "/b/2.raf"]);
        then_by(&mut v, ResultSort::Name);
        v.arrange(&all, false);
        assert_eq!(names(&v), ["/a/9.raf", "/a/1.raf", "/b/2.raf", "/b/1.jpg"]);
        then_by(&mut v, ResultSort::Kind);
        then_by(&mut v, ResultSort::Size);
        assert_eq!(v.levels().len(), 3);
        v.sort_by(ResultSort::Size);
        assert_eq!(v.levels().iter().filter(|l| l.0 == ResultSort::Size).count(), 1);
    }

    #[test]
    fn each_set_of_copies_is_one_line() {
        let all = [item("/n/1", 5, 1, Some("/x/1")), item("/n/2", 6, 1, Some("/x/2")), item("/m/1", 5, 1, Some("/x/1"))];
        let mut v = Review::new(Kind::Duplicates);
        v.arrange(&all, false);
        // What the copies take together counts.
        assert_eq!(v.rows, [Row::Set(0), Row::Set(1)]);
        assert_eq!((v.at(0), v.at(1)), (&[0, 2][..], &[1][..]));
        v.sort_by(ResultSort::Name);
        v.sort_by(ResultSort::Name);
        v.arrange(&all, false);
        assert_eq!((v.at(0), v.at(1)), (&[1][..], &[0, 2][..]));
        let set: Vec<_> = set_of(&all, 2).into_iter().map(|(k, i)| (k, i.path.display().to_string())).collect();
        assert_eq!(set, [(Some(2), "/m/1".to_owned()), (Some(0), "/n/1".to_owned()), (None, "/x/1".to_owned())]);
        let f = |a: &str, b: &str| folder_from(Path::new(a), Path::new(b)).display().to_string();
        assert_eq!(f("/foto/new/820/1.raf", "/foto/2026/1.raf"), "new/820");
        assert_eq!(f("/foto/2026/1.raf", "/foto/2026/2.raf"), "/foto/2026");
    }

    #[test]
    fn lists_are_grouped_by_folder() {
        let all = [item("/n/1", 5, 1, Some("/x/1")), item("/m/1", 9, 1, Some("/x/1")), item("/n/2", 6, 1, Some("/x/2")), item("/n/3", 1, 1, Some("/y/3"))];
        let mut v = Review::new(Kind::Duplicates);
        v.arrange(&all, true);
        // The most to gain first, and all of them closed.
        assert_eq!(v.rows, [Row::Folder(0), Row::Folder(1)]);
        assert_eq!((v.folders[0].path.to_str(), v.folders[0].bytes), (Some("/n"), 12));
        assert_eq!(v.folders[0].stays, Some((PathBuf::from("/x"), 1)));
        assert_eq!(v.at(0), [0, 2, 3]);
        v.fold(1);
        v.arrange(&all, true);
        assert_eq!(v.rows, [Row::Folder(0), Row::Folder(1), Row::Item(1)]);
        v.query = "/n".into();
        v.arrange(&all, true);
        assert!(v.items.len() <= 3);
    }
}
