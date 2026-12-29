//! The disk health window: a verdict in plain words, what it rests on, and
//! what to do. Opened from a drive's card, its right-click menu or Ctrl+K.

use super::*;
use crate::health::{Disk, Health, Kind, Problem, Reason, Report, Verdict};

const GOOD: Color32 = Color32::from_rgb(0x2f, 0x9e, 0x5b);
const WATCH: Color32 = Color32::from_rgb(0xd0, 0x8a, 0x1c);

pub(super) fn color(v: Verdict, pal: &Palette) -> Color32 {
    match v {
        Verdict::Unknown => pal.muted,
        Verdict::Good => GOOD,
        Verdict::Watch => WATCH,
        Verdict::Bad => drives_ui::FULL,
    }
}

pub(super) fn label(v: Verdict) -> &'static str {
    match v {
        Verdict::Unknown => tr!("Not known##health"),
        Verdict::Good => tr!("Good##health"),
        Verdict::Watch => tr!("Keep an eye on it"),
        Verdict::Bad => tr!("Failing"),
    }
}

fn advice(v: Verdict) -> &'static str {
    match v {
        Verdict::Unknown => "",
        Verdict::Good => tr!("The disk reports no problems. Any disk can still fail without warning, so keep a backup."),
        Verdict::Watch => tr!("The disk still works, but something needs attention. Make sure you have a backup, and check again from time to time."),
        Verdict::Bad => tr!("This disk may stop working soon. Copy your important files to another disk now, then replace it."),
    }
}

fn reason(r: Reason) -> String {
    match r {
        Reason::Failing => tr!("The disk itself expects to fail soon").to_owned(),
        Reason::Unreliable => tr!("The disk says it has become unreliable").to_owned(),
        Reason::ReadOnly => tr!("The disk has locked itself: files can be read, but no longer written").to_owned(),
        Reason::SpareLow => tr!("The spare memory that replaces worn-out parts is nearly used up").to_owned(),
        Reason::BadSectors(n) => trf!("Damaged spots found: {n}"),
        Reason::DataErrors(n) => trf!("Stored data that could not be read back: {n} times"),
        Reason::WornOut => tr!("The disk has been written to more than it was built for").to_owned(),
        Reason::PowerLoss => tr!("Its protection against power cuts no longer works").to_owned(),
        Reason::Hot => tr!("The disk is too hot. Check that air gets to it").to_owned(),
    }
}

fn kind(d: &Disk) -> &'static str {
    match (d.kind, d.usb) {
        (Kind::Hard, false) => tr!("Hard disk"),
        (Kind::Hard, true) => tr!("Hard disk (USB)"),
        (Kind::Ssd, false) => tr!("SSD"),
        (Kind::Ssd, true) => tr!("SSD (USB)"),
        (Kind::Unknown, false) => tr!("Disk##device"),
        (Kind::Unknown, true) => tr!("USB disk"),
    }
}

fn rows(d: &Disk) -> Vec<(&'static str, String)> {
    let mut v = vec![(tr!("Type"), kind(d).to_owned())];
    if d.size > 0 {
        v.push((tr!("Capacity"), fs::format_size(d.size)));
    }
    let Some(r) = &d.reading else { return v };
    if let Some(p) = r.life_used {
        v.push((tr!("Rated life used"), format!("{p}%")));
    }
    if let Some(n) = r.bad_sectors {
        v.push((tr!("Damaged spots"), n.to_string()));
    }
    if let Some(n) = r.data_errors {
        v.push((tr!("Read errors"), n.to_string()));
    }
    if let Some(c) = r.celsius {
        v.push((tr!("Temperature"), format!("{c} °C")));
    }
    if let Some(h) = r.hours {
        let days = h / 24;
        v.push((tr!("Time switched on"), if days < 2 { trf!("{h} hours") } else { trf!("{days} days") }));
    }
    if let Some(n) = r.starts {
        v.push((tr!("Times switched on"), n.to_string()));
    }
    if let Some(b) = r.written {
        v.push((tr!("Written so far"), fs::format_size(b)));
    }
    v
}

fn wrapped(ui: &mut Ui, text: RichText) {
    ui.add(egui::Label::new(text).wrap());
}

fn disk_ui(ui: &mut Ui, pal: &Palette, d: &Disk, index: usize) {
    let v = d.verdict();
    let c = color(v, pal);
    ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
        ui.painter().circle_filled(dot.center(), 6.0, c);
        ui.label(RichText::new(label(v)).size(theme::TEXT_L).strong().color(c));
    });
    if !d.model.is_empty() {
        wrapped(ui, RichText::new(&d.model).color(pal.muted));
    }
    ui.add_space(theme::SP_S);
    let reasons = d.reasons();
    for r in &reasons {
        ui.horizontal_top(|ui| {
            ui.label("•");
            wrapped(ui, RichText::new(reason(*r)).color(pal.text));
        });
    }
    if !reasons.is_empty() {
        ui.add_space(theme::SP_XS);
    }
    let text = match (v, d.ask_admin) {
        (Verdict::Unknown, true) => tr!("Windows shows this disk's health only to an administrator."),
        (Verdict::Unknown, false) => tr!("This disk doesn't tell how it is doing. That is normal for USB sticks, memory cards and some external disks."),
        _ => advice(v),
    };
    wrapped(ui, RichText::new(text).color(pal.text));
    ui.add_space(theme::SP_M);
    egui::Grid::new(("health", index)).num_columns(2).spacing(vec2(theme::SP_XL, theme::SP_XS)).show(ui, |ui| {
        for (k, val) in rows(d) {
            ui.label(RichText::new(k).color(pal.muted));
            ui.label(val);
            ui.end_row();
        }
    });
}

