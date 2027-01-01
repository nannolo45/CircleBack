//! Comparing the two folders of the split view: marks on the files, a bar with
//! what was found, and buttons that copy what is missing or newer across. The
//! comparison itself is in `compare.rs`.

use super::*;
use crate::compare::{self, Counts, Diff, Found, Known, Mark, Progress, Side, What};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// After a change, other changes get this long to arrive too.
const SETTLE: Duration = Duration::from_millis(600);

struct Scan {
    progress: Arc<Progress>,
    rx: Receiver<(Found, bool)>,
    since: Instant,
}

/// Nobody waits for it any more.
impl Drop for Scan {
    fn drop(&mut self) {
        self.progress.stop();
    }
}

pub(super) struct Comparison {
    /// The folders on the left and on the right.
    roots: [PathBuf; 2],
    scan: Option<Scan>,
    found: Option<Found>,
    /// Counts up with everything that changes which files are listed.
    version: u64,
    /// Only list what is different.
    only: bool,
    /// Something changed since it was compared.
    changed: Option<Instant>,
    /// A copy was started from here: its files are still listed as missing.
    copied: bool,
    /// How long the last comparison took, and when it ended.
    took: Duration,
    ended: Instant,
    /// The folders that the panes show, and their listings.
    dirs: [PathBuf; 2],
    listed: [Option<u64>; 2],
    known: Known,
}

impl Comparison {
    fn new(ctx: &egui::Context, roots: [PathBuf; 2], hidden: bool) -> Self {
        let mut c = Self {
            dirs: roots.clone(),
            roots,
            scan: None,
            found: None,
            version: 0,
            only: false,
            changed: None,
            copied: false,
            took: Duration::ZERO,
            ended: Instant::now(),
            listed: [None; 2],
            known: Known::default(),
        };
        c.start(ctx, hidden);
        c
    }

    fn start(&mut self, ctx: &egui::Context, hidden: bool) {
        self.changed = None;
        let (tx, rx) = channel();
        let progress = Arc::new(Progress::default());
        let (p, ctx, known, [l, r]) = (progress.clone(), ctx.clone(), self.known.clone(), self.roots.clone());
        let t = std::thread::Builder::new().name("compare".into()).spawn(move || {
            compare::compare(&l, &r, hidden, &known, &p, |f, done| {
                let _ = tx.send((f, done));
                ctx.request_repaint();
            });
        });
        self.scan = t.is_ok().then(|| Scan { progress, rx, since: Instant::now() });
    }

    /// Files changed: compare again soon.
    pub(super) fn touch(&mut self) {
        self.changed.get_or_insert_with(Instant::now);
    }

    /// The side a path is on, and where it is there.
    fn place<'a>(&self, p: &'a Path) -> Option<(Side, &'a Path)> {
        [Side::Left, Side::Right].into_iter().find_map(|s| Some((s, p.strip_prefix(&self.roots[s.index()]).ok()?)))
    }

    pub(super) fn mark(&self, p: &Path) -> Option<Mark> {
        self.found.as_ref()?.mark(self.place(p)?.1)
    }

    /// For lists that leave out what is the same: changes when they have to
    /// be made anew. None: this folder is shown whole.
    pub(super) fn filter(&self, dir: &Path) -> Option<u64> {
        (self.only && self.found.as_ref().is_some_and(|f| f.error.is_none()) && self.place(dir).is_some()).then_some(self.version)
    }
}

fn color(d: Diff, pal: &Palette) -> Color32 {
    let pick = |dark: [u8; 3], light: [u8; 3]| {
        let [r, g, b] = if pal.dark { dark } else { light };
        Color32::from_rgb(r, g, b)
    };
    match d {
        Diff::Only(_) => pick([90, 200, 110], [20, 125, 50]),
        Diff::Newer(_) => pick([110, 175, 255], [20, 95, 200]),
        Diff::Differs => pick([235, 165, 65], [165, 90, 0]),
        Diff::Clash | Diff::Unread => pick([240, 100, 100], [190, 30, 30]),
        Diff::Unsure => pal.muted,
    }
}

