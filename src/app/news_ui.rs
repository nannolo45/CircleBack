//! New features, shown rather than told: the cards in the "What's new"
//! window (what a feature is for, a small picture of where it is, the way
//! there and its key), "Show me", which points at the real buttons one after
//! the other, and the "New" marks that stay on them until they are used.
//!
//! A new feature gets a `Tip` in `tips()`, newest first. If it has a button
//! that isn't in `Spot` yet, add it there and call `news.place(…)` where that
//! button is drawn. A test asks for a tip when CHANGELOG.md announces
//! something with "- New …".

use super::*;
use crate::update::{is_newer, Notes};
use std::time::{Duration, Instant};

/// Updates from a version before these cards came show the features since then.
const FIRST: &str = "0.17.46";
/// "New" marks go away after this many days, used or not.
const MARK_DAYS: i64 = 14;
const PICTURE: Vec2 = vec2(172.0, 108.0);

/// A place in the window that can be pointed at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Spot {
    Drives,
    DriveHealth,
    Eject,
    Cleanup,
    DriveMap,
    Bin,
    CleanupFolders,
    Nearby,
    Settings,
    RulesTab,
    Rename,
    Split,
    Compare,
}

/// What the small picture shows around the spots.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scene {
    Files,
    Drives,
    Settings,
}

impl Spot {
    /// The name in the settings file.
    fn key(self) -> &'static str {
        match self {
            Spot::Drives => "drives",
            Spot::DriveHealth => "drive-health",
            Spot::Eject => "eject",
            Spot::Cleanup => "cleanup",
            Spot::DriveMap => "drive-map",
            Spot::Bin => "bin",
            Spot::CleanupFolders => "cleanup-folders",
            Spot::Nearby => "nearby",
            Spot::Settings => "settings",
            Spot::RulesTab => "rules-tab",
            Spot::Rename => "rename",
            Spot::Split => "split",
            Spot::Compare => "compare",
        }
    }

    /// Which part of the window it is in, and what is written on it.
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Spot::Drives => (tr!("In the sidebar"), tr!("Drives")),
            Spot::DriveHealth => (tr!("On a drive's card"), tr!("Health")),
            Spot::Eject => (tr!("On a drive's card"), tr!("Eject")),
            Spot::Cleanup => (tr!("In the sidebar"), tr!("Clean up")),
            Spot::DriveMap => (tr!("In the sidebar"), tr!("Drive map")),
            Spot::Bin => (tr!("In the sidebar"), tr!("CircleBack bin")),
            Spot::CleanupFolders => (tr!("Above the lists in Clean up"), tr!("Group by folder")),
            Spot::Nearby => (tr!("At the bottom of the sidebar"), tr!("Nearby")),
            Spot::Settings => (tr!("At the bottom of the sidebar"), tr!("Settings")),
            Spot::RulesTab => (tr!("At the top of Settings"), tr!("Folder rules")),
            Spot::Rename => (tr!("Above the files"), tr!("Rename")),
            Spot::Split => (tr!("In the bar at the top"), tr!("Split view")),
            Spot::Compare => (tr!("Below the two panes"), tr!("Compare")),
        }
    }

    fn glyph(self) -> Option<Glyph> {
        match self {
            Spot::Drives => Some(Glyph::Drive),
            Spot::Cleanup => Some(Glyph::Broom),
            Spot::DriveMap => Some(Glyph::Map),
            Spot::Bin => Some(Glyph::Delete),
            Spot::Eject => Some(Glyph::Eject),
            Spot::Nearby => Some(Glyph::Send),
            Spot::Settings => Some(Glyph::Gear),
            Spot::Rename => Some(Glyph::Rename),
            Spot::Split => Some(Glyph::Split),
            Spot::DriveHealth | Spot::CleanupFolders | Spot::RulesTab | Spot::Compare => None,
        }
    }

    fn scene(self) -> Scene {
        match self {
            Spot::DriveHealth | Spot::Eject => Scene::Drives,
            Spot::RulesTab => Scene::Settings,
            _ => Scene::Files,
        }
    }

    /// The place an action leads to: doing it another way (a key, a menu)
    /// counts as having found it.
    fn of(a: &Action) -> Option<Spot> {
        match a {
            Action::Navigate(p) if fs::is_drives(p) => Some(Spot::Drives),
            Action::DiskHealth(_) => Some(Spot::DriveHealth),
            Action::Eject(_) => Some(Spot::Eject),
            Action::Cleanup(_) => Some(Spot::Cleanup),
            Action::DriveMap(_) => Some(Spot::DriveMap),
            Action::OpenBin => Some(Spot::Bin),
            Action::ToggleSplit | Action::OpenSplit => Some(Spot::Split),
            Action::Compare => Some(Spot::Compare),
            Action::Nearby | Action::SendNearby => Some(Spot::Nearby),
            Action::OpenSettingsAt(SettingsPage::Rules) => Some(Spot::RulesTab),
            _ => None,
        }
    }
}

struct Step {
    spot: Spot,
    /// What to do there.
    say: &'static str,
    /// Does it for the user, so that the next step is on screen.
    go: Option<Action>,
}

struct Tip {
    /// The version it came with.
    since: &'static str,
    icon: Glyph,
    title: &'static str,
    /// What it is for.
    why: &'static str,
    steps: Vec<Step>,
    /// Another way: where to right-click, and the menu item.
    menu: Option<(&'static str, &'static str)>,
    key: Option<keymap::Command>,
}

