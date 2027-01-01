//! The Drive map page, in place of the files: one map of what fills a drive,
//! with a list of the same next to it, and the folders that grew since an
//! earlier scan. The sizes of folders in the other lists come from here too.

use super::cleanup_ui::{Work, line};
use super::list_tools::{Click, Picks, filter_menu, find_box, sort_menu_button, typed_filter};
use super::*;
use crate::filter::Filter;
use crate::info::DriveKind;
use crate::search::{Levels, ResultSort};
use crate::usage::{self, Grown, Past, Progress, Scan, Tree};
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};

/// Lines of the list of what grew: name and folder.
const TALL: f32 = 42.0;
/// Height of a folder's name in the map.
const NAME_H: f32 = 18.0;
/// Space between the boxes of the map.
const GAP: f32 = 2.0;
/// Boxes of less are drawn together as one.
const LEAST: f32 = 60.0;
/// How many folders into each other the map shows.
const DEEP: usize = 3;

type Found = Result<(Scan, Option<String>), String>;

struct Running {
    root: PathBuf,
    progress: Arc<Progress>,
    since: Instant,
    rx: Receiver<Option<Found>>,
}

/// What grew between two scans.
struct Growth {
    past: Vec<Past>,
    base: Option<Past>,
    /// How much more the whole drive holds.
    net: i64,
    grown: Vec<Grown>,
}

/// The drive, when it was scanned, and what to compare with.
type GrowthFor = (PathBuf, SystemTime, Option<SystemTime>);

struct Line {
    entry: Entry,
    files: u32,
    /// Its size before, in the list of what grew.
    before: Option<u64>,
}

type LinesFor = (u64, bool, PathBuf, String, Levels);

pub(super) struct Page {
    pub open: bool,
    /// See `cleanup_ui::Page::over`.
    pub over: Option<(PathBuf, Option<String>)>,
    drive: Option<PathBuf>,
    /// The folder the map shows.
    at: PathBuf,
    /// The list of what grew is in front.
    grew: bool,
    /// Ask for administrator rights where that makes it faster.
    pub fast: bool,
    scans: HashMap<PathBuf, Arc<Scan>>,
    /// Changes when the sizes do.
    pub rev: u64,
    loading: Option<Receiver<Vec<Scan>>>,
    running: Option<Running>,
    /// How the last scan went, if there is something to say.
    note: Option<String>,
    growth: Option<Growth>,
    growth_for: Option<GrowthFor>,
    growing: Option<Receiver<Growth>>,
    base: Option<SystemTime>,
    query: String,
    find: bool,
    open_sort: bool,
    sort: Levels,
    picks: Picks,
    lines: Vec<Line>,
    lines_for: Option<LinesFor>,
    page: usize,
    /// What the menu of the map is about.
    menu: Option<u32>,
    /// Sent to the Recycle Bin from here.
    sent: Vec<PathBuf>,
}

impl Page {
    pub fn new(ctx: &egui::Context, fast: bool) -> Self {
        Self {
            open: false,
            over: None,
            drive: None,
            at: PathBuf::new(),
            grew: false,
            fast,
            scans: HashMap::new(),
            rev: 1,
            loading: background(ctx, || usage::dir().map(|d| usage::last(&d)).unwrap_or_default()),
            running: None,
            note: None,
            growth: None,
            growth_for: None,
            growing: None,
            base: None,
            query: String::new(),
            find: false,
            open_sort: false,
            sort: vec![(ResultSort::Size, false)],
            picks: Picks::default(),
            lines: Vec::new(),
            lines_for: None,
            page: 10,
            menu: None,
            sent: Vec::new(),
        }
    }

    fn scan(&self) -> Option<&Arc<Scan>> {
        self.scans.get(self.drive.as_ref()?)
    }

    /// Show a folder of the drive in the map.
    fn go(&mut self, to: PathBuf) {
        let from = std::mem::replace(&mut self.at, to);
        self.grew = false;
        self.query.clear();
        self.picks.clear();
        // Going up: on the folder that was open.
        if let Some(p) = from.ancestors().find(|p| p.parent() == Some(self.at.as_path())) {
            self.picks.click(&[p], 0, Click::Only);
            self.picks.reveal = true;
        }
    }

    fn step(&mut self, step: isize, shift: bool) {
        let list: Vec<&Path> = self.lines.iter().map(|l| l.entry.path.as_path()).collect();
        self.picks.step(&list, step, shift, false);
    }

    fn cursor(&self) -> Option<&Line> {
        self.lines.iter().find(|l| self.picks.is_cursor(&l.entry.path))
    }

    /// Work out the lines anew, if something about them changed.
    fn arrange(&mut self) {
        let key = (self.rev, self.grew, self.at.clone(), self.query.trim().to_lowercase(), self.sort.clone());
        if self.lines_for.as_ref() == Some(&key) {
            return;
        }
        let f = Filter::parse(&key.3);
        let mut all = Vec::new();
        if self.grew {
            for g in self.growth.iter().flat_map(|g| &g.grown) {
                let entry = entry(g.path.clone(), fs::display_name(&g.path), true, g.now - g.before);
                all.push(Line { entry, files: 0, before: Some(g.before) });
            }
        } else if let Some(s) = self.scan()
            && let Some(at) = s.node(&self.at)
        {
            for k in s.tree.kids(at) {
                let name = s.tree.label(k);
                all.push(Line { entry: entry(self.at.join(&name), name, s.tree.is_dir(k), s.tree.bytes(k)), files: s.tree.files(k), before: None });
            }
        }
        all.retain(|l| f.is_empty() || f.matches(&l.entry));
        let entries: Vec<Entry> = all.iter().map(|l| l.entry.clone()).collect();
        let mut order: Vec<usize> = (0..all.len()).collect();
        // What is as big stays in the order of the names.
        crate::search::sort_entries(&entries, &mut order, &self.sort, |a, b| fs::natural_cmp(&entries[a].name_lower, &entries[b].name_lower));
        let mut all: Vec<Option<Line>> = all.into_iter().map(Some).collect();
        self.lines = order.into_iter().filter_map(|k| all[k].take()).collect();
        let list: Vec<&Path> = self.lines.iter().map(|l| l.entry.path.as_path()).collect();
        self.picks.keep_shown(&list);
        self.lines_for = Some(key);
    }
}

fn entry(path: PathBuf, name: String, is_dir: bool, size: u64) -> Entry {
    Entry { name_lower: name.to_lowercase(), name, path, is_dir, size, ..Entry::default() }
}

/// Runs `f` on its own thread; the answer comes through the channel.
fn background<T: Send + 'static>(ctx: &egui::Context, f: impl FnOnce() -> T + Send + 'static) -> Option<Receiver<T>> {
    let (tx, rx) = bounded(1);
    let ctx = ctx.clone();
    let run = move || {
        let _ = tx.send(f());
        ctx.request_repaint();
    };
    std::thread::Builder::new().name("drive-map".into()).spawn(run).ok().map(|_| rx)
}