fn report_ui(ui: &mut Ui, pal: &Palette, r: &Report) {
    for (i, d) in r.disks.iter().enumerate() {
        if i > 0 {
            ui.add_space(theme::SP_S);
            ui.separator();
            ui.add_space(theme::SP_S);
        }
        disk_ui(ui, pal, d, i);
    }
    let problem = match &r.problem {
        None => return,
        Some(Problem::NoDisk) => {
            tr!("CircleBack can't tell which disk this drive is on. That is normal for network drives, virtual drives and disk images.").to_owned()
        }
        Some(Problem::NoService) => tr!("The system service that reads disk health (udisks2) isn't running.").to_owned(),
        Some(Problem::Helper(e)) => trf!("Could not check as administrator: {e}"),
    };
    ui.add_space(theme::SP_S);
    wrapped(ui, RichText::new(problem).color(pal.text));
}

/// The window's content.
pub(super) fn health_dialog(ui: &mut Ui, pal: &Palette, health: &mut Health, root: &Path, close: &mut bool) {
    ui.set_width(400.0_f32.min(ui.ctx().content_rect().width() - 80.0));
    ui.heading(trf!("Disk health: {}", platform_drive_name(root)));
    ui.add_space(theme::SP_S);
    let busy = health.busy(root);
    let max = (ui.ctx().content_rect().height() - 220.0).max(120.0);
    egui::ScrollArea::vertical().max_height(max).auto_shrink([false, true]).show(ui, |ui| match health.get(root) {
        Some(r) => report_ui(ui, pal, r),
        None if busy => {
            wrapped(ui, RichText::new(tr!("Asking the disk. If it is asleep, this takes a few seconds.")).color(pal.muted));
        }
        None => {}
    });
    ui.add_space(theme::SP_M);
    ui.horizontal(|ui| {
        let admin = health.get(root).is_some_and(Report::ask_admin);
        if admin && ui.add_enabled(!busy, primary_button(ui, tr!("Check as administrator"))).clicked() {
            health.check(root, true);
        }
        if ui.add_enabled(!busy, egui::Button::new(tr!("Check again"))).clicked() {
            health.check(root, false);
        }
        *close |= ui.button(tr!("Close")).clicked() || ui.input(|i| i.key_pressed(Key::Escape) || i.key_pressed(Key::Enter));
        if busy {
            ui.spinner();
        }
    });
}

impl App {
    /// Network drives and discs have no disk here to ask.
    pub(super) fn has_health(&self, root: &Path) -> bool {
        use crate::info::DriveKind;
        self.drives.get(root).is_some_and(|d| matches!(d.kind, DriveKind::Local | DriveKind::Removable))
    }

    /// The small button on a drive's card: "Health", then what was found.
    /// Returns its width.
    pub(super) fn health_pill(&mut self, ui: &mut Ui, root: &Path, right_top: egui::Pos2) -> f32 {
        let pal = self.pal;
        let found = self.health.get(root).map(Report::verdict).filter(|v| *v != Verdict::Unknown);
        let text = found.map_or(tr!("Health"), label);
        let font = FontId::proportional(theme::TEXT_S);
        let g = ui.painter().layout_no_wrap(text.to_owned(), font, pal.text);
        let dot = if found.is_some() { 12.0 } else { 0.0 };
        let size = vec2(g.size().x + dot + 2.0 * theme::SP_S, g.size().y + 6.0);
        let rect = Rect::from_min_size(right_top - vec2(size.x, 0.0), size);
        let resp = ui.interact(rect, ui.scope_id().with(("health", root)), Sense::click());
        let p = ui.painter();
        p.rect_filled(rect, size.y / 2.0, if resp.hovered() { pal.hover } else { Color32::TRANSPARENT });
        p.rect_stroke(rect, size.y / 2.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
        let x = rect.left() + theme::SP_S;
        if let Some(v) = found {
            p.circle_filled(egui::pos2(x + 4.0, rect.center().y), 4.0, color(v, &pal));
        }
        p.galley(egui::pos2(x + dot, rect.top() + 3.0), g, pal.text);
        self.news.place(ui, &pal, Spot::DriveHealth, &resp, false);
        if resp.on_hover_text(tr!("Ask the disk how it is doing")).clicked() {
            self.actions.push(Action::DiskHealth(Some(root.to_path_buf())));
        }
        size.x + theme::SP_S
    }

    /// The drive the user most likely means: the selected one on the Drives
    /// page, else the one the current folder is on.
    pub(super) fn health_open(&mut self, drive: Option<PathBuf>) {
        let dir = self.current_dir();
        let drive = drive.or_else(|| if fs::is_drives(&dir) { self.selected_path() } else { Some(dir) });
        // Nothing selected on the Drives page: the system's drive.
        let root = drive.map(|d| drive_root(&d)).unwrap_or_else(|| drive_root(&home_dir().unwrap_or_else(fs::root)));
        self.health.check(&root, false);
        self.dialog = Some(Dialog::Health(root));
    }
}

/// The drive a folder is on, as the Drives page lists it.
fn drive_root(p: &Path) -> PathBuf {
    if cfg!(windows) {
        return Drives::root_of(p).unwrap_or_else(|| p.to_path_buf());
    }
    // Its own mount, such as /home on another disk, may not be listed: the
    // disk is looked up by the path, so the folder itself serves as well.
    platform_drives(Path::new("/"))
        .into_iter()
        .filter(|d| p.starts_with(d))
        .max_by_key(|d| d.components().count())
        .unwrap_or_else(|| p.to_path_buf())
}