/// The features worth showing, newest first.
fn tips() -> Vec<Tip> {
    vec![
        Tip {
            since: "0.17.83",
            icon: Glyph::Rename,
            title: tr!("Photo names with date and camera"),
            why: tr!("Gives many photos names such as 2026-08-26 X-T5 001. A RAF and its JPG keep the same name, and their edits (XMP) are renamed along, so darktable still finds them."),
            steps: vec![Step { spot: Spot::Rename, say: tr!("Select several photos, click Rename, then Template and numbers. Click Date taken and Camera to put them into the name."), go: None }],
            menu: Some((tr!("Right-click the selected photos"), tr!("Rename"))),
            key: Some(keymap::Command::Rename),
        },
        Tip {
            since: "0.17.82",
            icon: Glyph::Split,
            title: tr!("Compare two folders"),
            why: tr!("Shows side by side what one folder is missing or has in an older version, subfolders included, and copies it over with one click. Good for checking a backup."),
            steps: vec![
                Step { spot: Spot::Split, say: tr!("Click Split view, unless it is open already, and open one of the two folders in each pane."), go: Some(Action::OpenSplit) },
                Step { spot: Spot::Compare, say: tr!("Click Compare. The bar above the panes tells what is different and copies it over."), go: None },
            ],
            menu: Some((tr!("Select two folders and right-click"), tr!("Compare these two folders"))),
            key: Some(keymap::Command::Compare),
        },
        Tip {
            since: "0.17.81",
            icon: Glyph::Map,
            title: tr!("Drive map"),
            why: tr!("Shows what fills a drive, as a map you can click into. After a scan, folders show their size in all lists, and later scans tell you which folders grew."),
            steps: vec![Step { spot: Spot::DriveMap, say: tr!("Click Drive map, choose a drive and press Scan. What grew shows the folders that got bigger since an earlier scan."), go: None }],
            menu: Some((tr!("Right-click a drive"), tr!("Show what fills it\u{2026}"))),
            key: Some(keymap::Command::DriveMap),
        },
        Tip {
            since: "0.17.80",
            icon: Glyph::Drive,
            title: tr!("Checked moves"),
            why: tr!("When you move files to another drive, each copy is read back and compared before the original is deleted. This is on already."),
            steps: vec![Step { spot: Spot::Settings, say: tr!("Click Settings. Under General, Moving files, you can turn the check off if speed matters more."), go: None }],
            menu: None,
            key: None,
        },
        Tip {
            since: "0.17.74",
            icon: Glyph::Picture,
            title: tr!("Edits back to their photos"),
            why: tr!("Finds XMP files that were left behind when their photo was removed or moved, and puts them next to the photo. Edits that are there already are never written over."),
            steps: vec![Step { spot: Spot::Cleanup, say: tr!("Click Clean up, scan the drives with your photos and open Edits without their photo."), go: Some(Action::Cleanup(None)) }],
            menu: None,
            key: Some(keymap::Command::Cleanup),
        },
        Tip {
            since: "0.17.72",
            icon: Glyph::Delete,
            title: tr!("Your NAS's own recycle bin"),
            why: tr!("Many network drives keep deleted files in a bin of their own, where they still take up space. Now you can see them, put them back or delete them for good."),
            steps: vec![Step { spot: Spot::Bin, say: tr!("Click CircleBack bin, then The network drive's own at the top. It is there if your network drive has such a bin."), go: None }],
            menu: None,
            key: None,
        },
        Tip {
            since: "0.17.66",
            icon: Glyph::Eject,
            title: tr!("Eject drives"),
            why: tr!("Makes a USB drive, memory card or disc safe to unplug: everything is written to it and nothing on it is open any more."),
            steps: vec![
                Step { spot: Spot::Drives, say: tr!("Click Drives. It lists every drive with its free space."), go: Some(Action::Navigate(fs::drives_dir())) },
                Step { spot: Spot::Eject, say: tr!("Click the eject button on the drive's card and wait until CircleBack says it is safe to unplug."), go: None },
            ],
            menu: Some((tr!("Right-click a drive"), tr!("Eject"))),
            key: None,
        },
        Tip {
            since: "0.17.64",
            icon: Glyph::Split,
            title: tr!("Duplicates side by side"),
            why: tr!("Shows all copies of a file next to each other, so you can decide which one stays. Press its number, then go on with the next."),
            steps: vec![Step { spot: Spot::Cleanup, say: tr!("Click Clean up and open Duplicates. The files of a line are below the list: click the one to keep."), go: None }],
            menu: None,
            key: Some(keymap::Command::Cleanup),
        },
        Tip {
            since: "0.17.62",
            icon: Glyph::Delete,
            title: tr!("CircleBack bin"),
            why: tr!("Network drives and USB sticks have no Recycle Bin. What you delete there now goes to this bin instead of being gone at once."),
            steps: vec![Step { spot: Spot::Bin, say: tr!("Click CircleBack bin to put files back or delete them for good. There you can also have old ones deleted by themselves."), go: None }],
            menu: None,
            key: None,
        },
        Tip {
            since: "0.17.61",
            icon: Glyph::Columns,
            title: tr!("Clean up folder by folder"),
            why: tr!("Shows which folders hold the copies and where the originals are, so you can tick or keep a whole folder at once."),
            steps: vec![
                Step { spot: Spot::Cleanup, say: tr!("Click Clean up and scan the drives you want."), go: Some(Action::Cleanup(None)) },
                Step { spot: Spot::CleanupFolders, say: tr!("After a scan, open a list and click Group by folder. Sort, next to it, takes up to three levels."), go: None },
            ],
            menu: None,
            key: Some(keymap::Command::Cleanup),
        },
        Tip {
            since: "0.17.61",
            icon: Glyph::Picture,
            title: tr!("JPGs of raw photos"),
            why: tr!("Finds JPGs you also have as a raw photo, in any folder. Only those with the same picture go to the Recycle Bin."),
            steps: vec![Step { spot: Spot::Cleanup, say: tr!("Click Clean up, scan the drives with your photos and open JPGs of raw photos."), go: None }],
            menu: None,
            key: Some(keymap::Command::Cleanup),
        },
        Tip {
            since: "0.17.55",
            icon: Glyph::Info,
            title: tr!("Disk health"),
            why: tr!("Tells you whether a disk is good or about to fail, so you can save your files in time."),
            steps: vec![
                Step { spot: Spot::Drives, say: tr!("Click Drives. It lists every drive with its free space."), go: Some(Action::Navigate(fs::drives_dir())) },
                Step { spot: Spot::DriveHealth, say: tr!("Click Health on a drive's card. CircleBack asks the disk and tells you how it is doing."), go: None },
            ],
            menu: Some((tr!("Right-click a drive"), tr!("Check disk health\u{2026}"))),
            key: None,
        },
        Tip {
            since: "0.17.47",
            icon: Glyph::Broom,
            title: tr!("Clean up"),
            why: tr!("Frees space: finds duplicates, large files, old downloads and more. You choose what goes to the Recycle Bin."),
            steps: vec![Step { spot: Spot::Cleanup, say: tr!("Click Clean up, choose the drives to look through and start the scan. Nothing is removed until you say so."), go: None }],
            menu: Some((tr!("Right-click a drive"), tr!("Clean up this drive\u{2026}"))),
            key: Some(keymap::Command::Cleanup),
        },
        Tip {
            since: "0.17.42",
            icon: Glyph::Drive,
            title: tr!("Drives page"),
            why: tr!("Shows all drives at once, with how full each one is."),
            steps: vec![Step { spot: Spot::Drives, say: tr!("Click Drives. It lists every drive with its free space."), go: None }],
            menu: None,
            key: Some(keymap::Command::Drives),
        },
        Tip {
            since: "0.17.28",
            icon: Glyph::Send,
            title: tr!("Nearby"),
            why: tr!("Sends files to another computer or a phone in the same network, without a cable or a cloud."),
            steps: vec![Step { spot: Spot::Nearby, say: tr!("Click Nearby to see the devices around you and to receive files."), go: None }],
            menu: Some((tr!("Select files, then in the bar above them"), tr!("Send"))),
            key: Some(keymap::Command::SendNearby),
        },
        Tip {
            since: "0.17.25",
            icon: Glyph::Download,
            title: tr!("Folder rules"),
            why: tr!("Sorts your Downloads folder into subfolders by rules you set."),
            steps: vec![
                Step { spot: Spot::Settings, say: tr!("Click Settings."), go: Some(Action::OpenSettings) },
                Step { spot: Spot::RulesTab, say: tr!("Click Folder rules, then turn on the rules you want."), go: None },
            ],
            menu: None,
            key: Some(keymap::Command::SortByRules),
        },
    ]
}