/// How a drive is read.
#[derive(Clone, Copy)]
struct How {
    /// Its file table can be read: with this letter, after asking.
    table: Option<char>,
    threads: usize,
    capacity: u64,
    used: u64,
}

/// Scan a drive and keep the result. None: it was stopped.
fn scan(root: &Path, how: How, progress: &Progress) -> Option<Found> {
    let when = SystemTime::now();
    let (mut note, mut tree, mut admin) = (None, None, false);
    if let Some(letter) = how.table {
        match crate::elevate::Helper::start().and_then(|mut h| h.usage(letter, progress)) {
            Ok(t) => (tree, admin) = (Some(t), true),
            Err(_) if progress.stopped() => return None,
            Err(e) if crate::elevate::is_declined(&e) => {
                note = Some(tr!("Scanned without administrator rights: that takes longer, and some folders stay closed to it").to_owned());
            }
            Err(e) => note = Some(trf!("The fast scan didn't work, so the folders were read one by one: {e}")),
        }
    }
    if tree.is_none() {
        tree = match usage::crawl(root, how.threads, progress) {
            Ok(t) => Some(t?),
            Err(e) => return Some(Err(e.to_string())),
        };
    }
    let tree = tree?;
    let hidden = how.used.saturating_sub(tree.bytes(0));
    let s = Scan { root: root.to_path_buf(), when, admin, capacity: how.capacity, hidden, tree };
    if let Some(Err(e)) = usage::dir().map(|d| usage::save(&d, &s)) {
        note = Some(trf!("The sizes could not be saved for next time: {e}"));
    }
    Some(Ok((s, note)))
}

fn compare(s: &Scan, base: Option<SystemTime>) -> Growth {
    let all = usage::dir().map(|d| usage::past(&d, &s.root)).unwrap_or_default();
    // With administrator rights more folders are seen: that isn't growth.
    let past: Vec<Past> = all.into_iter().filter(|p| p.when + Duration::from_secs(1) < s.when && p.admin == s.admin).collect();
    let pick = past.iter().find(|p| Some(p.when) == base).or(past.first()).cloned();
    match pick.as_ref().and_then(|p| usage::load(p).ok()) {
        Some(old) => {
            let net = s.tree.bytes(0) as i64 - old.tree.bytes(0) as i64;
            Growth { past, base: pick, net, grown: usage::grown(&old, s) }
        }
        None => Growth { past, base: None, net: 0, grown: Vec::new() },
    }
}

/// "+1.2 GB"
fn more(n: i64) -> String {
    format!("{}{}", if n < 0 { "\u{2212}" } else { "+" }, fs::format_size(n.unsigned_abs()))
}

// ----------------------------------------------------------------------
// The map

#[derive(Clone, Copy, PartialEq, Debug)]
enum What {
    /// Has others inside, under its name.
    Open,
    Folder,
    File,
    /// Everything too small for a box of its own.
    Rest,
}

#[derive(Clone, Copy, Debug)]
struct Tile {
    rect: Rect,
    /// For the rest: the folder it is in.
    node: u32,
    what: What,
    bytes: u64,
}

/// Cuts `area` into boxes as big as `sizes` (the biggest first) and as square
/// as possible ("squarified treemap").
fn cut(sizes: &[f64], mut area: Rect) -> Vec<Rect> {
    let mut out = Vec::with_capacity(sizes.len());
    let mut left: f64 = sizes.iter().sum();
    let mut k = 0;
    while k < sizes.len() && left > 0.0 {
        let (w, h) = (area.width().max(0.0) as f64, area.height().max(0.0) as f64);
        let scale = w * h / left;
        let side = w.min(h).max(1e-6);
        // How far from square the worst box of a row is.
        let worst = |sum: f64, big: f64, small: f64| {
            let (s, side2) = (sum * scale, side * side);
            (side2 * big * scale / (s * s)).max(s * s / (side2 * small * scale))
        };
        let (mut end, mut sum) = (k + 1, sizes[k]);
        while end < sizes.len() && worst(sum + sizes[end], sizes[k], sizes[end]) <= worst(sum, sizes[k], sizes[end - 1]) {
            sum += sizes[end];
            end += 1;
        }
        // The row goes along the shorter side.
        let part = (sum / left) as f32;
        let (row, rest) = if w >= h {
            area.split_left_right_at_x(area.left() + area.width() * part)
        } else {
            area.split_top_bottom_at_y(area.top() + area.height() * part)
        };
        let mut done = 0.0;
        for s in &sizes[k..end] {
            let (a, b) = ((done / sum) as f32, ((done + s) / sum) as f32);
            done += s;
            out.push(if w >= h {
                Rect::from_x_y_ranges(row.x_range(), row.top() + row.height() * a..=row.top() + row.height() * b)
            } else {
                Rect::from_x_y_ranges(row.left() + row.width() * a..=row.left() + row.width() * b, row.y_range())
            });
        }
        (area, left, k) = (rest, left - sum, end);
    }
    out
}

/// The boxes for what is in `node`, the outer ones first.
fn tiles(t: &Tree, node: u32, area: Rect, deep: usize, out: &mut Vec<Tile>) {
    let all = t.bytes(node);
    let room = area.width().max(0.0) * area.height().max(0.0);
    if all == 0 || room < LEAST {
        return;
    }
    // The first ones are the biggest.
    let big: Vec<u32> = t.kids(node).take_while(|&k| t.bytes(k) as f64 / all as f64 * room as f64 >= LEAST as f64).collect();
    let mut sizes: Vec<f64> = big.iter().map(|&k| t.bytes(k) as f64).collect();
    let rest = all.saturating_sub(big.iter().map(|&k| t.bytes(k)).sum());
    // In the order of its size, or the boxes get thin.
    let at = sizes.partition_point(|s| *s >= rest as f64);
    if rest > 0 {
        sizes.insert(at, rest as f64);
    }
    for (k, r) in cut(&sizes, area).into_iter().enumerate() {
        let rect = r.shrink(GAP / 2.0);
        if rest > 0 && k == at {
            out.push(Tile { rect, node, what: What::Rest, bytes: rest });
            continue;
        }
        let n = big[k - (rest > 0 && k > at) as usize];
        let inside = Rect::from_min_max(rect.min + vec2(GAP, NAME_H), rect.max - Vec2::splat(GAP));
        let opens = t.is_dir(n) && deep > 1 && inside.width() > 50.0 && inside.height() > 30.0 && t.kids(n).next().is_some();
        let what = if opens { What::Open } else if t.is_dir(n) { What::Folder } else { What::File };
        out.push(Tile { rect, node: n, what, bytes: t.bytes(n) });
        if opens {
            // A folder that is nearly all of the one around it is no news.
            let same = t.bytes(n) as f64 > all as f64 * 0.8;
            tiles(t, n, inside, if same { deep } else { deep - 1 }, out);
        }
    }
}

