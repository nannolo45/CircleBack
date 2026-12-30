//! The CircleBack bin window: what was deleted on drives without a Recycle Bin,
//! to put back or to delete for good. Also looks into the bins now and then, and
//! deletes what is old if the user chose that.

use super::cleanup_ui::{line, tick_box};
use super::*;
use crate::drivebin::{self, Kept};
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
    storage: Option<PathBuf>,
}

struct Bin {
    root: PathBuf,
    items: Vec<Kept>,
    /// A network drive that didn't answer.
    away: bool,
    /// The bin of the network storage itself.
    storage: Option<PathBuf>,
}

pub(super) struct Bins {
    ctx: egui::Context,
    /// Delete what has been in a bin for so many days (0: never).
    pub days: u32,
    /// There is a drive that can have one.
    possible: bool,
    drives: HashMap<PathBuf, Bin>,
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
    picked: HashSet<PathBuf>,
    /// On its way out.
    sent: HashSet<PathBuf>,
    query: String,
    cursor: Option<usize>,
    reveal: bool,
    armed: Option<(Armed, Instant)>,
}

impl Bins {
    pub fn new(ctx: egui::Context, days: u32) -> Self {
        Self {
            ctx,
            days,
            possible: false,
            drives: HashMap::new(),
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
            picked: HashSet::new(),
            sent: HashSet::new(),
            query: String::new(),
            cursor: None,
            reveal: false,
            armed: None,
        }
    }