/// A disc with a sign that tells the kinds apart without their colors.
fn badge(p: &egui::Painter, at: egui::Pos2, d: Diff, older: bool, pal: &Palette) {
    let c = if older { pal.muted } else { color(d, pal) };
    p.circle(at, 6.0, c, Stroke::new(1.5, pal.bg.to_opaque()));
    let ink = Stroke::new(1.5, if pal.dark { Color32::from_gray(15) } else { Color32::WHITE });
    let line = |a: (f32, f32), b: (f32, f32)| {
        p.line_segment([at + vec2(a.0, a.1), at + vec2(b.0, b.1)], ink);
    };
    match d {
        Diff::Only(_) => {
            line((-3.0, 0.0), (3.0, 0.0));
            line((0.0, -3.0), (0.0, 3.0));
        }
        Diff::Newer(_) => {
            let y = if older { -1.0 } else { 1.0 };
            line((0.0, 3.0), (0.0, -3.0));
            line((-2.5, -0.5 * y), (0.0, -3.0 * y));
            line((2.5, -0.5 * y), (0.0, -3.0 * y));
        }
        Diff::Differs => {
            line((-3.0, -1.5), (3.0, -1.5));
            line((-3.0, 1.5), (3.0, 1.5));
            line((2.0, -3.5), (-2.0, 3.5));
        }
        Diff::Clash | Diff::Unread => {
            line((0.0, -3.2), (0.0, 0.8));
            line((0.0, 2.2), (0.0, 3.4));
        }
        Diff::Unsure => {
            for x in [-2.6, 0.0, 2.6] {
                p.circle_filled(at + vec2(x, 0.0), 0.9, ink.color);
            }
        }
    }
}

/// "3 only on the left", ...: each kind there is, with its badge.
fn parts(c: &Counts) -> Vec<(Diff, String)> {
    let [l, r] = c.only;
    let [nl, nr] = c.newer;
    let (d, u) = (c.differs, c.unsure);
    [
        (l, Diff::Only(Side::Left), trf!("{l} only on the left")),
        (r, Diff::Only(Side::Right), trf!("{r} only on the right")),
        (nl, Diff::Newer(Side::Left), trf!("{nl} newer on the left")),
        (nr, Diff::Newer(Side::Right), trf!("{nr} newer on the right")),
        (d, Diff::Differs, trf!("{d} different")),
        (u, Diff::Unsure, trf!("{u} not compared")),
    ]
    .into_iter()
    .filter(|x| x.0 > 0)
    .map(|x| (x.1, x.2))
    .collect()
}

fn explain(m: &Mark) -> String {
    match m {
        Mark::Item(d) => match d {
            Diff::Only(Side::Left) => tr!("Only on the left").into(),
            Diff::Only(Side::Right) => tr!("Only on the right").into(),
            Diff::Newer(Side::Left) => tr!("Different: the one on the left is newer").into(),
            Diff::Newer(Side::Right) => tr!("Different: the one on the right is newer").into(),
            Diff::Differs => tr!("Different, but both have the same date").into(),
            Diff::Clash => tr!("A file on one side, a folder on the other").into(),
            Diff::Unsure => tr!("Not compared: a link, only in the cloud, or not read yet").into(),
            Diff::Unread => tr!("Could not be read").into(),
        },
        Mark::Inside(c) => trf!("In this folder: {}", parts(c).into_iter().map(|p| p.1).collect::<Vec<_>>().join(", ")),
    }
}

fn copy_label(from: Side, what: What, n: usize) -> String {
    match (what, from) {
        (What::Missing, Side::Left) => trf!("Copy {n} missing to the right"),
        (What::Missing, Side::Right) => trf!("Copy {n} missing to the left"),
        (What::Newer, Side::Left) => trf!("Copy {n} newer to the right"),
        (What::Newer, Side::Right) => trf!("Copy {n} newer to the left"),
    }
}

const COPIES: [(Side, What); 4] =
    [(Side::Left, What::Missing), (Side::Left, What::Newer), (Side::Right, What::Missing), (Side::Right, What::Newer)];