/// The tips that came after version `from`.
fn tips_since(from: &str) -> Vec<usize> {
    tips().iter().enumerate().filter(|(_, t)| is_newer(t.since, from)).map(|(k, _)| k).collect()
}

/// The open "What's new" window.
#[derive(Clone)]
struct Win {
    /// After an update, not opened from a menu.
    updated: bool,
    tips: Vec<usize>,
    /// The ones "Show me" went through.
    shown: Vec<usize>,
    notes: Vec<Notes>,
}

/// "Show me": pointing at one place after the other.
struct Coach {
    tip: usize,
    step: usize,
    since: Instant,
    scrolled: bool,
    size: Vec2,
    /// Comes back when the user is through, unless they went to use it.
    back: Option<Win>,
}

pub(super) struct News {
    win: Option<Win>,
    coach: Option<Coach>,
    /// Places with a "New" mark, and since when (Unix time).
    pub(super) marks: Vec<String>,
    pub(super) marked: i64,
    /// Where the places are in this frame.
    seen: Vec<(Spot, Rect)>,
    /// The user clicked the place that "Show me" points at.
    hit: bool,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

impl News {
    /// `last` is the version that ran before, `known` whether that one had
    /// these cards already.
    pub(super) fn new(last: &str, known: bool, marks: Vec<String>, marked: i64) -> Self {
        let cur = env!("CARGO_PKG_VERSION");
        let mut n = Self { win: None, coach: None, marks, marked, seen: Vec::new(), hit: false };
        if now() - n.marked > MARK_DAYS * 86_400 {
            n.marks.clear();
        }
        if last.is_empty() || !is_newer(cur, last) {
            return n;
        }
        let from = if !known && is_newer(last, FIRST) { FIRST } else { last };
        let all = tips();
        let new = tips_since(from);
        for k in &new {
            for s in &all[*k].steps {
                if !n.marks.iter().any(|m| m == s.spot.key()) {
                    n.marks.push(s.spot.key().to_owned());
                }
            }
            n.marked = now();
        }
        let notes = crate::update::changelog_between(crate::update::CHANGELOG, last, cur);
        if !new.is_empty() || !notes.is_empty() {
            n.win = Some(Win { updated: true, tips: new, shown: Vec::new(), notes });
        }
        n
    }

    /// From a menu: all the tips and the last few versions.
    pub(super) fn open(&mut self) {
        let mut notes = crate::update::changelog_between(crate::update::CHANGELOG, "0", env!("CARGO_PKG_VERSION"));
        notes.truncate(5);
        self.coach = None;
        self.win = Some(Win { updated: false, tips: (0..tips().len()).collect(), shown: Vec::new(), notes });
    }

    pub(super) fn is_open(&self) -> bool {
        self.win.is_some()
    }