    pub fn count(&self) -> usize {
        self.rows.len()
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
            let storage = drivebin::storage_folder(&r);
            let _ = tx.send(Found { root: r, key, items, storage });
            ctx.request_repaint();
        });
        if started.is_err() {
            self.asking.remove(&root);
        }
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
        self.rows = self.drives.values().flat_map(|b| &b.items).cloned().collect();
        // Drive by drive they are in order already, by name within a delete.
        self.rows.sort_by(|a, b| b.deleted.cmp(&a.deleted));
        let there: HashSet<&PathBuf> = self.rows.iter().map(|k| &k.path).collect();
        self.picked.retain(|p| there.contains(p));
        self.sizes.retain(|p, _| there.contains(p));
    }

    /// `idle`: no file operation is running. Returns what is to be deleted
    /// because it is old.
    pub fn poll(&mut self, idle: bool, open: bool) -> Vec<PathBuf> {
        let mut old = Vec::new();
        if idle && self.seen != Some(drivebin::changes()) {
            self.sent.clear();
            self.look();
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
        while let Ok((p, n)) = self.sized.1.try_recv() {
            match n {
                Some(n) => self.sizes.insert(p, Some(n)),
                // A job came up: later again.
                None => self.sizes.remove(&p),
            };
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
pub(super) fn bin_dialog(ui: &mut Ui, pal: &Palette, b: &mut Bins, close: &mut bool, act: &mut Option<Action>) -> Option<Op> {
    let screen = ui.ctx().content_rect();
    ui.set_width(780.0_f32.min(screen.width() - 80.0));
    ui.heading(tr!("CircleBack bin"));
    ui.add(
        egui::Label::new(RichText::new(tr!("What you deleted on drives without a Recycle Bin, such as network drives and USB sticks. It still takes up space there until it is deleted for good.")).color(pal.muted))
            .wrap(),
    );
    ui.add_space(theme::SP_XS);
    ui.horizontal(|ui| {
        if ui.add(egui::TextEdit::singleline(&mut b.query).hint_text(tr!("Find by name or folder")).desired_width(240.0)).changed() {
            b.armed = None;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut d = b.days;
            days_choice(ui, "bin_days", &mut d);
            b.set_days(d);
            ui.label(tr!("Delete for good by itself:"));
        });
    });
    ui.add_space(theme::SP_XS);
    let q = b.query.to_lowercase();
    let shown: Vec<Kept> = b
        .rows
        .iter()
        .filter(|k| !b.sent.contains(&k.path))
        .filter(|k| q.is_empty() || k.name.to_lowercase().contains(&q) || k.home().to_string_lossy().to_lowercase().contains(&q))
        .cloned()
        .collect();
    b.cursor = b.cursor.filter(|_| !shown.is_empty()).map(|c| c.min(shown.len() - 1));
    if b.armed.is_some_and(|a| a.1.elapsed() > ARMED_FOR) {
        b.armed = None;
    }
    let mut delete = false;
    if ui.memory(|m| m.focused().is_none()) && !egui::Popup::is_any_open(ui.ctx()) && !shown.is_empty() {
        let (mut step, mut toggle, mut all) = (0isize, false, false);
        ui.input_mut(|i| {
            for (k, s) in [(Key::ArrowUp, -1), (Key::ArrowDown, 1), (Key::PageUp, -10), (Key::PageDown, 10), (Key::Home, isize::MIN), (Key::End, isize::MAX)] {
                if i.consume_key(Modifiers::NONE, k) {
                    step = s;
                }
            }
            toggle = i.consume_key(Modifiers::NONE, Key::Space);
            all = i.consume_key(Modifiers::COMMAND, Key::A);
            // Holding the key down is not a second press.
            delete = i.events.iter().any(|e| matches!(e, egui::Event::Key { key: Key::Delete, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none()));
        });
        if step != 0 {
            b.cursor = Some(step_pos(step, b.cursor, shown.len()));
            b.reveal = true;
        }
        if let Some(k) = b.cursor.filter(|_| toggle).map(|c| &shown[c]) {
            b.armed = None;
            if !b.picked.remove(&k.path) {
                b.picked.insert(k.path.clone());
            }
        }
        if all {
            pick_all(b, &shown);
        }
    }
    list(ui, pal, b, &shown);
    for d in b.drives.values().filter(|d| d.away) {
        ui.label(RichText::new(trf!("{} can't be reached right now", fs::display_name(&d.root))).size(theme::TEXT_S).color(pal.muted));
    }
    for d in b.drives.values() {
        let Some(s) = &d.storage else { continue };
        ui.horizontal(|ui| {
            if ui.button(tr!("Open it")).clicked() {
                *act = Some(Action::Navigate(s.clone()));
                *close = true;
            }
            let t = trf!("{} has a recycle bin of its own ({}). If it is turned on, deleted files go there, and space is only free once it is emptied.", fs::display_name(&d.root), fs::display_name(s));
            ui.add(egui::Label::new(RichText::new(t).size(theme::TEXT_S).color(pal.muted)).wrap());
        });
    }
    ui.add_space(theme::SP_S);
    let picked: Vec<Kept> = shown.iter().filter(|k| b.picked.contains(&k.path)).cloned().collect();
    let mut op = None;
    ui.horizontal(|ui| {
        if ui.add_enabled(!picked.is_empty(), primary_button(ui, tr!("Put back"))).on_hover_text(tr!("Move the ticked files back to where they were")).clicked() {
            op = Some(Op::PutBack { items: picked.clone() });
        }
        let what = [(Armed::Picked, tr!("Delete for good"), &picked), (Armed::All, tr!("Empty the bin"), &shown)];
        for (which, text, items) in what {
            // With a search, "all" could be misread.
            if which == Armed::All && !q.is_empty() {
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
        *close |= ui.button(tr!("Close")).clicked() || ui.input(|i| i.key_pressed(Key::Escape));
        if !b.asking.is_empty() {
            ui.spinner();
        }
        let sum = if picked.is_empty() { b.sum(shown.iter()) } else { trf!("Ticked: {}", b.sum(picked.iter())) };
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(RichText::new(sum).size(theme::TEXT_S).color(pal.muted)).truncate());
        });
    });
    match &op {
        Some(Op::PutBack { items }) => b.sent.extend(items.iter().map(|k| k.path.clone())),
        Some(Op::EmptyBin { paths, .. }) => b.sent.extend(paths.iter().cloned()),
        _ => return None,
    }
    b.picked.clear();
    b.armed = None;
    op
}

/// Tick all, or none if they all are.
fn pick_all(b: &mut Bins, shown: &[Kept]) {
    b.armed = None;
    if shown.iter().all(|k| b.picked.contains(&k.path)) {
        shown.iter().for_each(|k| {
            b.picked.remove(&k.path);
        });
    } else {
        b.picked.extend(shown.iter().map(|k| k.path.clone()));
    }
}

fn list(ui: &mut Ui, pal: &Palette, b: &mut Bins, shown: &[Kept]) {
    const ROW: f32 = 28.0;
    let small = FontId::proportional(theme::TEXT_S);
    let medium = FontId::proportional(theme::TEXT_M);
    let columns = |r: Rect| {
        let x = r.left() + 30.0;
        let size = r.right() - 84.0;
        let date = size - 130.0;
        let from = x + (date - x) * 0.45;
        (x, from, date, size)
    };
    let (head, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
    let (x, from, date, size) = columns(head);
    let all = !shown.is_empty() && shown.iter().all(|k| b.picked.contains(&k.path));
    let p = ui.painter().clone();
    tick_box(&p, pal, head.left_center() + vec2(14.0, 0.0), all, pal.accent);
    for (at, to, text) in [(x, from, tr!("Name")), (from, date, tr!("Was in")), (date, size, tr!("Deleted##date")), (size, head.right(), tr!("Size"))] {
        line(&p, egui::pos2(at, head.top() + 4.0), to - at - theme::SP_S, text, small.clone(), pal.muted);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, all, tr!("Tick all")));
    if resp.on_hover_text(tr!("Tick all")).clicked() {
        pick_all(b, shown);
    }
    let height = (ui.ctx().content_rect().height() - 330.0).clamp(120.0, 420.0);
    let mut area = egui::ScrollArea::vertical().id_salt("bin_list").max_height(height).min_scrolled_height(height).auto_shrink([false, false]);
    if let Some(c) = b.cursor.filter(|_| std::mem::take(&mut b.reveal)) {
        area = area.vertical_scroll_offset((c as f32 * ROW - height / 2.0).max(0.0));
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        area.show_rows(ui, ROW, shown.len().max(1), |ui, range| {
            if shown.is_empty() {
                let t = if !b.query.is_empty() {
                    tr!("Nothing found")
                } else if b.asking.is_empty() {
                    tr!("The bin is empty")
                } else {
                    tr!("Looking through the drives…")
                };
                ui.label(RichText::new(t).color(pal.muted));
                return;
            }
            for i in range {
                let k = &shown[i];
                let on = b.picked.contains(&k.path);
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
                let p = ui.painter();
                if on {
                    p.rect_filled(r, pal.r, pal.tint(0.14));
                } else if resp.hovered() {
                    p.rect_filled(r, pal.r, pal.hover);
                }
                if b.cursor == Some(i) {
                    p.rect_stroke(r, pal.r, Stroke::new(1.2, pal.accent), egui::StrokeKind::Inside);
                }
                tick_box(p, pal, r.left_center() + vec2(14.0, 0.0), on, pal.accent);
                let (x, from, date, size) = columns(r);
                let icon = Rect::from_center_size(egui::pos2(x + 8.0, r.center().y), Vec2::splat(16.0));
                if k.is_dir {
                    theme::paint_folder(p, icon, theme::folder_color(None), None, false);
                } else {
                    paint_icon(p, icon, file_kind(&k.name), false);
                }
                let y = r.center().y;
                line(p, egui::pos2(x + 22.0, y - 8.0), from - x - 22.0 - theme::SP_S, &k.name, medium.clone(), pal.text);
                let was = k.from.as_ref().and_then(|f| f.parent()).map_or_else(|| tr!("Not known##place").to_owned(), |d| d.display().to_string());
                line(p, egui::pos2(from, y - 7.0), date - from - theme::SP_S, &was, small.clone(), pal.muted);
                line(p, egui::pos2(date, y - 7.0), size - date - theme::SP_S, &fs::format_time(k.deleted), small.clone(), pal.muted);
                let n = b.size(k).map_or("…".to_owned(), fs::format_size);
                line(p, egui::pos2(size, y - 7.0), r.right() - size - theme::SP_S, &n, small.clone(), pal.muted);
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, &k.name));
                if resp.on_hover_text(k.home().display().to_string()).clicked() {
                    b.cursor = Some(i);
                    b.armed = None;
                    if !b.picked.remove(&k.path) {
                        b.picked.insert(k.path.clone());
                    }
                }
            }
        });
    });
}

impl App {
    pub(super) fn bin_open(&mut self) {
        self.bins.look();
        self.bins.query.clear();
        self.bins.picked.clear();
        (self.bins.cursor, self.bins.armed) = (None, None);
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
