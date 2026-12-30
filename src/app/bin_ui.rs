//! The CircleBack bin window: what was deleted on drives without a Recycle Bin,
//! to put back or to delete for good. Also looks into the bins now and then, and
//! deletes what is old if the user chose that.

use super::cleanup_ui::tick_box;
use super::list_tools::{Picks, filter_menu, find_box, sort_menu_button, typed_filter};
use super::results_ui::cell_text;
use super::*;
use crate::drivebin::{self, Kept};
use crate::filter::Filter;
use crate::keymap::Command as C;
use crate::search::{Levels, ResultSort, sort_entries, sort_first};
use crossbeam_channel::{Receiver, Sender, unbounded};
use std::time::{Duration, Instant, SystemTime};

/// How long a delete button waits for the second click.
const ARMED_FOR: Duration = Duration::from_secs(5);
/// The second click counts only after this.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Old files are looked for this long after the start, after the choice was
/// changed (time to change one's mind), and then again and again.
const AFTER_START: Duration = Duration::from_secs(2 * 60);
const AFTER_CHANGE: Duration = Duration::from_secs(10 * 60);
const EVERY: Duration = Duration::from_secs(60 * 60);
/// Days that can be chosen; 0 is never.
const DAYS: [u32; 7] = [0, 1, 7, 14, 30, 60, 90];

fn days_label(d: u32) -> String {
    match d {
        0 => tr!("Never##empty bin").to_owned(),
        1 => tr!("After 1 day").to_owned(),
        n => trf!("After {n} days"),
    }
}

/// Which button waits for the second click.
#[derive(Clone, Copy, PartialEq)]
enum Armed {
    Picked,
    All,
}

struct Found {
    root: PathBuf,
    /// The same for every way to the drive.
    key: PathBuf,
    items: std::io::Result<Vec<Kept>>,
    storage: Option<(Option<PathBuf>, PathBuf)>,
}

/// What is in the bin of a network storage.
struct FoundThere {
    root: PathBuf,
    items: std::io::Result<Vec<Kept>>,
}

struct Bin {
    root: PathBuf,
    items: Vec<Kept>,
    /// A network drive that didn't answer.
    away: bool,
    /// The bin of the network storage itself, and first the folder
    /// to look at, if anything can be seen there.
    storage: Option<(Option<PathBuf>, PathBuf)>,
}

pub(super) struct Bins {
    ctx: egui::Context,
    /// Delete what has been in a bin for so many days (0: never).
    pub days: u32,
    /// There is a drive that can have one.
    possible: bool,
    drives: HashMap<PathBuf, Bin>,
    /// The window shows the bins of the network storage, not ours.
    there: bool,
    /// What is in those, by drive, and the drives being asked.
    theirs: HashMap<PathBuf, Vec<Kept>>,
    found_there: (Sender<FoundThere>, Receiver<FoundThere>),
    asking_there: HashSet<PathBuf>,
    again_there: HashSet<PathBuf>,
    /// All of it, newest first.
    rows: Vec<Kept>,
    found: (Sender<Found>, Receiver<Found>),
    /// Drives that are being looked at, those to look at once more after
    /// that, and those where old files are to go.
    asking: HashSet<PathBuf>,
    again: HashSet<PathBuf>,
    purge: HashSet<PathBuf>,
    seen: Option<u64>,
    due: Instant,
    /// Old files that were sent off already: one that can't be deleted is not
    /// tried again every hour.
    tried: HashSet<PathBuf>,
    sizes: HashMap<PathBuf, Option<u64>>,
    sized: (Sender<(PathBuf, Option<u64>)>, Receiver<(PathBuf, Option<u64>)>),
    picks: Picks,
    /// On its way out.
    sent: HashSet<PathBuf>,
    query: String,
    sort: Levels,
    /// Give the search box the keyboard, open the sort menu.
    find: bool,
    open_sort: bool,
    /// What passes the filter, in order, and what that was made for: the
    /// counter goes up when something about the files changed.
    shown: Vec<Kept>,
    shown_for: Option<(u64, String, Levels)>,
    rev: u64,
    armed: Option<(Armed, Instant)>,
}