    pub(super) fn aim(&self) -> Option<Spot> {
        let c = self.coach.as_ref()?;
        Some(tips().get(c.tip)?.steps.get(c.step)?.spot)
    }

    pub(super) fn is_new(&self, s: Spot) -> bool {
        self.marks.iter().any(|m| m == s.key())
    }

    pub(super) fn found(&mut self, s: Spot) {
        self.marks.retain(|m| m != s.key());
    }

    /// Every action passes here on its way.
    pub(super) fn did(&mut self, a: &Action) {
        if let Some(s) = Spot::of(a).filter(|_| !self.marks.is_empty()) {
            self.found(s);
        }
    }

    /// A place was drawn: remember where, mark it while it is new, and bring
    /// it into view when "Show me" is about it. `word`: there is room for the
    /// word "New" at its right end, otherwise it gets a dot.
    pub(super) fn place(&mut self, ui: &Ui, pal: &Palette, s: Spot, r: &egui::Response, word: bool) {
        let aimed = self.coach.is_some() && self.aim() == Some(s);
        if aimed {
            if let Some(c) = self.coach.as_mut().filter(|c| !c.scrolled) {
                c.scrolled = true;
                r.scroll_to_me(None);
            }
        }
        let vis = r.rect.intersect(ui.clip_rect());
        if vis.is_positive() && !self.seen.iter().any(|x| x.0 == s) {
            self.seen.push((s, vis));
        }
        if self.is_new(s) {
            if word {
                new_pill(ui.painter(), pal, r.rect.right_center() - vec2(6.0, 0.0));
            } else {
                let at = r.rect.right_top() + vec2(-2.0, 2.0);
                ui.painter().circle(at, 4.0, pal.accent, Stroke::new(1.5, pal.chrome));
            }
        }
        if r.clicked() {
            self.found(s);
            self.hit |= aimed;
        }
    }
}

/// The word "New" on the accent color, its right end at `right`.
fn new_pill(p: &egui::Painter, pal: &Palette, right: egui::Pos2) -> f32 {
    let g = p.layout_no_wrap(tr!("New##mark").to_owned(), FontId::proportional(theme::TEXT_XS), on_accent(pal));
    let size = g.size() + vec2(12.0, 3.0);
    let r = Rect::from_min_size(egui::pos2(right.x - size.x, right.y - size.y / 2.0), size);
    p.rect_filled(r, size.y / 2.0, pal.accent);
    p.galley(r.min + vec2(6.0, 1.5), g, Color32::WHITE);
    size.x
}

/// Black or white, whichever reads better on the accent color.
fn on_accent(pal: &Palette) -> Color32 {
    let [r, g, b, _] = pal.accent.to_array();
    if 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32 > 150.0 { Color32::from_gray(20) } else { Color32::WHITE }
}

/// A menu item that may be new.
pub(super) fn menu_new(ui: &mut Ui, pal: &Palette, label: &str, new: bool) -> egui::Response {
    if !new {
        return ui.button(label);
    }
    // The blank keys leave room: the word is wider than a switch.
    menu_row(ui, pal, label, "      ", |p, r| {
        new_pill(p, pal, r.right_center());
    })
}

/// A number in a circle, the same in the picture and in the words.
fn number(p: &egui::Painter, pal: &Palette, at: egui::Pos2, n: usize) {
    p.circle(at, 7.5, pal.accent, Stroke::new(1.5, pal.bg));
    p.text(at, Align2::CENTER_CENTER, n.to_string(), FontId::proportional(theme::TEXT_XS), on_accent(pal));
}

/// The window in small, with the places of the tip lit up.
fn picture(p: &egui::Painter, pal: &Palette, r: Rect, tip: &Tip, sidebar_left: bool) {
    let line = |x: f32, y: f32, w: f32, c: Color32| {
        p.rect_filled(Rect::from_min_size(egui::pos2(x, y - 1.5), vec2(w, 3.0)), 1.5, c);
    };
    let soft = pal.text.gamma_multiply(0.22);
    let faint = pal.text.gamma_multiply(0.10);
    p.rect(r, 6.0, pal.bg, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
    // Title bar: a tab and the window buttons.
    line(r.left() + 8.0, r.top() + 7.0, 26.0, soft);
    for k in 0..3 {
        p.circle_filled(egui::pos2(r.right() - 8.0 - 7.0 * k as f32, r.top() + 7.0), 1.8, soft);
    }
    p.hline((r.left() + 1.0)..=(r.right() - 1.0), r.top() + 14.0, Stroke::new(1.0, pal.divider));
    let body = Rect::from_min_max(r.min + vec2(1.0, 15.0), r.max - vec2(1.0, 1.0));
    let side_w = 52.0;
    let side = if sidebar_left { body.with_max_x(body.left() + side_w) } else { body.with_min_x(body.right() - side_w) };
    let main = if sidebar_left { body.with_min_x(side.right()) } else { body.with_max_x(side.left()) };
    p.rect_filled(side, 0.0, pal.text.gamma_multiply(0.05));
    let row = |y: f32| Rect::from_min_size(egui::pos2(side.left() + 3.0, y), vec2(side_w - 6.0, 10.5));
    // Home, Recent, Starred, Drives, Clean up, Drive map, the bin; Nearby and Settings below.
    let top = |k: usize| row(side.top() + 2.0 + 9.1 * k as f32);
    let low = |k: usize| row(side.bottom() - 25.0 + 11.5 * k as f32);
    for q in [top(0), top(1), top(2), top(3), top(4), top(5), top(6), low(0), low(1)] {
        p.circle_filled(q.left_center() + vec2(6.0, 0.0), 2.0, soft);
        line(q.left() + 12.0, q.center().y, 22.0, soft);
    }
    let last = tip.steps.last().map_or(Scene::Files, |s| s.spot.scene());
    let cards = |k: usize| {
        let w = (main.width() - 18.0) / 2.0;
        Rect::from_min_size(main.min + vec2(6.0 + (k % 2) as f32 * (w + 6.0), 8.0 + (k / 2) as f32 * 40.0), vec2(w, 34.0))
    };
    let win = r.shrink2(vec2(14.0, 0.0)).with_min_y(r.top() + 22.0).with_max_y(r.bottom() - 7.0);
    let tab = |k: usize| Rect::from_min_size(win.min + vec2(7.0 + 26.0 * k as f32, 16.0), vec2(22.0, 11.0));
    match last {
        Scene::Files => {
            for c in 0..3 {
                let x = main.left() + 8.0 + c as f32 * main.width() / 3.0;
                if c > 0 {
                    p.vline(x - 6.0, main.y_range(), Stroke::new(1.0, pal.divider));
                }
                for k in 0..(6 - c) {
                    line(x, main.top() + 10.0 + 11.0 * k as f32, 24.0 - (k * 5 % 9) as f32, faint);
                }
            }
        }
        Scene::Drives => {
            for k in 0..4 {
                let c = cards(k);
                p.rect_stroke(c, 3.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
                line(c.left() + 5.0, c.top() + 8.0, 14.0, soft);
                line(c.left() + 5.0, c.bottom() - 7.0, c.width() - 10.0, faint);
                line(c.left() + 5.0, c.bottom() - 7.0, (c.width() - 10.0) * [0.7, 0.4, 0.55, 0.25][k], soft);
            }
        }
        Scene::Settings => {}
    }
    // Lit places in the sidebar go under the Settings window, their numbers on top.
    let mut numbers = Vec::new();
    let light = |spot: Spot, q: Rect| {
        p.rect(q, 4.0, pal.tint(0.35), Stroke::new(1.5, pal.accent), egui::StrokeKind::Outside);
        match spot.glyph() {
            Some(g) => {
                paint_glyph(p, Rect::from_center_size(q.left_center() + vec2(6.0, 0.0), vec2(8.0, 8.0)), g, pal.accent);
                line(q.left() + 13.0, q.center().y, q.width() - 19.0, pal.accent);
            }
            None => line(q.left() + 4.0, q.center().y, q.width() - 8.0, pal.accent),
        }
    };
    let mut window_drawn = false;
    for (k, s) in tip.steps.iter().enumerate() {
        if s.spot.scene() == Scene::Settings && !window_drawn {
            window_drawn = true;
            p.rect(win.with_max_y(low(0).top() - 3.0), 5.0, pal.chrome, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
            line(win.left() + 7.0, win.top() + 8.0, 24.0, soft);
            for t in 0..5 {
                line(tab(t).left() + 3.0, tab(t).center().y, 16.0, soft);
            }
            for l in 0..2 {
                line(win.left() + 7.0, win.top() + 37.0 + 9.0 * l as f32, 90.0 - 30.0 * l as f32, faint);
            }
        }
        let q = match s.spot {
            Spot::Drives => top(3),
            Spot::Cleanup => top(4),
            Spot::DriveMap => top(5),
            Spot::Bin => top(6),
            Spot::CleanupFolders => Rect::from_min_size(main.right_top() + vec2(-40.0, 4.0), vec2(34.0, 11.0)),
            Spot::Nearby => low(0),
            Spot::Settings => low(1),
            Spot::DriveHealth | Spot::Eject => {
                let c = cards(1);
                Rect::from_min_size(c.right_top() + vec2(-25.0, 3.0), vec2(22.0, 11.0))
            }
            Spot::RulesTab => tab(4),
            Spot::Rename => Rect::from_min_size(main.min + vec2(42.0, 2.0), vec2(36.0, 11.0)),
            Spot::Split => Rect::from_min_size(main.right_top() + vec2(-40.0, 4.0), vec2(34.0, 11.0)),
            Spot::Compare => Rect::from_min_size(main.center_bottom() + vec2(-22.0, -15.0), vec2(44.0, 11.0)),
        };
        light(s.spot, q);
        numbers.push((q.right_top(), k + 1));
    }
    if numbers.len() > 1 {
        for (at, n) in numbers {
            number(p, pal, at, n);
        }
    }
}

/// A word as it stands on a button or in a menu.
fn word_chip(ui: &mut Ui, pal: &Palette, glyph: Option<Glyph>, text: &str) {
    let g = ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(theme::TEXT_S), pal.text);
    let ic = if glyph.is_some() { 17.0 } else { 0.0 };
    let (r, _) = ui.allocate_exact_size(vec2(g.size().x + ic + 14.0, 20.0), Sense::hover());
    ui.painter().rect_filled(r, 5.0, pal.tint(0.16));
    if let Some(gl) = glyph {
        paint_glyph(ui.painter(), Rect::from_center_size(r.left_center() + vec2(14.0, 0.0), vec2(12.0, 12.0)), gl, pal.accent);
    }
    ui.painter().galley(egui::pos2(r.left() + 7.0 + ic, r.center().y - g.size().y / 2.0), g, pal.text);
}

/// A key, drawn like one.
fn key_cap(ui: &mut Ui, pal: &Palette, text: &str) {
    let g = ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(theme::TEXT_S), pal.text);
    let (r, _) = ui.allocate_exact_size(vec2(g.size().x + 14.0, 20.0), Sense::hover());
    ui.painter().rect(r, 4.0, pal.field, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
    ui.painter().hline((r.left() + 3.0)..=(r.right() - 3.0), r.bottom() - 1.5, Stroke::new(1.5, pal.border));
    ui.painter().galley(r.center() - g.size() / 2.0, g, pal.text);
}

fn small(ui: &mut Ui, pal: &Palette, text: &str) {
    ui.label(RichText::new(text).size(theme::TEXT_S).color(pal.muted));
}

fn chevron(ui: &mut Ui, pal: &Palette) {
    let (r, _) = ui.allocate_exact_size(vec2(10.0, 20.0), Sense::hover());
    paint_glyph(ui.painter(), Rect::from_center_size(r.center(), vec2(9.0, 9.0)), Glyph::Chevron, pal.muted);
}

/// One feature; true when "Show me" was clicked.
fn card(ui: &mut Ui, pal: &Palette, tip: &Tip, km: &Keymap, shown: bool, sidebar_left: bool) -> bool {
    let mut go = false;
    egui::Frame::new()
        .fill(pal.text.gamma_multiply(0.04))
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::same(theme::SP_M as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SP_L;
                let (r, resp) = ui.allocate_exact_size(PICTURE, Sense::click());
                picture(ui.painter(), pal, r, tip, sidebar_left);
                go = resp.on_hover_text(tr!("Show me")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
                    ui.horizontal(|ui| {
                        let (i, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                        paint_glyph(ui.painter(), i, tip.icon, pal.accent);
                        ui.label(RichText::new(tip.title).size(theme::TEXT_L).strong().color(pal.text));
                    });
                    ui.add(egui::Label::new(RichText::new(tip.why).size(theme::TEXT_M).color(pal.text)).wrap());
                    ui.add_space(2.0);
                    let many = tip.steps.len() > 1;
                    for (k, s) in tip.steps.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if many {
                                let (n, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
                                number(ui.painter(), pal, n.center(), k + 1);
                            }
                            let (area, name) = s.spot.words();
                            small(ui, pal, area);
                            chevron(ui, pal);
                            word_chip(ui, pal, s.spot.glyph(), name);
                        });
                    }
                    if let Some((area, item)) = tip.menu {
                        ui.horizontal_wrapped(|ui| {
                            small(ui, pal, &trf!("Or: {area}"));
                            chevron(ui, pal);
                            word_chip(ui, pal, None, item);
                        });
                    }
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        let b = egui::Button::new(RichText::new(tr!("Show me")).color(pal.accent)).stroke(Stroke::new(1.0, pal.accent)).fill(Color32::TRANSPARENT);
                        go |= ui.add(b).clicked();
                        if shown {
                            let (c, _) = ui.allocate_exact_size(vec2(14.0, 20.0), Sense::hover());
                            paint_glyph(ui.painter(), Rect::from_center_size(c.center(), vec2(13.0, 13.0)), Glyph::Check, pal.accent);
                        }
                        let keys = tip.key.map(|c| km.label(c)).unwrap_or_default();
                        if !keys.is_empty() {
                            ui.add_space(theme::SP_S);
                            small(ui, pal, tr!("Key##shortcut"));
                            key_cap(ui, pal, &keys);
                        }
                    });
                });
            });
        });
    go
}