fn mix(a: Color32, b: Color32, part: f32) -> Color32 {
    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * part).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// One color for folders, grays for files: the size is the message.
fn tile_color(pal: &Palette, what: What) -> Color32 {
    let ground = pal.bg.to_opaque();
    match what {
        What::Open => mix(ground, pal.accent, 0.16),
        What::Folder => mix(ground, pal.accent, 0.42),
        What::File => mix(ground, pal.text, 0.26),
        What::Rest => mix(ground, pal.text, 0.09),
    }
}

fn legend(ui: &mut Ui, pal: &Palette) {
    for (what, label) in [(What::Folder, tr!("Folders")), (What::File, tr!("Large files")), (What::Rest, tr!("Everything smaller"))] {
        let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
        ui.painter().rect(r, 2.0, tile_color(pal, what), Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
        ui.label(RichText::new(label).size(theme::TEXT_S).color(pal.muted));
        ui.add_space(theme::SP_S);
    }
}

fn percent(part: u64, all: u64) -> String {
    let p = part as f64 * 100.0 / all.max(1) as f64;
    if p > 0.0 && p < 1.0 { "<1%".to_owned() } else { format!("{p:.0}%") }
}

/// What a click or a menu asked for.
enum Ask {
    Enter(PathBuf),
    Do(Action),
    Delete,
}

fn item_menu(ui: &mut Ui, path: &Path, is_dir: bool, in_map: bool, asks: &mut Vec<Ask>) {
    menu_look(ui);
    if is_dir && ui.button(if in_map { tr!("Show what fills it") } else { tr!("Show in the map") }).clicked() {
        asks.push(Ask::Enter(path.to_path_buf()));
        ui.close();
    }
    if is_dir && ui.button(tr!("Open in new tab")).clicked() {
        asks.push(Ask::Do(Action::NewTab(path.to_path_buf())));
        ui.close();
    }
    if ui.button(tr!("Show in its folder")).clicked() {
        asks.push(Ask::Do(Action::ShowFile(path.to_path_buf())));
        ui.close();
    }
    if ui.button(tr!("Copy path")).clicked() {
        asks.push(Ask::Do(Action::CopyPath(path.to_path_buf())));
        ui.close();
    }
}

/// A button that shows what is chosen, with the choices in its menu.
fn drop_button(ui: &mut Ui, pal: &Palette, text: &str, menu: impl FnOnce(&mut Ui)) {
    let r = ui.menu_button(format!("{text}      "), menu).response;
    let at = r.rect.right_center() - vec2(14.0, 0.0);
    paint_glyph(ui.painter(), Rect::from_center_size(at, Vec2::splat(11.0)), Glyph::ChevronDown, pal.muted);
}

fn to_bin() -> &'static str {
    if cfg!(windows) { tr!("Move to Recycle Bin") } else { tr!("Move to Trash") }
}

impl App {
    /// A page is in front of the files.
    pub(super) fn page_open(&self) -> bool {
        self.cleanup.open || self.usage.open
    }

    /// The scan that knows about `p`.
    fn scan_of(&self, p: &Path) -> Option<&Arc<Scan>> {
        let s = self.usage.scans.values().filter(|s| p.starts_with(&s.root)).max_by_key(|s| s.root.as_os_str().len())?;
        // Another stick in the same place.
        let other = self.drives.get(&s.root).is_some_and(|d| d.kind == DriveKind::Removable && d.total > 0 && d.total != s.capacity);
        (!other).then_some(s)
    }

    /// How big a folder was when its drive was last scanned, and whether
    /// something in it was added or removed since.
    pub(super) fn folder_size(&self, e: &Entry) -> Option<(u64, bool)> {
        let s = self.scan_of(&e.path)?;
        let k = s.node(&e.path).filter(|k| !s.tree.closed(*k))?;
        Some((s.tree.bytes(k), e.modified.is_some_and(|m| m > s.when)))
    }

    /// "12 GB", or "~12 GB" when it isn't quite true any more.
    pub(super) fn folder_size_text(&self, e: &Entry) -> Option<String> {
        self.folder_size(e).map(|(n, old)| format!("{}{}", if old { "~" } else { "" }, fs::format_size(n)))
    }

    fn map_place(&self) -> (PathBuf, Option<String>) {
        (self.current_dir(), self.search.as_ref().map(|s| s.title.clone().unwrap_or_else(|| s.query.clone())))
    }

    /// Show the page, for the drive that `at` is on, or with that folder.
    pub(super) fn usage_open(&mut self, at: Option<PathBuf>) {
        self.tabs.iter_mut().for_each(|t| t.map = false);
        let place = self.map_place();
        let here = at.clone().unwrap_or_else(|| place.0.clone());
        self.cleanup.open = false;
        self.quick_look = None;
        self.usage.over = Some(place);
        self.usage.open = true;
        let drives = self.all_drives();
        let on = if fs::is_drives(&here) { self.selected_path().filter(|p| drives.contains(p)) } else { self.map_drive(&here, &drives) };
        // Without a drive that is asked for, the one from before.
        if at.is_some() || self.usage.drive.is_none() {
            let d = on.or_else(|| home_dir().and_then(|h| self.map_drive(&h, &drives))).or_else(|| drives.first().cloned());
            self.map_pick(d);
        }
        if let Some(p) = at.filter(|p| self.usage.scan().is_some_and(|s| s.node(p).is_some())) {
            self.usage.go(p);
        }
    }

    fn map_drive(&self, p: &Path, drives: &[PathBuf]) -> Option<PathBuf> {
        let d = drives.iter().filter(|d| p.starts_with(d)).max_by_key(|d| d.as_os_str().len()).cloned();
        d.or_else(|| if cfg!(windows) { Drives::root_of(p) } else { None })
    }

    fn map_pick(&mut self, drive: Option<PathBuf>) {
        let u = &mut self.usage;
        if u.drive != drive {
            u.at = drive.clone().unwrap_or_default();
            u.drive = drive;
            (u.base, u.note, u.growth, u.growth_for) = (None, None, None, None);
            u.query.clear();
            u.picks.clear();
            u.rev += 1;
        }
    }

    /// The drive has a file table that can be read at once.
    fn has_table(&self, d: &Path) -> Option<char> {
        let i = self.drives.get(d).filter(|_| cfg!(windows))?;
        let letter = d.to_str()?.chars().next().filter(char::is_ascii_alphabetic)?;
        (i.kind != DriveKind::Network && i.format == "NTFS").then_some(letter)
    }

    fn usage_scan(&mut self) {
        let Some(root) = self.usage.drive.clone().filter(|_| self.usage.running.is_none()) else { return };
        let info = self.drives.get(&root).cloned().unwrap_or_default();
        let how = How {
            table: self.has_table(&root).filter(|_| self.usage.fast),
            threads: if info.kind == DriveKind::Network { 16 } else { crate::index::threads() },
            capacity: info.total,
            used: info.total.saturating_sub(info.free),
        };
        let progress = Arc::new(Progress::default());
        let (p, r) = (progress.clone(), root.clone());
        self.usage.note = None;
        self.usage.running = background(&self.ctx, move || scan(&r, how, &p)).map(|rx| Running { root, progress, since: Instant::now(), rx });
    }