/// Which folders to compare: those the panes are in (`l`, `r`) if that makes
/// sense, otherwise those open in the column after them (`l2`, `r2`).
fn pick_pair<'a>(l: &'a Path, l2: Option<&'a Path>, r: &'a Path, r2: Option<&'a Path>) -> Result<(&'a Path, &'a Path), &'static str> {
    let check = |a: &Path, b: &Path| {
        if fs::is_drives(a) || fs::is_drives(b) {
            Err(tr!("Open a folder in both panes first"))
        } else if a == b {
            Err(tr!("Both panes show the same folder"))
        } else if a.starts_with(b) || b.starts_with(a) {
            Err(tr!("One of the folders is inside the other: they can't be compared"))
        } else {
            Ok(())
        }
    };
    let (deep_l, deep_r) = (l2.unwrap_or(l), r2.unwrap_or(r));
    let pairs = [(l, r), (l, deep_r), (deep_l, r), (deep_l, deep_r)];
    match pairs.into_iter().find(|(a, b)| check(a, b).is_ok()) {
        Some(p) => Ok(p),
        None => Err(check(l, r).err().unwrap_or_default()),
    }
}

impl App {
    /// Start comparing, or stop. Two selected folders go to the two panes.
    pub(super) fn compare_toggle(&mut self) {
        if self.compare.take().is_some() {
            return;
        }
        let sel = self.selection();
        if let [a, b] = &sel[..]
            && !self.at_drives()
            && self.are_folders(&sel)
        {
            let (a, b) = (a.clone(), b.clone());
            if self.split {
                self.focus_pane(0);
            }
            self.search = None;
            self.navigate(&a, true);
            self.open_split(&b);
        } else if !self.split {
            let dir = self.current_dir();
            self.open_split(&dir);
            self.status = Some((tr!("Open the folder to compare with in the other pane, then click Compare").to_owned(), false));
            return;
        }
        self.compare_start();
    }

    /// Whether all of these are listed as folders (without asking the disk).
    fn are_folders(&self, paths: &[PathBuf]) -> bool {
        paths.iter().all(|p| match &self.search {
            Some(s) => s.selection().iter().any(|e| e.path == *p && e.is_dir),
            None => self.loader.peek(&self.current_dir()).is_some_and(|l| l.entries.iter().any(|e| e.path == *p && e.is_dir)),
        })
    }

    /// The folder in a pane, and the one that is selected and open in the
    /// next column: in the column view, that may be the one the user means.
    fn compare_choices(&self, k: usize) -> Option<(PathBuf, Option<PathBuf>)> {
        let (columns, active) = if k == self.pane {
            (&self.columns, self.active)
        } else {
            let o = self.other.as_ref()?;
            (&o.columns, o.active)
        };
        Some((columns.get(active)?.dir.clone(), open_child(columns, active).map(Path::to_path_buf)))
    }

    pub(super) fn compare_start(&mut self) {
        let (Some((l, l2)), Some((r, r2))) = (self.compare_choices(0), self.compare_choices(1)) else { return };
        let roots = match pick_pair(&l, l2.as_deref(), &r, r2.as_deref()) {
            Ok((a, b)) => [a.to_path_buf(), b.to_path_buf()],
            Err(no) => {
                self.status = Some((no.to_owned(), true));
                return;
            }
        };
        for (k, root) in roots.iter().enumerate() {
            let there = k != self.pane;
            if there {
                self.swap_other();
            }
            self.navigate(root, true);
            if there {
                self.swap_other();
            }
        }
        let only = self.compare.as_ref().is_some_and(|c| c.only);
        let mut c = Comparison::new(&self.ctx, roots, self.show_hidden);
        c.only = only;
        self.compare_hidden = self.show_hidden;
        self.compare = Some(c);
    }

    pub(super) fn compare_stop(&mut self) {
        match self.compare.as_mut().filter(|c| c.found.is_some()) {
            // What was found so far stays.
            Some(Comparison { scan: Some(s), .. }) => s.progress.stop(),
            _ => self.compare = None,
        }
    }

    pub(super) fn compare_only(&mut self) {
        if let Some(c) = self.compare.as_mut() {
            c.only = !c.only;
            c.version += 1;
        }
    }