impl Bins {
    pub fn new(ctx: egui::Context, days: u32) -> Self {
        Self {
            ctx,
            days,
            possible: false,
            drives: HashMap::new(),
            there: false,
            theirs: HashMap::new(),
            found_there: unbounded(),
            asking_there: HashSet::new(),
            again_there: HashSet::new(),
            rows: Vec::new(),
            found: unbounded(),
            asking: HashSet::new(),
            again: HashSet::new(),
            purge: HashSet::new(),
            seen: None,
            due: Instant::now() + AFTER_START,
            tried: HashSet::new(),
            sizes: HashMap::new(),
            sized: unbounded(),
            picks: Picks::default(),
            sent: HashSet::new(),
            query: String::new(),
            sort: vec![(ResultSort::Modified, false)],
            find: false,
            open_sort: false,
            shown: Vec::new(),
            shown_for: None,
            rev: 0,
            armed: None,
        }
    }

    pub fn count(&self) -> usize {
        self.drives.values().map(|b| b.items.len()).sum()
    }

    pub fn possible(&self) -> bool {
        self.possible && drivebin::ON.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_days(&mut self, days: u32) {
        if days != self.days {
            self.days = days;
            self.due = Instant::now() + AFTER_CHANGE;
            self.tried.clear();
        }
    }

    /// Ask one drive, on a thread of its own: one that is away can take long.
    fn ask(&mut self, root: PathBuf) {
        if !self.asking.insert(root.clone()) {
            self.again.insert(root);
            return;
        }
        let (tx, ctx, r) = (self.found.0.clone(), self.ctx.clone(), root.clone());
        let started = std::thread::Builder::new().name("bin".into()).spawn(move || {
            let key = r.canonicalize().map_or_else(|_| r.clone(), |p| PathBuf::from(p.to_string_lossy().to_lowercase()));
            let items = drivebin::list(&r);
            let storage = drivebin::storage_folder(&r).map(|s| (drivebin::seen_in(&s), s));
            let _ = tx.send(Found { root: r, key, items, storage });
            ctx.request_repaint();
        });
        if started.is_err() {
            self.asking.remove(&root);
        }
    }

    /// The same for the bin of the storage. That can be a lot, so only once
    /// somebody wants to see it.
    fn ask_there(&mut self, root: PathBuf) {
        if !self.asking_there.insert(root.clone()) {
            self.again_there.insert(root);
            return;
        }
        let (tx, ctx, r) = (self.found_there.0.clone(), self.ctx.clone(), root.clone());
        let started = std::thread::Builder::new().name("bin-there".into()).spawn(move || {
            let items = drivebin::list_storage(&r);
            let _ = tx.send(FoundThere { root: r, items });
            ctx.request_repaint();
        });
        if started.is_err() {
            self.asking_there.remove(&root);
        }
    }

    fn look_there(&mut self) {
        let roots: Vec<PathBuf> = self.drives.values().filter(|b| b.storage.is_some()).map(|b| b.root.clone()).collect();
        self.theirs.retain(|r, _| roots.contains(r));
        roots.into_iter().for_each(|r| self.ask_there(r));
    }

    fn show_there(&mut self, there: bool) {
        self.there = there;
        self.picks.clear();
        self.armed = None;
        if there {
            self.look_there();
        }
        self.collect();
    }

    fn look(&mut self) {
        self.seen = Some(drivebin::changes());
        let roots = drivebin::roots();
        self.possible = !roots.is_empty();
        self.drives.retain(|_, b| roots.contains(&b.root));
        self.collect();
        for r in roots {
            self.ask(r);
        }
    }

    fn collect(&mut self) {
        let ours = self.drives.values().flat_map(|b| &b.items);
        let theirs = self.theirs.values().flatten();
        // Adding up again takes long: sizes stay while the other list is shown.
        let there: HashSet<&PathBuf> = ours.clone().chain(theirs.clone()).map(|k| &k.path).collect();
        self.sizes.retain(|p, _| there.contains(p));
        self.rows = if self.there { theirs.cloned().collect() } else { ours.cloned().collect() };
        // Drive by drive they are in order already, by name within a delete.
        self.rows.sort_by(|a, b| b.deleted.cmp(&a.deleted));
        self.rev += 1;
    }

    /// `idle`: no file operation is running. Returns what is to be deleted
    /// because it is old.
    pub fn poll(&mut self, idle: bool, open: bool) -> Vec<PathBuf> {
        let mut old = Vec::new();
        if idle && self.seen != Some(drivebin::changes()) {
            self.sent.clear();
            self.rev += 1;
            self.look();
            if open && self.there {
                self.look_there();
            }
        }
        if self.days > 0 {
            if Instant::now() >= self.due {
                self.due = Instant::now() + EVERY;
                self.look();
                self.purge = self.asking.clone();
            }
            self.ctx.request_repaint_after(self.due.saturating_duration_since(Instant::now()));
        }
        while let Ok(f) = self.found.1.try_recv() {
            self.asking.remove(&f.root);
            let away = f.items.is_err() && crate::recycle::drive_of(&f.root).1;
            let items = f.items.unwrap_or_default();
            if self.purge.remove(&f.root) && self.days > 0 {
                let now = SystemTime::now();
                old.extend(items.iter().filter(|k| k.older_than(self.days, now)).map(|k| k.path.clone()).filter(|p| self.tried.insert(p.clone())));
            }
            // One bin reached in two ways is shown once, with the drive letter.
            if self.drives.get(&f.key).is_none_or(|b| b.root == f.root || b.root.as_os_str().len() > f.root.as_os_str().len()) {
                self.drives.insert(f.key, Bin { root: f.root.clone(), items, away, storage: f.storage });
            }
            self.collect();
            if self.again.remove(&f.root) {
                self.ask(f.root);
            }
        }
        while let Ok(f) = self.found_there.1.try_recv() {
            self.asking_there.remove(&f.root);
            // What can't be read is told below the list.
            self.theirs.insert(f.root.clone(), f.items.unwrap_or_default());
            self.collect();
            if self.again_there.remove(&f.root) {
                self.ask_there(f.root);
            }
        }
        while let Ok((p, n)) = self.sized.1.try_recv() {
            match n {
                Some(n) => self.sizes.insert(p, Some(n)),
                // A job came up: later again.
                None => self.sizes.remove(&p),
            };
            self.rev += 1;
        }
        if open && idle {
            self.measure();
        }
        old
    }

    /// Add up the folders, once each.
    fn measure(&mut self) {
        let new: Vec<PathBuf> = self.rows.iter().filter(|k| k.is_dir && !self.sizes.contains_key(&k.path)).map(|k| k.path.clone()).collect();
        if new.is_empty() {
            return;
        }
        self.sizes.extend(new.iter().map(|p| (p.clone(), None)));
        let (tx, ctx) = (self.sized.0.clone(), self.ctx.clone());
        let _ = std::thread::Builder::new().name("bin-sizes".into()).spawn(move || {
            for p in new {
                let n = crate::tally::idle_size(&p);
                if tx.send((p, n)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
    }

    fn size(&self, k: &Kept) -> Option<u64> {
        if k.is_dir { self.sizes.get(&k.path).copied().flatten() } else { Some(k.size) }
    }

    /// As the filter and the sort see it: where it was, and when it was deleted.
    fn entry(&self, k: &Kept) -> Entry {
        let size = self.size(k).unwrap_or(0);
        Entry { name: k.name.clone(), name_lower: k.name.to_lowercase(), path: k.home(), is_dir: k.is_dir, size, modified: k.deleted, ..Entry::default() }
    }

    /// Work out what is shown, when something about it changed.
    fn arrange(&mut self) {
        let key = (self.rev, self.query.trim().to_lowercase(), self.sort.clone());
        if self.shown_for.as_ref() == Some(&key) {
            return;
        }
        let f = Filter::parse(&key.1);
        let rows: Vec<&Kept> = self.rows.iter().filter(|k| !self.sent.contains(&k.path)).collect();
        let all: Vec<Entry> = rows.iter().map(|k| self.entry(k)).collect();
        let mut idx: Vec<usize> = (0..all.len()).filter(|&k| f.is_empty() || f.matches_path(&all[k])).collect();
        // What ties stays as it came: the newest first.
        sort_entries(&all, &mut idx, &self.sort, |a, b| a.cmp(&b));
        let shown: Vec<Kept> = idx.into_iter().map(|k| rows[k].clone()).collect();
        let same = |a: &[Kept], b: &[Kept]| a.len() == b.len() && a.iter().map(|k| &k.path).collect::<HashSet<_>>() == b.iter().map(|k| &k.path).collect();
        if !same(&shown, &self.shown) {
            // A second click must mean what the first one was about.
            self.armed = None;
        }
        self.shown = shown;
        let paths: Vec<&Path> = self.shown.iter().map(|k| k.path.as_path()).collect();
        self.picks.keep_shown(&paths);
        self.shown_for = Some(key);
    }

    /// "12 items · 3.4 GB"
    fn sum<'a>(&self, items: impl Iterator<Item = &'a Kept>) -> String {
        let (mut n, mut bytes, mut all) = (0, 0, true);
        for k in items {
            n += 1;
            let s = self.size(k);
            all &= s.is_some();
            bytes += s.unwrap_or(0);
        }
        let size = fs::format_size(bytes);
        format!("{} · {}{size}", crate::i18n::items(n), if all { "" } else { "> " })
    }
}

/// How long deleted files stay, for this window and Settings.
pub(super) fn days_choice(ui: &mut Ui, id: &str, days: &mut u32) {
    egui::ComboBox::from_id_salt(id).width(150.0).selected_text(days_label(*days)).show_ui(ui, |ui| {
        for d in DAYS {
            ui.selectable_value(days, d, days_label(d));
        }
    });
}

pub(super) fn settings(ui: &mut Ui, pal: &Palette, on: &mut bool, days: &mut u32) {
    set_heading(ui, tr!("CircleBack bin"));
    ui.checkbox(on, tr!("On drives without a Recycle Bin, move deleted files to a CircleBack bin on that drive"));
    ui.horizontal(|ui| {
        ui.label(tr!("Delete them from there for good:"));
        days_choice(ui, "bin_days_settings", days);
    });
    set_hint(ui, pal, tr!("For network drives and USB sticks. The space is free again only once files are deleted from the bin. With a time chosen, CircleBack looks for old files while it is running, for the first time 10 minutes after you change this."));
}

/// The window's content. Returns the operation to start.
pub(super) fn bin_dialog(ui: &mut Ui, pal: &Palette, b: &mut Bins, cols: &mut ResultCols, keys: &Keymap, selection_mode: bool, close: &mut bool) -> Option<Op> {
    // An open menu has the keyboard: Esc closes only that.
    let menu = egui::Popup::is_any_open(ui.ctx());
    let screen = ui.ctx().content_rect();
    ui.set_width(780.0_f32.min(screen.width() - 80.0));
    ui.heading(tr!("CircleBack bin"));
    if b.drives.values().any(|d| d.storage.is_some()) {
        ui.horizontal(|ui| {
            for (there, text) in [(false, tr!("CircleBack's own")), (true, tr!("The network drive's own"))] {
                if ui.selectable_label(b.there == there, text).clicked() && b.there != there {
                    b.show_there(there);
                }
            }
        });
    } else if b.there && b.asking.is_empty() {
        b.show_there(false);
    }
    let about = if b.there {
        tr!("What the network drive (NAS) keeps in its own recycle bin, with its hidden folders. It takes up space until it is deleted here or on the NAS. Things that others deleted can be among it.")
    } else {
        tr!("What you deleted on drives without a Recycle Bin, such as network drives and USB sticks. It still takes up space there until it is deleted for good.")
    };
    ui.add(
        egui::Label::new(RichText::new(about).color(pal.muted))
            .wrap(),
    );
    ui.add_space(theme::SP_XS);
    ui.horizontal(|ui| {
        find_box(ui, Id::unique("bin_find"), &mut b.query, tr!("Find by name or folder"), 200.0, &mut b.find);
        filter_menu(ui, pal, &mut b.query, |_, _| {});
        sort_menu_button(ui, pal, &mut b.sort, &ResultSort::ALL[1..], label, std::mem::take(&mut b.open_sort));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if b.there {
                return;
            }
            let mut d = b.days;
            days_choice(ui, "bin_days", &mut d);
            b.set_days(d);
            ui.label(tr!("Delete for good by itself:"));
        });
    });
    ui.add_space(theme::SP_XS);
    if b.armed.is_some_and(|a| a.1.elapsed() > ARMED_FOR) {
        b.armed = None;
    }
    let mut delete = false;
    let mut esc = false;
    if !menu {
        let ctx = ui.ctx().clone();
        // A button that has the keyboard must not eat the keys of the list.
        if let Some(id) = ctx.memory(|m| m.focused()).filter(|_| !text_has_focus(&ctx)) {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }
        esc = ui.input(|i| i.key_pressed(Key::Escape));
        if !text_has_focus(&ctx) {
            delete = bin_keys(ui, b, keys, selection_mode);
        }
    }
    b.arrange();
    let shown = std::mem::take(&mut b.shown);
    list(ui, pal, b, cols, selection_mode, &shown);
    for d in b.drives.values().filter(|d| d.away) {
        ui.label(RichText::new(trf!("{} can't be reached right now", fs::display_name(&d.root))).size(theme::TEXT_S).color(pal.muted));
    }
    for d in b.drives.values() {
        let Some((seen, s)) = &d.storage else { continue };
        let (drive, bin) = (fs::display_name(&d.root), fs::display_name(s));
        let t = if seen.is_none() {
            trf!("{} has a recycle bin of its own ({}) that looks empty from here. It may still hold deleted files that only the drive's own web page shows. Empty it there to free the space.", drive, bin)
        } else if !b.there {
            trf!("{} has a recycle bin of its own ({}). What is in there takes up space too: see \u{201c}The network drive's own\u{201d} above.", drive, bin)
        } else {
            continue;
        };
        ui.add(egui::Label::new(RichText::new(t).size(theme::TEXT_S).color(pal.muted)).wrap());
    }
    ui.add_space(theme::SP_S);
    let picked: Vec<Kept> = shown.iter().filter(|k| b.picks.has(&k.path)).cloned().collect();
    let mut op = None;
    ui.horizontal(|ui| {
        if ui.add_enabled(!picked.is_empty(), primary_button(ui, tr!("Put back"))).on_hover_text(tr!("Move the selected files back to where they were")).clicked() {
            op = Some(Op::PutBack { items: picked.clone() });
        }
        let what = [(Armed::Picked, tr!("Delete for good"), &picked), (Armed::All, tr!("Empty the bin"), &shown)];
        for (which, text, items) in what {
            // With a search, "all" could be misread.
            // And in the other bin are things of others.
            if which == Armed::All && (b.there || !b.query.trim().is_empty()) {
                continue;
            }
            let armed = b.armed.is_some_and(|a| a.0 == which) && !items.is_empty();
            let button = if armed {
                egui::Button::new(RichText::new(trf!("Delete {} for good? Click again", crate::i18n::items(items.len()))).color(Color32::WHITE)).fill(drives_ui::FULL)
            } else {
                egui::Button::new(text)
            };
            let pressed = ui.add_enabled(!items.is_empty(), button).clicked() || which == Armed::Picked && delete && !items.is_empty();
            let read = b.armed.is_some_and(|a| a.1.elapsed() > DOUBLE_CLICK);
            if pressed && armed && !read {
                // The rest of a double-click.
            } else if pressed && armed {
                op = Some(Op::EmptyBin { paths: items.iter().map(|k| k.path.clone()).collect(), sizes: items.iter().map(|k| b.size(k)).collect() });
            } else if pressed {
                b.armed = Some((which, Instant::now()));
                ui.ctx().request_repaint_after(ARMED_FOR);
            }
        }
        *close |= ui.button(tr!("Close")).clicked();
        if !b.asking.is_empty() || b.there && !b.asking_there.is_empty() {
            ui.spinner();
        }
        let sum = if picked.is_empty() { b.sum(shown.iter()) } else { trf!("Selected: {}", b.sum(picked.iter())) };
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(RichText::new(sum).size(theme::TEXT_S).color(pal.muted)).truncate());
        });
    });
    b.shown = shown;
    if esc && b.query.is_empty() {
        *close = true;
    } else if esc {
        // As in folders: first the filter goes.
        b.query.clear();
    }
    match &op {
        Some(Op::PutBack { items }) => b.sent.extend(items.iter().map(|k| k.path.clone())),
        Some(Op::EmptyBin { paths, .. }) => b.sent.extend(paths.iter().cloned()),
        _ => return None,
    }
    b.picks.clear();
    b.rev += 1;
    b.armed = None;
    op
}