    pub(super) fn usage_stop(&mut self) {
        if let Some(r) = &self.usage.running {
            r.progress.stop.store(true, Ordering::Relaxed);
        }
    }

    /// How far the scan is, and the time left once that can be told.
    fn usage_progress(&self) -> Option<(Option<f32>, String)> {
        let r = self.usage.running.as_ref()?;
        let p = &r.progress;
        let (done, all) = (p.table.0.load(Ordering::Relaxed), p.table.1.load(Ordering::Relaxed));
        let (files, bytes) = (p.files.load(Ordering::Relaxed), p.bytes.load(Ordering::Relaxed));
        let used = self.drives.get(&r.root).map_or(0, |d| d.total.saturating_sub(d.free));
        let part = match () {
            _ if files == 0 && all > 0 => Some(done as f32 / all as f32),
            _ if files > 0 && used > 0 => Some((bytes as f32 / used as f32).min(0.99)),
            _ => None,
        };
        let spent = r.since.elapsed().as_secs_f64();
        let left = part.filter(|p| *p > 0.03 && *p < 0.99 && spent > 4.0).map(|p| nearby_ui::time_left(spent * (1.0 - p as f64) / p as f64));
        let mut t = Vec::new();
        t.extend(part.map(|p| format!("{:.0}%", p * 100.0)));
        t.extend(left);
        if files > 0 {
            t.push(crate::i18n::files(files));
            t.push(fs::format_size(bytes));
        }
        Some((part, t.join(" · ")))
    }

    /// The scan, for the panel with the file operations, when it can't be seen here.
    pub(super) fn usage_work(&self) -> Option<Work> {
        let r = self.usage.running.as_ref().filter(|r| !self.usage.open || self.usage.drive.as_ref() != Some(&r.root))?;
        let (part, info) = self.usage_progress()?;
        let current = r.progress.folder.lock().map(|f| f.display().to_string()).unwrap_or_default();
        Some(Work { title: trf!("Measuring folders on {}", platform_drive_name(&r.root)), part, info, current, stop: Some(Action::DriveMapStop) })
    }

    pub(super) fn usage_poll(&mut self) {
        let u = &mut self.usage;
        if let Some(l) = u.loading.as_ref().and_then(|rx| rx.try_recv().ok()) {
            u.loading = None;
            for s in l {
                u.scans.entry(s.root.clone()).or_insert_with(|| Arc::new(s));
            }
            u.rev += 1;
        }
        if let Some(r) = u.running.take() {
            match r.rx.try_recv() {
                Ok(Some(Ok((s, note)))) => {
                    if u.drive.as_ref() == Some(&s.root) {
                        u.note = note;
                        if s.node(&u.at).is_none() {
                            u.at = s.root.clone();
                        }
                    }
                    u.sent.retain(|p| !p.starts_with(&s.root));
                    u.scans.insert(s.root.clone(), Arc::new(s));
                    u.rev += 1;
                    self.drives.expire();
                }
                Ok(Some(Err(e))) => self.status = Some((trf!("Could not read {}: {e}", platform_drive_name(&r.root)), true)),
                Ok(None) => {}
                Err(TryRecvError::Empty) => {
                    self.ctx.request_repaint_after(Duration::from_millis(if u.open { 100 } else { 500 }));
                    u.running = Some(r);
                }
                Err(TryRecvError::Disconnected) => self.status = Some((tr!("The scan failed").to_owned(), true)),
            }
        }
        if let Some(g) = u.growing.as_ref().and_then(|rx| rx.try_recv().ok()) {
            (u.growing, u.growth) = (None, Some(g));
            u.rev += 1;
        }
        if u.open {
            // Going elsewhere in this tab closes the page.
            let place = self.map_place();
            if self.usage.over.get_or_insert_with(|| place.clone()) != &place {
                self.usage.open = false;
            }
        }
    }

    /// A file operation ended: what it took away no longer fills the drive.
    pub(super) fn usage_ops_done(&mut self) {
        let u = &mut self.usage;
        let gone = |p: &Path| std::fs::symlink_metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        let (gone, left): (Vec<_>, Vec<_>) = std::mem::take(&mut u.sent).into_iter().partition(|p| gone(p));
        u.sent = left;
        for p in gone {
            if let Some(s) = u.scans.values_mut().filter(|s| p.starts_with(&s.root)).max_by_key(|s| s.root.as_os_str().len()) {
                Arc::make_mut(s).remove(&p);
                u.rev += 1;
            }
        }
    }

    /// Actions while the page is in front. True: the action is dealt with.
    pub(super) fn usage_gate(&mut self, a: &Action) -> bool {
        if !self.usage.open {
            return false;
        }
        match a {
            Action::SortPicker => self.usage.open_sort = true,
            Action::FocusSearch => self.usage.find = true,
            Action::Back | Action::Up => self.usage_up(),
            Action::Refresh => self.usage_scan(),
            Action::CloseTab(k) if *k == self.tab => self.usage.open = false,
            a if cleanup_ui::leaves(a) => {
                self.usage.open = false;
                return false;
            }
            a => return cleanup_ui::about_files(a),
        }
        true
    }

    /// Out of the folder, or out of the page.
    fn usage_up(&mut self) {
        let u = &mut self.usage;
        let up = u.at.parent().filter(|_| !u.grew && u.drive.as_ref() != Some(&u.at)).map(Path::to_path_buf);
        match up {
            Some(p) => u.go(p),
            None if u.grew => u.grew = false,
            None => u.open = false,
        }
    }

    pub(super) fn usage_step(&mut self, step: isize) {
        self.usage.step(step, false);
    }

    pub(super) fn usage_entry(&self) -> Option<Entry> {
        let l = self.usage.cursor()?;
        Some(Entry { size: l.before.unwrap_or(0) + l.entry.size, ..l.entry.clone() })
    }

    pub(super) fn usage_sort(&self) -> Option<(ResultSort, bool, usize)> {
        let s = &self.usage.sort;
        s.first().map(|&(by, up)| (by, up, s.len() - 1))
    }

    fn usage_delete(&mut self) {
        let u = &mut self.usage;
        let picked = u.lines.iter().filter(|l| u.picks.has(&l.entry.path)).map(|l| l.entry.path.clone()).collect();
        let paths = results_ui::outermost(picked);
        if !paths.is_empty() {
            u.sent.extend(paths.iter().cloned());
            self.ops.submit(Op::Trash { paths });
        }
    }