    /// Once per frame: take in results, and compare again after changes.
    pub(super) fn compare_poll(&mut self) {
        let Some(mut c) = self.compare.take() else { return };
        if !self.split {
            return;
        }
        if let Some(s) = &c.scan {
            let mut over = false;
            loop {
                match s.rx.try_recv() {
                    Ok((f, done)) => {
                        // While it reads on, the last whole result is better.
                        if done || c.found.is_none() {
                            c.found = Some(f);
                            c.version += 1;
                        }
                        if done {
                            c.copied = false;
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        over = true;
                        break;
                    }
                }
            }
            if over {
                (c.took, c.ended) = (s.since.elapsed(), Instant::now());
                c.scan = None;
            }
        }
        if self.compare_hidden != self.show_hidden {
            self.compare_hidden = self.show_hidden;
            c.touch();
        }
        self.compare_follow(&mut c);
        for k in 0..2 {
            let now = self.loader.peek(&c.dirs[k]).map(|l| l.generation);
            if c.listed[k].is_some() && now != c.listed[k] && c.place(&c.dirs[k]).is_some() {
                c.touch();
            }
            c.listed[k] = now;
        }
        if let Some(t) = c.changed
            && c.scan.is_none()
            && self.ops.jobs.is_empty()
        {
            // A folder that keeps changing isn't read all the time.
            let wait = SETTLE.saturating_sub(t.elapsed()).max((c.took * 5).saturating_sub(c.ended.elapsed()).min(Duration::from_secs(60)));
            if wait.is_zero() {
                c.start(&self.ctx, self.show_hidden);
            } else {
                self.ctx.request_repaint_after(wait);
            }
        }
        self.compare = Some(c);
    }

    /// Opening a folder opens the same one on the other side, as long as both
    /// panes show the same place.
    fn compare_follow(&mut self, c: &mut Comparison) {
        let (Some(l), Some(r)) = (self.pane_dir(0), self.pane_dir(1)) else { return };
        let mut now = [l, r];
        if now == c.dirs {
            return;
        }
        let (k, o) = (self.pane, 1 - self.pane);
        let rel = |k: usize, p: &Path| p.strip_prefix(&c.roots[k]).ok().map(Path::to_path_buf);
        let together = now[k] != c.dirs[k] && now[o] == c.dirs[o] && rel(0, &c.dirs[0]).is_some_and(|a| Some(a) == rel(1, &c.dirs[1]));
        if together
            && let Some(to) = rel(k, &now[k])
            && let Some(f) = &c.found
            && !matches!(f.mark(&to), Some(Mark::Item(_)))
            && let Some(other) = self.other.as_mut()
        {
            let dir = if to.as_os_str().is_empty() { c.roots[o].clone() } else { c.roots[o].join(to) };
            other.back.push(now[o].clone());
            other.forward.clear();
            other.columns = chain_columns(&dir);
            other.active = other.columns.len() - 1;
            other.scroll = true;
            now[o] = dir;
        }
        c.dirs = now;
        c.listed = [None; 2];
    }

    pub(super) fn compare_copy(&mut self, from: Side, what: What, within: Option<Vec<PathBuf>>) {
        let Some(c) = self.compare.as_mut() else { return };
        let Some(f) = c.found.as_ref().filter(|_| !c.copied) else { return };
        let (src, dst) = (&c.roots[from.index()], &c.roots[from.other().index()]);
        let mut items = Vec::new();
        for (dir, rels) in f.plan(from, what, within.as_deref()) {
            let dir = if dir.as_os_str().is_empty() { dst.clone() } else { dst.join(dir) };
            items.extend(rels.into_iter().map(|r| (src.join(r), dir.clone())));
        }
        if items.is_empty() {
            return;
        }
        c.copied = true;
        let (what, to) = (crate::i18n::items(items.len()), fs::display_name(dst));
        let op = Op::CopyAcross { items, to: dst.clone() };
        self.status = Some((trf!("Copying {what} to {to}"), false));
        self.ops.submit(op);
    }

    /// The badge of a file or folder, and the color for its name.
    pub(super) fn compare_badge(&self, p: &egui::Painter, icon: Rect, path: &Path, resp: &egui::Response) -> Option<Color32> {
        let c = self.compare.as_ref()?;
        let m = c.mark(path)?;
        let (side, _) = c.place(path)?;
        let at = icon.left_bottom() + vec2(0.0, -2.0);
        let ink = match m {
            Mark::Item(d) => {
                let older = matches!(d, Diff::Newer(s) if s != side);
                badge(p, at, d, older, &self.pal);
                (!older && d != Diff::Unsure).then(|| color(d, &self.pal))
            }
            Mark::Inside(n) => {
                let c = if n.only == [0; 2] && n.newer == [0; 2] && n.differs == 0 { Diff::Unsure } else { Diff::Differs };
                p.circle(at, 4.0, color(c, &self.pal), Stroke::new(1.5, self.pal.bg.to_opaque()));
                None
            }
        };
        if resp.hovered() {
            resp.clone().on_hover_text(explain(&m));
        }
        ink
    }

    /// The part of the right-click menu that is about the comparison.
    pub(super) fn compare_menu(&mut self, ui: &mut Ui) {
        let sel = self.selection();
        if sel.len() == 2 && self.compare.is_none() && !self.at_drives() && self.are_folders(&sel) {
            if self.menu_item(ui, tr!("Compare these two folders"), keymap::Command::Compare).clicked() {
                self.actions.push(Action::Compare);
                ui.close();
            }
            return;
        }
        let Some(c) = self.compare.as_ref().filter(|c| !c.copied) else { return };
        let Some(f) = &c.found else { return };
        let rels: Vec<PathBuf> = sel.iter().filter_map(|p| c.place(p)).map(|p| p.1.to_path_buf()).collect();
        for (from, what) in COPIES {
            let n: usize = f.plan(from, what, Some(&rels)).iter().map(|g| g.1.len()).sum();
            if n > 0 && ui.button(copy_label(from, what, n)).clicked() {
                self.actions.push(Action::CompareCopy { from, what, within: Some(rels.clone()) });
                ui.close();
            }
        }
    }

    /// Nothing is listed because nothing is different here.
    pub(super) fn compare_empty(&self, col: usize) -> Option<&'static str> {
        let c = self.compare.as_ref()?;
        let col = &self.columns[col];
        c.filter(&col.dir).filter(|_| col.filter.is_empty())?;
        Some(tr!("    Nothing is different here"))
    }