/// The names of the fields in here.
fn label(by: ResultSort) -> &'static str {
    match by {
        ResultSort::Folder => tr!("Was in"),
        ResultSort::Modified => tr!("Deleted##date"),
        _ => by.label(),
    }
}

/// The keys of the list, the same as in folders. True: Delete was pressed.
fn bin_keys(ui: &mut Ui, b: &mut Bins, keys: &Keymap, selection_mode: bool) -> bool {
    b.arrange();
    let paths: Vec<&Path> = b.shown.iter().map(|k| k.path.as_path()).collect();
    let (picks, sort) = (&mut b.picks, &mut b.sort);
    let before = b.armed.take();
    let mut touched = false;
    let mut typed = String::new();
    let delete = ui.input_mut(|i| {
        for (k, step) in [(Key::ArrowUp, -1), (Key::ArrowDown, 1), (Key::PageUp, -10), (Key::PageDown, 10), (Key::Home, isize::MIN), (Key::End, isize::MAX)] {
            if i.consume_key(Modifiers::SHIFT, k) {
                picks.step(&paths, step, true, false);
                touched = true;
            }
            if i.consume_key(Modifiers::NONE, k) {
                picks.step(&paths, step, false, selection_mode);
                touched = true;
            }
        }
        let advance = keys.pressed(i, C::MarkAndDown);
        let mark = keys.pressed(i, C::ToggleMark) | i.consume_key(Modifiers::NONE, Key::Space);
        if let Some(at) = picks.cursor(&paths).filter(|_| advance || mark) {
            picks.click(&paths, at, Click::Toggle);
            if advance {
                picks.step(&paths, 1, false, true);
            }
            touched = true;
        }
        if keys.pressed(i, C::SelectAll) {
            picks.all(&paths);
            touched = true;
        }
        if keys.pressed(i, C::InvertSelection) {
            picks.invert(&paths);
            touched = true;
        }
        b.find |= keys.pressed(i, C::Search);
        b.open_sort |= keys.pressed(i, C::SortMenu);
        for (cmd, by) in [(C::SortName, ResultSort::Name), (C::SortDate, ResultSort::Modified), (C::SortType, ResultSort::Kind), (C::SortSize, ResultSort::Size)] {
            if keys.pressed(i, cmd) {
                sort_first(sort, by);
            }
        }
        typed = typed_filter(i);
        // Holding the key down is not a second press.
        i.events.iter().any(|e| matches!(e, egui::Event::Key { key: Key::Delete, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none() || modifiers.shift_only()))
    });
    if !touched {
        b.armed = before;
    }
    if !typed.is_empty() {
        b.query.push_str(&typed);
        b.find = true;
    }
    delete
}

fn list(ui: &mut Ui, pal: &Palette, b: &mut Bins, cols: &mut ResultCols, selection_mode: bool, shown: &[Kept]) {
    /// For the box at the start of a line.
    const TICK_W: f32 = 26.0;
    let paths: Vec<&Path> = shown.iter().map(|k| k.path.as_path()).collect();
    let all = !shown.is_empty() && shown.iter().all(|k| b.picks.has(&k.path));
    let head = ui.available_rect_before_wrap();
    let head = head.with_max_y(head.top() + results_ui::TITLES_H);
    let mut titles = ui.new_child(egui::UiBuilder::new().max_rect(head.with_min_x(head.left() + TICK_W)).layout(egui::Layout::top_down(egui::Align::Min)));
    result_titles(&mut titles, pal, cols, &mut b.sort, label);
    let (tick, _) = ui.allocate_exact_size(vec2(ui.available_width(), results_ui::TITLES_H), Sense::hover());
    let tick = ui.interact(tick.with_max_x(tick.left() + TICK_W), ui.scope_id().with("bin_all"), Sense::click());
    tick_box(ui.painter(), pal, tick.rect.left_center() + vec2(14.0, 0.0), all, pal.accent);
    let hint = if all { tr!("Select none") } else { tr!("Select all") };
    tick.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, all, hint));
    if tick.on_hover_text(hint).clicked() {
        b.armed = None;
        if all { b.picks.clear() } else { b.picks.all(&paths) }
    }
    let height = (ui.ctx().content_rect().height() - 330.0).clamp(120.0, 420.0);
    let area = ui.available_rect_before_wrap();
    // Blank space below the files: a click there selects nothing.
    let blank = ui.interact(area.with_max_y(area.top() + height), ui.scope_id().with("bin_bg"), Sense::click());
    if blank.clicked() && blank_click(&blank) {
        b.armed = None;
        b.picks.clear();
    }
    let mut area = egui::ScrollArea::vertical().id_salt("bin_list").max_height(height).min_scrolled_height(height).auto_shrink([false, false]);
    let offset_id = Id::unique("bin_offset");
    if let Some(c) = b.picks.cursor(&paths).filter(|_| std::mem::take(&mut b.picks.reveal)) {
        // Only as far as needed.
        let now: f32 = ui.data(|d| d.get_temp(offset_id)).unwrap_or(0.0);
        let top = c as f32 * ROW_H;
        if top < now {
            area = area.vertical_scroll_offset(top);
        } else if top + ROW_H > now + height {
            area = area.vertical_scroll_offset(top + ROW_H - height);
        }
    }
    let cols = *cols;
    let out = ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        area.show_rows(ui, ROW_H, shown.len().max(1), |ui, range| {
            if shown.is_empty() {
                let t = if !b.query.trim().is_empty() {
                    tr!("Nothing found")
                } else if b.there && b.asking_there.is_empty() {
                    tr!("Nothing can be seen in it from here")
                } else if !b.there && b.asking.is_empty() {
                    tr!("The bin is empty")
                } else {
                    tr!("Looking through the drives…")
                };
                ui.label(RichText::new(t).color(pal.muted));
                return;
            }
            for i in range {
                let k = &shown[i];
                let on = b.picks.has(&k.path);
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                let row = r.shrink2(vec2(0.0, 1.0));
                if on {
                    ui.painter().rect_filled(row, pal.r, pal.tint(0.14));
                } else if resp.hovered() {
                    ui.painter().rect_filled(row, pal.r, pal.hover);
                }
                if b.picks.is_cursor(&k.path) {
                    ui.painter().rect_stroke(row, pal.r, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
                }
                tick_box(ui.painter(), pal, r.left_center() + vec2(14.0, 0.0), on, pal.accent);
                let left = r.left() + TICK_W;
                let icon = Rect::from_center_size(egui::pos2(left + 20.0, r.center().y), Vec2::splat(16.0));
                if k.is_dir {
                    theme::paint_folder(ui.painter(), icon, theme::folder_color(None), None, false);
                } else {
                    paint_icon(ui.painter(), icon, file_kind(&k.name), false);
                }
                let [name, date, size] = cols.edges(left, r.right());
                let cell = |l: f32, x: f32| Rect::from_min_max(egui::pos2(l, r.top()), egui::pos2(x.max(l), r.bottom()));
                cell_text(ui, cell(left + 32.0, name), &k.name, theme::TEXT_M, pal.text, false);
                let was = k.from.as_ref().and_then(|f| f.parent()).map_or_else(|| tr!("Not known##place").to_owned(), |d| d.display().to_string());
                cell_text(ui, cell(name, date), &was, theme::TEXT_S, pal.muted, false);
                cell_text(ui, cell(date, size), &fs::format_short_time(k.deleted), theme::TEXT_S, pal.muted, true);
                let n = b.size(k).map_or("…".to_owned(), fs::format_size);
                cell_text(ui, cell(size, r.right() - 8.0), &n, theme::TEXT_S, pal.muted, true);
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, &k.name));
                let resp = resp.on_hover_text(format!("{}\n{}", k.home().display(), fs::format_time(k.deleted)));
                if resp.clicked() {
                    // The box adds one without Ctrl.
                    let on_box = resp.interact_pointer_pos().is_some_and(|p| p.x < left);
                    b.armed = None;
                    b.picks.click(&paths, i, Click::of(ui.input(|i| i.modifiers), on_box || selection_mode));
                }
            }
        })
    });
    ui.data_mut(|d| d.insert_temp(offset_id, out.inner.state.clamped_offset().y));
}