    pub(super) fn usage_keys(&mut self, ctx: &egui::Context) {
        // An open menu has the keyboard: Esc closes only that.
        if egui::Popup::is_any_open(ctx) {
            return;
        }
        let keys = self.keymap.clone();
        let (mut esc, mut up, mut enter, mut all, mut invert, mut delete, mut undo) = Default::default();
        let mut moves: Vec<(isize, bool)> = Vec::new();
        let mut typed = String::new();
        let u = &mut self.usage;
        ctx.input_mut(|i| {
            use keymap::Command as C;
            undo = keys.pressed(i, C::Undo);
            esc = i.consume_key(Modifiers::NONE, Key::Escape);
            up = keys.pressed(i, C::Back) | keys.pressed(i, C::Up) | i.consume_key(Modifiers::NONE, Key::Backspace) | i.consume_key(Modifiers::NONE, Key::ArrowLeft);
            enter = i.consume_key(Modifiers::NONE, Key::Enter) | i.consume_key(Modifiers::NONE, Key::ArrowRight);
            all = keys.pressed(i, C::SelectAll);
            invert = keys.pressed(i, C::InvertSelection);
            delete = keys.pressed(i, C::Delete);
            u.open_sort |= keys.pressed(i, C::SortMenu);
            for (cmd, by) in [(C::SortName, ResultSort::Name), (C::SortType, ResultSort::Kind), (C::SortSize, ResultSort::Size)] {
                if keys.pressed(i, cmd) {
                    crate::search::sort_first(&mut u.sort, by);
                }
            }
            let page = u.page as isize;
            for (k, step) in [(Key::ArrowUp, -1), (Key::ArrowDown, 1), (Key::PageUp, -page), (Key::PageDown, page), (Key::Home, isize::MIN), (Key::End, isize::MAX)] {
                for (m, shift) in [(Modifiers::SHIFT, true), (Modifiers::NONE, false)] {
                    if i.consume_key(m, k) {
                        moves.push((step, shift));
                    }
                }
            }
            typed = typed_filter(i);
            // Nothing typed here is meant for the files behind the page.
            i.events.retain(|e| !matches!(e, egui::Event::Text(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_)));
        });
        if undo {
            self.apply(Action::Undo);
        }
        let u = &mut self.usage;
        if !typed.is_empty() {
            u.query.push_str(&typed);
            u.find = true;
        }
        moves.into_iter().for_each(|(step, shift)| u.step(step, shift));
        let list: Vec<&Path> = u.lines.iter().map(|l| l.entry.path.as_path()).collect();
        if all {
            u.picks.all(&list);
        }
        if invert {
            u.picks.invert(&list);
        }
        if delete {
            self.usage_delete();
        } else if enter {
            if let Some(p) = self.usage.cursor().filter(|l| l.entry.is_dir).map(|l| l.entry.path.clone()) {
                self.usage.go(p);
            }
        } else if esc && !self.usage.query.is_empty() {
            self.usage.query.clear();
        } else if esc && self.usage.running.is_some() {
            self.usage_stop();
        } else if esc || up {
            self.usage_up();
        }
    }

    // ------------------------------------------------------------------
    // Drawing

    pub(super) fn usage_view(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let full = ui.available_rect_before_wrap();
        ui.painter().rect_filled(full, 0.0, pal.over_sheet());
        let drives = self.all_drives();
        self.drives.refresh(&drives);
        let mut body = ui.new_child(egui::UiBuilder::new().max_rect(full.shrink2(vec2(theme::SP_M, theme::SP_S))).layout(egui::Layout::top_down(egui::Align::Min)));
        body.set_clip_rect(full.intersect(ui.clip_rect()));
        let ui = &mut body;
        ui.spacing_mut().item_spacing = vec2(theme::SP_S, theme::SP_XS);
        self.usage_head(ui, &drives);
        let Some(s) = self.usage.scan().cloned() else {
            self.usage_empty(ui);
            return;
        };
        ui.add_space(theme::SP_XS);
        self.usage_tools(ui, &s);
        ui.add_space(theme::SP_XS);
        if self.usage.grew {
            self.usage_compare(&s);
        }
        self.usage.arrange();
        let mut asks = Vec::new();
        let area = ui.available_rect_before_wrap();
        if self.usage.grew {
            self.usage_grew(ui, &s, &mut asks);
        } else {
            let (map, list) = if area.width() > 620.0 {
                let w = (area.width() * 0.36).clamp(270.0, 440.0);
                area.split_left_right_at_x(area.right() - w)
            } else {
                area.split_top_bottom_at_fraction(0.45)
            };
            self.usage_map(ui, map.with_max_x(map.right() - if area.width() > 620.0 { theme::SP_M } else { 0.0 }), &s, &mut asks);
            let mut l = ui.new_child(egui::UiBuilder::new().max_rect(list).layout(egui::Layout::top_down(egui::Align::Min)));
            self.usage_list(&mut l, &s, &mut asks);
        }
        for a in asks {
            match a {
                Ask::Enter(p) => self.usage.go(p),
                Ask::Do(a) => self.actions.push(a),
                Ask::Delete => self.usage_delete(),
            }
        }
    }