    fn compare_progress(s: &Scan) -> (String, Option<f32>) {
        let (read, all) = (s.progress.read.load(Ordering::Relaxed), s.progress.to_read.load(Ordering::Relaxed));
        if all > 0 {
            (trf!("Reading files with other dates: {} of {}", fs::format_size(read), fs::format_size(all)), Some(read as f32 / all as f32))
        } else {
            let n = s.progress.folders.load(Ordering::Relaxed);
            (trf!("Comparing… Folders read: {n}"), None)
        }
    }

    /// For the panel with the operations, while the bar can't be seen.
    pub(super) fn compare_work(&self) -> Option<cleanup_ui::Work> {
        let s = self.compare.as_ref().filter(|_| self.cleanup.open || self.usage.open)?.scan.as_ref()?;
        let (info, part) = Self::compare_progress(s);
        Some(cleanup_ui::Work { title: tr!("Comparing two folders").to_owned(), part, info, current: String::new(), stop: Some(Action::CompareStop) })
    }

    /// Above the panes: what was found, and what to do with it.
    pub(super) fn compare_bar(&mut self, ui: &mut Ui) {
        let Some(c) = &self.compare else { return };
        let pal = self.pal;
        let small = |t: String, c: Color32| RichText::new(t).size(theme::TEXT_S).color(c);
        let mut acts = Vec::new();
        let mut menu = None;
        let mut regs = Vec::new();
        let mut button = |ui: &mut Ui, text: String, tip: &str, on: bool, act: Action| {
            // Not a `mini_button`: that one shrinks at the end of a line instead
            // of going to the next.
            let r = ui.add_enabled(on, egui::Button::new(RichText::new(text).size(theme::TEXT_S)).wrap_mode(egui::TextWrapMode::Extend));
            let r = if tip.is_empty() { r } else { r.on_hover_text(tip) };
            if on {
                regs.push((r.rect, act.clone()));
            }
            if r.clicked() {
                acts.push(act);
            }
        };
        // In a small window the files need the room: one number, and the copies
        // in a menu.
        let narrow = ui.available_width() < 620.0;
        let now = |k: usize| self.pane_dir(k).is_some_and(|d| d.starts_with(&c.roots[k]));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 5.0);
            ui.spacing_mut().button_padding = vec2(theme::SP_S + 1.0, 3.0);
            ui.spacing_mut().interact_size.y = 22.0;
            if let Some(f) = &c.found {
                if let Some(e) = &f.error {
                    ui.label(small(e.clone(), ui.visuals().error_fg_color));
                } else if f.total.none() {
                    ui.label(small(trf!("No differences. Files compared: {}", f.files), pal.text));
                }
                let parts = parts(&f.total);
                if narrow && !parts.is_empty() {
                    let all: Vec<String> = parts.into_iter().map(|p| p.1).collect();
                    ui.label(small(trf!("Differences: {}", f.list_len()), pal.text)).on_hover_text(all.join("\n"));
                } else {
                    for (d, text) in parts {
                        // Badge and words stay on one line.
                        let g = ui.painter().layout_no_wrap(text, FontId::proportional(theme::TEXT_S), pal.text);
                        let (r, _) = ui.allocate_exact_size(vec2(g.size().x + 17.0, 22.0), Sense::hover());
                        badge(ui.painter(), r.left_center() + vec2(6.5, 0.0), d, false, &pal);
                        ui.painter().galley(egui::pos2(r.left() + 17.0, r.center().y - g.size().y / 2.0), g, pal.text);
                    }
                }
            }
            // A look at what just changed isn't worth a flicker.
            if let Some(s) = c.scan.as_ref().filter(|s| c.found.is_none() || s.since.elapsed() > Duration::from_millis(700)) {
                let (text, _) = Self::compare_progress(s);
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(small(text, pal.muted));
                button(ui, tr!("Stop").to_owned(), "", true, Action::CompareStop);
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
            if let Some(f) = c.found.as_ref().filter(|f| !f.total.none()) {
                let copies = COPIES.into_iter().filter_map(|(from, what)| {
                    let n = match what {
                        What::Missing => f.total.only,
                        What::Newer => f.total.newer,
                    }[from.index()];
                    let tip = match what {
                        What::Missing => tr!("Subfolders included. Nothing is replaced, and Ctrl+Z undoes it"),
                        What::Newer => tr!("Asks before it replaces the older files, and Ctrl+Z undoes it"),
                    };
                    (n > 0).then(|| (copy_label(from, what, n), tip, Action::CompareCopy { from, what, within: None }))
                });
                if narrow {
                    let copies: Vec<_> = copies.collect();
                    if !copies.is_empty() && !c.copied {
                        ui.menu_button(RichText::new(tr!("Copy across")).size(theme::TEXT_S), |ui| {
                            menu_look(ui);
                            for (text, tip, act) in copies {
                                if ui.button(text).on_hover_text(tip).clicked() {
                                    menu = Some(act);
                                    ui.close();
                                }
                            }
                        });
                    }
                } else {
                    for (text, tip, act) in copies {
                        button(ui, text, tip, !c.copied, act);
                    }
                }
                let text = if c.only { tr!("Show all files") } else { tr!("Show only differences") };
                button(ui, text.to_owned(), "", true, Action::CompareOnly);
            }
            if !now(0) || !now(1) {
                let of = trf!("This is about {} and {}", c.roots[0].display(), c.roots[1].display());
                button(ui, tr!("Compare the open folders").to_owned(), &of, true, Action::CompareAgain);
            }
            button(ui, tr!("Close").to_owned(), tr!("Stop comparing"), true, Action::Compare);
        });
        for (r, a) in regs {
            self.ring_reg(Zone::Top, r, a);
        }
        self.actions.extend(acts);
        self.actions.extend(menu);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_the_folders_the_user_sees() {
        let p = Path::new;
        let (home, a, b, sub) = (p("/h"), p("/h/a"), p("/h/b"), p("/h/a/sub"));
        assert_eq!(pick_pair(a, Some(sub), b, None), Ok((a, b)));
        // Clicked in the column view: open beside the folder they are in.
        assert_eq!(pick_pair(a, Some(sub), home, Some(b)), Ok((a, b)));
        assert_eq!(pick_pair(home, Some(a), home, Some(b)), Ok((a, b)));
        assert!(pick_pair(home, None, home, None).is_err());
        assert!(pick_pair(a, None, sub, None).is_err());
        assert!(pick_pair(p(""), None, b, None).is_err());
    }
}