/// Where the note goes: beside the place if it fits, else below or above.
/// With the point its arrow starts from.
fn note_at(at: Rect, size: Vec2, screen: Rect) -> (Rect, Vec2) {
    const GAP: f32 = 18.0;
    let room = screen.shrink(8.0);
    let c = at.center();
    let options = [
        (egui::pos2(at.right() + GAP, c.y - size.y / 2.0), vec2(-1.0, 0.0), at.right() + GAP + size.x <= room.right()),
        (egui::pos2(at.left() - GAP - size.x, c.y - size.y / 2.0), vec2(1.0, 0.0), at.left() - GAP - size.x >= room.left()),
        (egui::pos2(c.x - size.x / 2.0, at.bottom() + GAP), vec2(0.0, -1.0), at.bottom() + GAP + size.y <= room.bottom()),
        (egui::pos2(c.x - size.x / 2.0, at.top() - GAP - size.y), vec2(0.0, 1.0), true),
    ];
    let (min, dir, _) = options.into_iter().find(|o| o.2).unwrap_or(options[3]);
    let x = min.x.min(room.right() - size.x).max(room.left());
    let y = min.y.min(room.bottom() - size.y).max(room.top());
    (Rect::from_min_size(egui::pos2(x, y), size), dir)
}

impl App {
    /// "What's new", after an update or from a menu.
    pub(super) fn news_window(&mut self, ctx: &egui::Context) {
        let Some(mut win) = self.news.win.clone() else { return };
        let pal = self.pal;
        let all = tips();
        let left = self.prefs().sidebar == theme::Side::Left;
        let frame = egui::Frame::window(&ctx.global_style())
            .fill(pal.chrome)
            .inner_margin(egui::Margin::symmetric(theme::SP_XL as i8, theme::SP_L as i8));
        let (mut close, mut show) = (false, None);
        let screen = ctx.content_rect();
        let width = if win.tips.is_empty() { 440.0 } else { 620.0_f32.min(screen.width() - 80.0) };
        egui::Modal::new(Id::unique("whats_new")).frame(frame).show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 6.0;
            if win.updated {
                ui.label(RichText::new(tr!("Updated")).size(theme::TEXT_S).color(pal.muted));
            }
            ui.label(RichText::new(trf!("What's new in CircleBack {}", env!("CARGO_PKG_VERSION"))).size(theme::TEXT_XL).strong().color(pal.text));
            ui.add_space(theme::SP_S);
            if win.tips.is_empty() {
                notes_list(ui, &pal, &win.notes);
            } else {
                egui::ScrollArea::vertical().max_height((screen.height() - 220.0).clamp(140.0, 520.0)).auto_shrink([false, true]).show(ui, |ui| {
                    // Clear of the scroll bar.
                    ui.set_width(ui.available_width() - theme::SP_M);
                    ui.spacing_mut().item_spacing.y = theme::SP_S;
                    for &k in &win.tips {
                        if card(ui, &pal, &all[k], &self.keymap, win.shown.contains(&k), left) {
                            show = Some(k);
                        }
                    }
                    if !win.notes.is_empty() {
                        egui::CollapsingHeader::new(RichText::new(tr!("Everything that changed")).size(theme::TEXT_S).color(pal.muted)).show(ui, |ui| {
                            notes_items(ui, &pal, &win.notes);
                        });
                    }
                });
            }
            ui.add_space(theme::SP_M);
            ui.horizontal(|ui| {
                ui.spacing_mut().button_padding = vec2(theme::SP_M, 5.0);
                ui.spacing_mut().interact_size.y = 28.0;
                close = ui.add(primary_button(ui, "OK")).clicked();
                if win.updated {
                    // The menu's sign is painted: not every font has it.
                    ui.add_space(theme::SP_S);
                    ui.spacing_mut().item_spacing.x = 6.0;
                    small(ui, &pal, tr!("Find this again later:"));
                    word_chip(ui, &pal, Some(Glyph::More), tr!("More"));
                    chevron(ui, &pal);
                    word_chip(ui, &pal, None, tr!("What's new"));
                }
            });
            close |= ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Escape));
        });
        if let Some(k) = show {
            win.shown.push(k);
            self.settings = None;
            self.news.win = None;
            self.news.hit = false;
            self.news.coach = Some(Coach { tip: k, step: 0, since: Instant::now(), scrolled: false, size: vec2(290.0, 130.0), back: Some(win) });
            ctx.request_repaint();
        } else if close {
            self.news.win = None;
        }
    }

    /// Enter and Esc while "Show me" is up, before anything else takes them.
    /// True when the keyboard isn't for the files now.
    pub(super) fn news_keys(&mut self, ctx: &egui::Context, text_focused: bool) -> bool {
        if self.news.win.is_some() {
            // The window reads its keys itself; a question goes before it.
            return self.conflict_now().is_none() && !self.nearby_asking();
        }
        if self.news.coach.is_none() || text_focused {
            return false;
        }
        let (esc, enter) = ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::Escape), i.consume_key(Modifiers::NONE, Key::Enter)));
        if esc {
            self.news_end(true);
        } else if enter {
            self.news_next();
        }
        esc || enter
    }

    fn news_end(&mut self, back: bool) {
        if let Some(c) = self.news.coach.take() {
            self.news.win = c.back.filter(|_| back);
            if self.news.win.is_some() {
                self.settings = None;
            }
        }
    }

    /// "Next": do this step for the user and point at the next one.
    fn news_next(&mut self) {
        let Some(c) = self.news.coach.as_mut() else { return };
        let mut steps = tips().swap_remove(c.tip).steps;
        if c.step + 1 >= steps.len() {
            self.news_end(true);
            return;
        }
        let go = steps.swap_remove(c.step).go;
        c.step += 1;
        c.since = Instant::now();
        c.scrolled = false;
        self.actions.extend(go);
    }

    /// Points at the place of the current step. Clicks go through to it.
    pub(super) fn news_coach(&mut self, ctx: &egui::Context) {
        let seen = std::mem::take(&mut self.news.seen);
        if std::mem::take(&mut self.news.hit) {
            // The button did its work already.
            if let Some(c) = self.news.coach.as_mut() {
                if c.step + 1 < tips()[c.tip].steps.len() {
                    c.step += 1;
                    c.since = Instant::now();
                    c.scrolled = false;
                } else {
                    self.news_end(false);
                }
            }
            ctx.request_repaint();
            return;
        }
        if self.dialog.is_some() || self.nearby_asking() || self.conflict_now().is_some() || egui::Popup::is_any_open(ctx) {
            return;
        }
        let Some(c) = self.news.coach.as_ref() else { return };
        let all = tips();
        let tip = &all[c.tip];
        let step = &tip.steps[c.step];
        let at = seen.iter().find(|x| x.0 == step.spot).map(|x| x.1);
        let waited = c.since.elapsed();
        if at.is_none() && waited < Duration::from_millis(1500) {
            // The page may still be loading.
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let (pal, size) = (self.pal, c.size);
        let screen = ctx.content_rect();
        let dim = Color32::from_black_alpha(if pal.dark { 130 } else { 90 });
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("news_dim")));
        let (note, dir) = match at {
            Some(r) => {
                let hole = r.expand(4.0);
                for d in [
                    screen.with_max_y(hole.top()),
                    screen.with_min_y(hole.bottom()),
                    Rect::from_min_max(egui::pos2(screen.left(), hole.top()), hole.left_bottom()),
                    Rect::from_min_max(hole.right_top(), egui::pos2(screen.right(), hole.bottom())),
                ] {
                    p.rect_filled(d, 0.0, dim);
                }
                p.rect_stroke(hole, 6.0, Stroke::new(2.5, pal.accent), egui::StrokeKind::Outside);
                // Draws the eye for a moment, then keeps still.
                let t = waited.as_secs_f32();
                if t < 4.0 {
                    let f = (t / 1.0).fract();
                    p.rect_stroke(hole.expand(14.0 * f), 6.0 + 14.0 * f, Stroke::new(2.5, pal.accent.gamma_multiply(1.0 - f)), egui::StrokeKind::Outside);
                    ctx.request_repaint_after(Duration::from_millis(16));
                }
                note_at(hole, size, screen)
            }
            None => {
                p.rect_filled(screen, 0.0, dim);
                (Rect::from_center_size(screen.center(), size), Vec2::ZERO)
            }
        };
        let n = tip.steps.len();
        let (mut next, mut stop) = (false, false);
        let area = egui::Area::new(Id::unique("news_note")).order(egui::Order::Tooltip).fixed_pos(note.min).constrain(false).show(ctx, |ui| {
            egui::Frame::new()
                .fill(pal.chrome.blend(pal.chrome.to_opaque()))
                .stroke(Stroke::new(1.5, pal.accent))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(theme::SP_M as i8))
                .show(ui, |ui| {
                    ui.set_width(270.0);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.horizontal(|ui| {
                        if n > 1 {
                            let (r, _) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::hover());
                            number(ui.painter(), &pal, r.center(), c.step + 1);
                        }
                        ui.label(RichText::new(tip.title).size(theme::TEXT_L).strong().color(pal.text));
                        if n > 1 {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                small(ui, &pal, &trf!("{} of {}##steps", c.step + 1, n));
                            });
                        }
                    });
                    ui.add(egui::Label::new(RichText::new(step.say).size(theme::TEXT_M).color(pal.text)).wrap());
                    if at.is_none() {
                        let (area, name) = step.spot.words();
                        ui.horizontal_wrapped(|ui| {
                            small(ui, &pal, area);
                            chevron(ui, &pal);
                            word_chip(ui, &pal, step.spot.glyph(), name);
                        });
                        small(ui, &pal, tr!("It isn't on screen right now."));
                    }
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        let last = c.step + 1 >= n;
                        next = ui.add(primary_button(ui, if last { tr!("Got it") } else { tr!("Next##step") })).clicked();
                        if !last {
                            stop = ui.button(tr!("Close")).clicked();
                        }
                    });
                });
        });
        let got = area.response.rect;
        if dir != Vec2::ZERO {
            // The arrow, from the note to the place.
            let hole = at.map_or(Rect::NOTHING, |r| r.expand(4.0));
            let inside = |v: f32, lo: f32, hi: f32| v.clamp(lo + 14.0, (hi - 14.0).max(lo + 14.0));
            let base = if dir.x != 0.0 {
                egui::pos2(if dir.x < 0.0 { got.left() } else { got.right() }, inside(hole.center().y, got.top(), got.bottom()))
            } else {
                egui::pos2(inside(hole.center().x, got.left(), got.right()), if dir.y < 0.0 { got.top() } else { got.bottom() })
            };
            let side = vec2(dir.y, dir.x) * 8.0;
            p.add(egui::Shape::convex_polygon(vec![base + dir * 12.0, base + side, base - side], pal.accent, Stroke::NONE));
        }
        if let Some(c) = self.news.coach.as_mut() {
            if (c.size - got.size()).length() > 0.5 {
                c.size = got.size();
                ctx.request_repaint();
            }
        }
        if stop {
            self.news_end(true);
        } else if next {
            self.news_next();
        }
        if stop || next {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::{changelog_between, CHANGELOG};

    #[test]
    fn new_features_in_the_changelog_have_a_tip() {
        let all = tips();
        for n in changelog_between(CHANGELOG, "0.17.59", "999") {
            if n.items.iter().any(|i| i.starts_with("New ")) {
                assert!(all.iter().any(|t| t.since == n.version), "{} announces something new: add a Tip in src/app/news_ui.rs", n.version);
            }
        }
        for t in &all {
            assert!(!is_newer(t.since, env!("CARGO_PKG_VERSION")), "{} isn't out yet", t.since);
            assert!(!t.steps.is_empty());
            // Without `go`, "Next" would point at something that isn't there.
            assert!(t.steps.iter().rev().skip(1).all(|s| s.go.is_some()), "{}", t.title);
        }
        assert!(all.windows(2).all(|w| !is_newer(w[1].since, w[0].since)), "newest first");
    }

    #[test]
    fn an_update_shows_what_came_since() {
        let of = |last: &str, known: bool| News::new(last, known, Vec::new(), 0);
        // The first version with these cards also shows the features just before it.
        let n = of("0.17.59", false);
        assert!(n.win.as_ref().is_some_and(|w| w.tips.len() == tips_since(FIRST).len() && !w.tips.is_empty()));
        assert!(n.is_new(Spot::DriveHealth) && n.is_new(Spot::Cleanup) && !n.is_new(Spot::Nearby));
        // An older one shows more than that.
        assert!(of("0.17.20", false).is_new(Spot::Nearby));
        // Later on, only what is newer than the last version.
        assert!(!of("0.17.59", true).is_new(Spot::DriveHealth));
        // Nothing for a first start, or the same version again.
        assert!(!of("", false).is_open());
        assert!(!of(env!("CARGO_PKG_VERSION"), true).is_open());
    }

    #[test]
    fn marks_go_when_used_or_old() {
        let mut n = News::new("", true, vec!["cleanup".into(), "gone-in-this-version".into()], now());
        assert!(n.is_new(Spot::Cleanup));
        n.did(&Action::Cleanup(None));
        assert!(!n.is_new(Spot::Cleanup));
        let old = News::new("", true, vec!["cleanup".into()], now() - (MARK_DAYS + 1) * 86_400);
        assert!(!old.is_new(Spot::Cleanup));
    }

    #[test]
    fn the_note_stays_on_screen() {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(700.0, 420.0));
        for at in [vec2(5.0, 100.0), vec2(5.0, 395.0), vec2(620.0, 5.0), vec2(300.0, 390.0)] {
            let at = Rect::from_min_size(at.to_pos2(), vec2(70.0, 22.0));
            let (n, _) = note_at(at, vec2(290.0, 140.0), screen);
            assert!(screen.contains_rect(n) && !n.intersects(at), "{at:?} {n:?}");
        }
    }
}