    /// The drive, the button, and how far the scan is.
    fn usage_head(&mut self, ui: &mut Ui, drives: &[PathBuf]) {
        let pal = self.pal;
        let drive = self.usage.drive.clone();
        let here = self.usage.running.as_ref().is_some_and(|r| Some(&r.root) == drive.as_ref());
        let mut pick = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr!("Drive map")).font(theme::heading(theme::TEXT_XL)).color(pal.text));
            ui.add_space(theme::SP_S);
            let name = drive.as_deref().map(platform_drive_name).unwrap_or_else(|| tr!("Choose a drive").to_owned());
            drop_button(ui, &pal, &name, |ui| {
                menu_look(ui);
                for d in drives {
                    if menu_pick(ui, &pal, &platform_drive_name(d), Some(d) == drive.as_ref()).clicked() {
                        pick = Some(d.clone());
                        ui.close();
                    }
                }
            });
            if here {
                if ui.button(tr!("Stop")).clicked() {
                    self.usage_stop();
                }
            } else {
                let t = if self.usage.scan().is_some() { tr!("Scan again") } else { tr!("Scan") };
                let b = primary_button(ui, t);
                if ui.add_enabled(drive.is_some() && self.usage.running.is_none(), b).on_hover_text(self.keymap.label(keymap::Command::Refresh)).clicked() {
                    self.usage_scan();
                }
                if drive.as_deref().is_some_and(|d| self.has_table(d).is_some()) {
                    ui.checkbox(&mut self.usage.fast, tr!("Fast scan as administrator"))
                        .on_hover_text(tr!("Windows asks for your permission. Then the whole drive is read at once instead of folder by folder, including folders that are closed to you. Nothing is changed."));
                }
            }
        });
        if here {
            let (part, text) = self.usage_progress().unwrap_or_default();
            thin_bar(ui, &pal, part.unwrap_or(0.0), ui.available_width(), pal.accent);
            let folder = self.usage.running.as_ref().and_then(|r| Some(r.progress.folder.try_lock().ok()?.display().to_string())).unwrap_or_default();
            let t = if text.is_empty() { tr!("Starting…").to_owned() } else if folder.is_empty() { text } else { format!("{text} · {folder}") };
            ui.add(egui::Label::new(RichText::new(t).size(theme::TEXT_S).color(pal.muted)).truncate());
        } else if let Some(s) = self.usage.scan() {
            let mut t = vec![trf!("Scanned: {}", fs::format_time(Some(s.when))), trf!("{} in {}", fs::format_size(s.tree.bytes(0)), crate::i18n::files(s.tree.files(0) as u64))];
            let unread = s.tree.unread();
            if unread > 0 {
                t.push(trf!("folders that could not be read: {}", unread));
            }
            if s.hidden > s.tree.bytes(0) / 50 && s.hidden > 1 << 30 {
                t.push(trf!("not seen: {}", fs::format_size(s.hidden)));
            }
            t.extend(self.usage.note.clone());
            ui.add(egui::Label::new(RichText::new(t.join(" · ")).size(theme::TEXT_S).color(pal.muted)).truncate());
        }
        if let Some(d) = pick {
            self.map_pick(Some(d));
        }
    }

    fn usage_empty(&mut self, ui: &mut Ui) {
        if self.usage.running.as_ref().is_some_and(|r| Some(&r.root) == self.usage.drive.as_ref()) || self.usage.loading.is_some() {
            return;
        }
        let pal = self.pal;
        ui.add_space(theme::SP_M);
        let t = tr!("Shows which folders and files take up the space on a drive, as a map. After a scan, folders also show their size in all lists, and later scans tell you which folders grew.");
        ui.add(egui::Label::new(RichText::new(t).color(pal.text)).wrap());
        if self.usage.drive.as_deref().and_then(|d| self.drives.get(d)).is_some_and(|d| d.kind == DriveKind::Network) {
            let t = tr!("A network drive is read folder by folder, which can take a while. You can go on working meanwhile.");
            ui.add(egui::Label::new(RichText::new(t).color(pal.muted)).wrap());
        }
    }

    /// Where the map is, what is shown, and the tools for the list.
    fn usage_tools(&mut self, ui: &mut Ui, s: &Scan) {
        let pal = self.pal;
        ui.horizontal(|ui| {
            for (grew, label) in [(false, tr!("Map")), (true, tr!("What grew"))] {
                if ui.add(egui::Button::new(label).selected(self.usage.grew == grew)).clicked() && self.usage.grew != grew {
                    self.usage.grew = grew;
                    self.usage.query.clear();
                    self.usage.picks.clear();
                }
            }
            ui.add_space(theme::SP_S);
            let grew = self.usage.grew;
            let u = &mut self.usage;
            let w = (ui.available_width() - 260.0).clamp(90.0, 260.0);
            find_box(ui, Id::unique("map_find"), &mut u.query, tr!("Find in this list"), w, &mut u.find);
            filter_menu(ui, &pal, &mut u.query, |_, _| {});
            let label = |k: ResultSort| if grew && k == ResultSort::Size { tr!("Growth") } else { k.label() };
            let fields: &[ResultSort] = if grew { &[ResultSort::Size, ResultSort::Name, ResultSort::Folder] } else { &[ResultSort::Size, ResultSort::Name, ResultSort::Kind] };
            sort_menu_button(ui, &pal, &mut u.sort, fields, label, std::mem::take(&mut u.open_sort));
        });
        if self.usage.grew {
            return;
        }
        let at = self.usage.at.clone();
        let mut to = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let mut parts: Vec<&Path> = at.ancestors().take_while(|p| p.starts_with(&s.root)).collect();
            parts.reverse();
            let size = s.node(&at).map(|k| fs::format_size(s.tree.bytes(k))).unwrap_or_default();
            // The last ones matter most.
            let skip = parts.len().saturating_sub((ui.available_width() / 130.0) as usize).min(parts.len().saturating_sub(1));
            for (n, p) in parts.iter().enumerate().filter(|(n, _)| *n == 0 || *n >= skip) {
                if n > 0 {
                    let (r, _) = ui.allocate_exact_size(vec2(12.0, 18.0), Sense::hover());
                    paint_glyph(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(9.0)), Glyph::Chevron, pal.muted);
                }
                let last = n + 1 == parts.len();
                let name = if n == 0 { platform_drive_name(p) } else { fs::display_name(p) };
                let t = RichText::new(name).color(if last { pal.text } else { pal.muted });
                if ui.add(egui::Button::new(if last { t.strong() } else { t }).frame(false).truncate()).clicked() && !last {
                    to = Some(p.to_path_buf());
                }
            }
            ui.add_space(theme::SP_S);
            ui.label(RichText::new(size).color(pal.muted));
        });
        if let Some(p) = to {
            self.usage.go(p);
        }
    }

    fn usage_map(&mut self, ui: &mut Ui, area: Rect, s: &Scan, asks: &mut Vec<Ask>) {
        let pal = self.pal;
        let t = &s.tree;
        let Some(at) = s.node(&self.usage.at) else { return };
        let map = area.with_max_y(area.bottom() - 22.0);
        let mut foot = ui.new_child(egui::UiBuilder::new().max_rect(area.with_min_y(map.bottom() + 4.0)).layout(egui::Layout::left_to_right(egui::Align::Center)));
        foot.set_clip_rect(area.intersect(ui.clip_rect()));
        legend(&mut foot, &pal);
        let resp = ui.interact(map, Id::unique("drive_map"), Sense::click());
        let mut all = Vec::new();
        tiles(t, at, map, DEEP, &mut all);
        let p = ui.painter().with_clip_rect(map.intersect(ui.clip_rect()));
        if all.is_empty() {
            p.text(map.center(), Align2::CENTER_CENTER, tr!("This folder is empty"), FontId::proportional(theme::TEXT_M), pal.muted);
        }
        // Inner boxes come after the outer ones.
        let under = |at: Option<egui::Pos2>| at.and_then(|m| all.iter().rposition(|t| t.rect.contains(m)));
        let hot = under(resp.hover_pos());
        let round = pal.r.min(3.0);
        for (k, b) in all.iter().enumerate() {
            let fill = tile_color(&pal, b.what);
            p.rect_filled(b.rect, round, if hot == Some(k) { mix(fill, pal.text, 0.14) } else { fill });
            let (w, h) = (b.rect.width() - 10.0, b.rect.height());
            if w < 30.0 || h < 15.0 || b.what == What::Rest && w < 70.0 {
                continue;
            }
            let name = if b.what == What::Rest { tr!("Everything smaller").to_owned() } else { t.label(b.node) };
            let size = fs::format_size(b.bytes);
            let (small, at) = (FontId::proportional(theme::TEXT_S), b.rect.min + vec2(5.0, 2.0));
            if b.what == What::Open || h < 34.0 {
                line(&p, at, w, &format!("{name}  {size}"), small, pal.text);
            } else {
                line(&p, at, w, &name, small.clone(), pal.text);
                line(&p, at + vec2(0.0, 15.0), w, &size, small, pal.text.gamma_multiply(0.75));
            }
        }
        // What is selected in the list.
        let marks = all.iter().filter(|b| b.what != What::Rest).filter(|b| self.usage.picks.has(&s.path(b.node)));
        marks.for_each(|b| {
            p.rect_stroke(b.rect, round, Stroke::new(2.0, pal.text), egui::StrokeKind::Inside);
        });

        if resp.secondary_clicked() {
            self.usage.menu = under(resp.interact_pointer_pos()).filter(|k| all[*k].what != What::Rest).map(|k| all[k].node);
        }
        if resp.clicked()
            && let Some(b) = under(resp.interact_pointer_pos()).map(|k| all[k])
        {
            let path = s.path(b.node);
            if t.is_dir(b.node) {
                // A box for the small things leads to the folder they are in.
                if b.node != at {
                    asks.push(Ask::Enter(path));
                }
            } else {
                if let Some(dir) = path.parent().filter(|d| *d != self.usage.at) {
                    self.usage.go(dir.to_path_buf());
                }
                self.usage.picks.click(&[&path], 0, Click::Only);
                self.usage.picks.reveal = true;
            }
        }
        if let Some(n) = self.usage.menu {
            resp.context_menu(|ui| item_menu(ui, &s.path(n), t.is_dir(n), true, asks));
        }
        if let Some(b) = hot.map(|k| all[k]) {
            let mut text = if b.what == What::Rest { trf!("Everything smaller in {}", s.path(b.node).display()) } else { s.path(b.node).display().to_string() };
            text.push_str(&format!("\n{} · ", fs::format_size(b.bytes)));
            text.push_str(&trf!("{} of the drive", percent(b.bytes, t.bytes(0))));
            if t.is_dir(b.node) && b.what != What::Rest {
                text.push_str(&format!(" · {}", crate::i18n::files(t.files(b.node) as u64)));
            }
            resp.on_hover_text_at_pointer(text);
        }
    }

    /// The lines, whatever they look like.
    fn usage_lines(&mut self, ui: &mut Ui, row_h: f32, asks: &mut Vec<Ask>, draw: impl Fn(&Ui, &Palette, Rect, &Line)) {
        let pal = self.pal;
        let in_map = !self.usage.grew;
        let u = &mut self.usage;
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        // Below: what is selected, and the button for it.
        let all = ui.available_rect_before_wrap();
        let (list, foot) = all.split_top_bottom_at_y(all.bottom() - 36.0);
        let (n, bytes) = u.lines.iter().filter(|l| u.picks.has(&l.entry.path)).fold((0, 0), |(n, b), l| (n + 1, b + l.before.unwrap_or(0) + l.entry.size));
        let mut f = ui.new_child(egui::UiBuilder::new().max_rect(foot).layout(egui::Layout::right_to_left(egui::Align::Center)));
        if n > 0 && f.button(to_bin()).on_hover_text(self.keymap.label(keymap::Command::Delete)).clicked() {
            asks.push(Ask::Delete);
        }
        f.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let (t, c) = if n > 0 { (trf!("{n} selected · {}", fs::format_size(bytes)), pal.accent) } else { (crate::i18n::items(u.lines.len()), pal.muted) };
            ui.add(egui::Label::new(RichText::new(t).size(theme::TEXT_S).color(c)).truncate());
        });
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(list).layout(egui::Layout::top_down(egui::Align::Min)));
        let ui = &mut ui;
        if u.lines.is_empty() {
            if !u.query.is_empty() {
                ui.label(RichText::new(tr!("    No matches")).color(pal.muted));
            }
            return;
        }
        let paths: Vec<&Path> = u.lines.iter().map(|l| l.entry.path.as_path()).collect();
        u.page = ((list.height() / row_h) as usize).max(1);
        let mut area = egui::ScrollArea::vertical().id_salt(("map_list", in_map)).auto_shrink([false, false]);
        let kept = Id::unique(("map_offset", in_map));
        if std::mem::take(&mut u.picks.reveal)
            && let Some(row) = u.picks.cursor(&paths)
        {
            let now: f32 = ui.data(|d| d.get_temp(kept)).unwrap_or(0.0);
            let top = row as f32 * row_h;
            if top < now {
                area = area.vertical_scroll_offset(top);
            } else if top + row_h > now + list.height() {
                area = area.vertical_scroll_offset(top + row_h - list.height());
            }
        }
        let mut click = None;
        let out = area.show_rows(ui, row_h, u.lines.len(), |ui, range| {
            for row in range {
                let l = &u.lines[row];
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
                let resp = ui.interact(r, ui.scope_id().with(("map_line", &l.entry.path)), Sense::click());
                if u.picks.has(&l.entry.path) {
                    ui.painter().rect_filled(r, pal.r, pal.tint(0.22));
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, pal.r, pal.hover);
                }
                if u.picks.is_cursor(&l.entry.path) {
                    ui.painter().rect_stroke(r, pal.r, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
                }
                draw(ui, &pal, r, l);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &l.entry.name));
                if resp.double_clicked() && l.entry.is_dir {
                    asks.push(Ask::Enter(l.entry.path.clone()));
                } else if resp.clicked() {
                    click = Some((row, Click::of(ui.input(|i| i.modifiers), false)));
                } else if resp.secondary_clicked() && !u.picks.has(&l.entry.path) {
                    click = Some((row, Click::Only));
                }
                if l.files > 1 {
                    resp.clone().on_hover_text(format!("{}\n{}", l.entry.name, crate::i18n::files(l.files as u64)));
                }
                resp.context_menu(|ui| {
                    item_menu(ui, &l.entry.path, l.entry.is_dir, in_map, asks);
                    ui.separator();
                    if ui.button(to_bin()).clicked() {
                        asks.push(Ask::Delete);
                        ui.close();
                    }
                });
            }
        });
        ui.data_mut(|d| d.insert_temp(kept, out.state.clamped_offset().y));
        if let Some((row, how)) = click {
            u.picks.click(&paths, row, how);
        }
    }

    fn usage_list(&mut self, ui: &mut Ui, s: &Scan, asks: &mut Vec<Ask>) {
        let Some(at) = s.node(&self.usage.at) else { return };
        let all = s.tree.bytes(at);
        let (small, n) = s.tree.small(at);
        if n > 0 {
            let t = trf!("Smaller files in this folder: {} in {}", fs::format_size(small), crate::i18n::files(n as u64));
            ui.add(egui::Label::new(RichText::new(t).size(theme::TEXT_S).color(self.pal.muted)).truncate());
        }
        let most = self.usage.lines.iter().map(|l| l.entry.size).max().unwrap_or(1).max(1);
        self.usage_lines(ui, ROW_H, asks, |ui, pal, r, l| {
            let p = ui.painter();
            paint_icon(p, Rect::from_center_size(r.left_center() + vec2(14.0, 0.0), Vec2::splat(15.0)), if l.entry.is_dir { IconKind::Folder } else { file_kind(&l.entry.name) }, false);
            let font = FontId::proportional(theme::TEXT_S);
            let mid = |x: f32| egui::pos2(x, r.center().y);
            p.text(mid(r.right() - 6.0), Align2::RIGHT_CENTER, percent(l.entry.size, all), font.clone(), pal.muted);
            p.text(mid(r.right() - 42.0), Align2::RIGHT_CENTER, fs::format_size(l.entry.size), font, pal.text);
            let bar = Rect::from_min_max(mid(r.right() - 160.0) - vec2(0.0, 3.0), mid(r.right() - 104.0) + vec2(0.0, 3.0));
            p.rect_filled(bar, 3.0, pal.text.gamma_multiply(0.10));
            let w = (bar.width() * l.entry.size as f32 / most as f32).max(1.5);
            let w = if l.entry.size > 0 { w } else { 0.0 };
            p.rect_filled(bar.with_max_x(bar.left() + w), 3.0, tile_color(pal, if l.entry.is_dir { What::Folder } else { What::File }));
            let x = r.left() + 28.0;
            line(p, egui::pos2(x, r.top() + 5.5), bar.left() - 8.0 - x, &l.entry.name, FontId::proportional(theme::TEXT_M), pal.text);
        });
    }

    /// Have the comparison made that the list of what grew is about to show.
    fn usage_compare(&mut self, s: &Arc<Scan>) {
        let u = &mut self.usage;
        let key = (s.root.clone(), s.when, u.base);
        if u.growth_for.as_ref() != Some(&key) {
            let (s, base) = (s.clone(), u.base);
            u.growing = background(&self.ctx, move || compare(&s, base));
            (u.growth, u.growth_for) = (None, Some(key));
            u.rev += 1;
        }
    }

    fn usage_grew(&mut self, ui: &mut Ui, s: &Scan, asks: &mut Vec<Ask>) {
        let pal = self.pal;
        let Some(g) = &self.usage.growth else {
            ui.spinner();
            return;
        };
        let words = |ui: &mut Ui, t: &str| {
            ui.add_space(theme::SP_M);
            ui.add(egui::Label::new(RichText::new(t).color(pal.text)).wrap());
        };
        let Some(base) = &g.base else {
            let t = if s.admin { tr!("This was the first fast scan of this drive. After the next one you see here which folders grew.") } else { tr!("This was the first scan of this drive. After the next one you see here which folders grew.") };
            words(ui, t);
            return;
        };
        let mut pick = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr!("Compared with")).color(pal.muted));
            drop_button(ui, &pal, &fs::format_time(Some(base.when)), |ui| {
                menu_look(ui);
                for p in &g.past {
                    if menu_pick(ui, &pal, &fs::format_time(Some(p.when)), p == base).clicked() {
                        pick = Some(p.when);
                        ui.close();
                    }
                }
            });
            ui.label(RichText::new(trf!("the whole drive: {}", more(g.net))).color(pal.text));
        });
        if g.grown.is_empty() {
            words(ui, tr!("No folder grew notably."));
        }
        if pick.is_some() {
            self.usage.base = pick;
        }
        self.usage_lines(ui, TALL, asks, |ui, pal, r, l| {
            let p = ui.painter();
            paint_icon(p, Rect::from_center_size(r.left_center() + vec2(16.0, 0.0), Vec2::splat(17.0)), IconKind::Folder, false);
            let before = l.before.unwrap_or(0);
            let small = FontId::proportional(theme::TEXT_S);
            let right = r.right() - 8.0;
            p.text(egui::pos2(right, r.top() + 13.0), Align2::RIGHT_CENTER, more(l.entry.size as i64), FontId::proportional(theme::TEXT_M), pal.text);
            let was = if before == 0 { trf!("new, {}", fs::format_size(l.entry.size)) } else { trf!("{} before, {} now", fs::format_size(before), fs::format_size(before + l.entry.size)) };
            p.text(egui::pos2(right, r.top() + 30.0), Align2::RIGHT_CENTER, was, small.clone(), pal.muted);
            let x = r.left() + 34.0;
            line(p, egui::pos2(x, r.top() + 4.0), right - 150.0 - x, &l.entry.name, FontId::proportional(theme::TEXT_M), pal.text);
            let dir = l.entry.path.parent().map(|d| d.display().to_string()).unwrap_or_default();
            line(p, egui::pos2(x, r.top() + 23.0), right - 150.0 - x, &dir, small, pal.muted);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::Builder;

    fn area() -> Rect {
        Rect::from_min_size(egui::pos2(10.0, 20.0), vec2(600.0, 400.0))
    }

    #[test]
    fn boxes_are_as_big_as_what_they_stand_for() {
        let sizes = [500.0, 300.0, 100.0, 50.0, 25.0, 24.0, 1.0];
        let boxes = cut(&sizes, area());
        assert_eq!(boxes.len(), sizes.len());
        for (k, (s, b)) in sizes.iter().zip(&boxes).enumerate() {
            let want = s / 1000.0 * 240_000.0;
            assert!((b.area() as f64 - want).abs() < want * 0.02, "{k}: {b} {want}");
            assert!(area().expand(0.1).contains_rect(*b));
            let long = (b.width() / b.height()).max(b.height() / b.width());
            // A tiny last one gets the strip that is left, however thin.
            assert!(long < 6.0 || *s < 10.0, "{k}: {b}");
            assert!(boxes[..k].iter().all(|o| !o.shrink(0.1).intersects(b.shrink(0.1))));
        }
        assert!(cut(&[], area()).is_empty());
    }

    #[test]
    fn the_map_shows_folders_in_folders() {
        const MB: u64 = 1 << 20;
        let mut b = Builder::new();
        let a = b.folder(0, b"a").unwrap();
        let x = b.folder(a, b"x").unwrap();
        b.file(x, b"film", 700 * MB);
        b.file(x, b"note", 1);
        b.file(0, b"disk image", 200 * MB);
        (0..3000).for_each(|k| b.file(0, format!("{k}").as_bytes(), MB / 30));
        let t = b.finish();
        let mut all = Vec::new();
        tiles(&t, 0, area(), DEEP, &mut all);
        let got: Vec<(What, String)> = all.iter().map(|b| (b.what, t.label(b.node))).collect();
        let want = [(What::Open, "a"), (What::Open, "x"), (What::File, "film"), (What::Rest, "x"), (What::File, "disk image"), (What::Rest, "")];
        assert_eq!(got, want.map(|(w, n)| (w, n.to_owned())));
        assert!(all[0].rect.contains_rect(all[1].rect) && all[1].rect.contains_rect(all[2].rect));
        all.clear();
        tiles(&t, 0, Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(5.0, 5.0)), DEEP, &mut all);
        assert!(all.is_empty());
    }
}