impl App {
    pub(super) fn bin_open(&mut self) {
        self.bins.there = false;
        self.bins.look();
        self.bins.query.clear();
        self.bins.collect();
        self.bins.picks.clear();
        self.bins.armed = None;
        self.dialog = Some(Dialog::Bin);
    }

    pub(super) fn bin_poll(&mut self) {
        let open = matches!(self.dialog, Some(Dialog::Bin));
        let old = self.bins.poll(self.ops.jobs.is_empty(), open);
        if !old.is_empty() {
            self.ops.submit(Op::EmptyBin { paths: old, sizes: Vec::new() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bin_sorts_and_filters_like_other_lists() {
        let mut b = Bins::new(egui::Context::default(), 0);
        let day = |n: u64| Some(SystemTime::UNIX_EPOCH + Duration::from_secs(n * 86_400));
        let kept = |from: &str, size, deleted| {
            let from = PathBuf::from(from);
            let name = from.file_name().unwrap().to_string_lossy().into_owned();
            Kept { path: Path::new("/bin").join(&name), name, from: Some(from), root: "/".into(), is_dir: false, size, deleted }
        };
        b.rows = vec![kept("/b/one.jpg", 5, day(3)), kept("/a/two.txt", 9, day(3)), kept("/a/three.jpg", 1, day(1))];
        let mut names = |f: &dyn Fn(&mut Bins)| {
            f(&mut b);
            b.arrange();
            b.shown.iter().map(|k| k.name.clone()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(names(&|_| ()), "one.jpg two.txt three.jpg");
        assert_eq!(names(&|b| sort_first(&mut b.sort, ResultSort::Size)), "two.txt one.jpg three.jpg");
        assert_eq!(names(&|b| b.sort = vec![(ResultSort::Folder, true), (ResultSort::Size, true)]), "three.jpg two.txt one.jpg");
        assert_eq!(names(&|b| b.query = "type:image".into()), "three.jpg one.jpg");
        assert_eq!(names(&|b| b.query = "/a/ type:image".into()), "three.jpg");
    }

    #[test]
    fn only_old_files_go_and_only_if_chosen() {
        let d = std::env::temp_dir().join(format!("cb-bin-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let d = d.canonicalize().unwrap();
        for n in ["old", "new"] {
            std::fs::write(d.join(n), n).unwrap();
        }
        let old = drivebin::put(&d, &[d.join("old")]).pop().unwrap().unwrap();
        drivebin::put(&d, &[d.join("new")]).pop().unwrap().unwrap();
        // As if it had been deleted long ago.
        let note = std::fs::read_dir(old.parent().unwrap()).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some()).unwrap();
        std::fs::write(note, r#"{"deleted":86400,"items":[{"stored":"0-old","from":"old"}]}"#).unwrap();
        let run = |b: &mut Bins| {
            b.ask(d.clone());
            b.purge = b.asking.clone();
            let mut out = Vec::new();
            while !b.asking.is_empty() {
                std::thread::sleep(Duration::from_millis(5));
                out.extend(b.poll(false, false));
            }
            out
        };
        let mut b = Bins::new(egui::Context::default(), 0);
        assert!(run(&mut b).is_empty());
        assert_eq!(b.count(), 2);
        b.set_days(30);
        assert!(b.due > Instant::now() + AFTER_CHANGE / 2);
        assert_eq!(run(&mut b), [old]);
        assert!(run(&mut b).is_empty(), "not again and again");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
