//! The Extract dialog: what an archive holds, where to put it, and whether
//! in a new folder. Opened by double-clicking an archive (when CircleBack
//! opens archives), "Extract to…" in the menus and palette, or Ctrl+Shift+X.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use egui::{Key, RichText, Ui, vec2};

use super::{App, primary_button};
use crate::archive::{self, Listing};
use crate::fs;
use crate::ops::Op;
use crate::theme;

/// Entries shown in the contents list (the totals count all of them).
const SHOWN: usize = 3000;

pub struct ExtractDlg {
    archives: Vec<PathBuf>,
    dest: String,
    new_folder: bool,
    open_after: bool,
    listing: Arc<Mutex<Option<Result<Listing, String>>>>,
    /// Quick destinations: label and folder.
    places: Vec<(String, PathBuf)>,
    focus: bool,
    /// The folder picker under the path box, while it is open.
    browse: Option<Browser>,
    /// The path box had keyboard focus last frame (Tab completes then).
    pub(super) field_focused: bool,
    /// Tab was pressed in the path box (taken out of the input early, so
    /// it doesn't move the focus).
    pub(super) tab: bool,
    /// Up/Down presses in the path box, taken out the same way.
    pub(super) step: i32,
}

/// Lists the subfolders of the folder in the path box. Typing filters by
/// the part after the last separator.
struct Browser {
    /// The folder listed, and the text the list was made for.
    dir: PathBuf,
    for_text: String,
    folders: Vec<(String, PathBuf)>,
    error: Option<String>,
    /// Highlighted row (arrow keys), if any.
    cursor: Option<usize>,
    scroll_to: bool,
}

impl Browser {
    fn new() -> Self {
        Browser {
            dir: PathBuf::new(),
            for_text: "\u{0}".to_owned(),
            folders: Vec::new(),
            error: None,
            cursor: None,
            scroll_to: false,
        }
    }

    /// Re-list when the typed text changed: "C:\Users\" lists Users,
    /// "C:\Users\to" lists Users filtered by "to".
    fn sync(&mut self, text: &str) {
        if self.for_text == text {
            return;
        }
        self.for_text = text.to_owned();
        self.cursor = None;
        let typed = text.trim();
        let (dir, filter) = match resolve(typed) {
            None => (fs::root(), String::new()),
            Some(p) if p.is_dir() => (p, String::new()),
            Some(p) => match (p.parent(), p.file_name()) {
                (Some(parent), Some(name)) if parent.is_dir() => {
                    (parent.to_path_buf(), name.to_string_lossy().to_lowercase())
                }
                _ => (fs::root(), String::new()),
            },
        };
        self.dir = dir;
        match fs::list_dir(&self.dir) {
            Ok(v) => {
                let mut f: Vec<(String, PathBuf)> = v
                    .into_iter()
                    .filter(|e| e.is_dir && !e.hidden && !e.name.starts_with('.'))
                    .filter(|e| filter.is_empty() || e.name_lower.starts_with(&filter))
                    .map(|e| (e.name, e.path))
                    .collect();
                f.sort_by(|a, b| fs::natural_cmp(&a.0.to_lowercase(), &b.0.to_lowercase()));
                self.folders = f;
                self.error = None;
            }
            Err(e) => {
                self.folders.clear();
                self.error = Some(e.to_string());
            }
        }
    }
}

/// The text for a folder in the path box: with a trailing separator, so
/// the picker lists what is inside it.
fn dir_text(p: &Path) -> String {
    let mut t = p.display().to_string();
    if !t.ends_with(['/', '\\']) && !t.is_empty() {
        t.push(std::path::MAIN_SEPARATOR);
    }
    t
}

impl App {
    /// Open the Extract dialog for these archives.
    pub(super) fn extract_dialog(&mut self, archives: Vec<PathBuf>) {
        let archives: Vec<PathBuf> = archives
            .into_iter()
            .filter(|p| !p.is_dir() && archive::is_archive(p))
            .collect();
        let archives = archive::one_per_set(archives);
        let Some(first) = archives.first().cloned() else {
            self.status = Some((tr!("Select a zip, 7z or tar archive to extract").to_owned(), true));
            return;
        };
        let parent = first.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut places = vec![(tr!("Next to the archive").to_owned(), parent.clone())];
        let mut add = |label: String, p: PathBuf| {
            if p.is_dir() && !places.iter().any(|(_, q)| *q == p) {
                places.push((label, p));
            }
        };
        let here = self.current_dir();
        add(trf!("This folder ({})", fs::display_name(&here)), here);
        if self.split {
            if let Some(o) = self.other.as_ref().and_then(|o| o.columns.get(o.active)) {
                add(trf!("Other pane ({})", fs::display_name(&o.dir)), o.dir.clone());
            }
        }
        for (name, p) in self.places.iter().take(6) {
            add(name.clone(), p.clone());
        }
        for p in self.pins.iter().take(8) {
            add(fs::display_name(p), p.clone());
        }
        if let Some(h) = super::home_dir() {
            add(tr!("Home").to_owned(), h);
        }
        let listing = Arc::new(Mutex::new(None));
        if archives.len() == 1 {
            let slot = listing.clone();
            let ctx = self.ctx.clone();
            let path = first.clone();
            std::thread::spawn(move || {
                let r = archive::list(&path, SHOWN).map_err(|e| e.to_string());
                *slot.lock().unwrap() = Some(r);
                ctx.request_repaint();
            });
        }
        self.dialog = Some(super::Dialog::Extract(Box::new(ExtractDlg {
            archives,
            dest: parent.display().to_string(),
            new_folder: true,
            open_after: true,
            listing,
            places,
            focus: true,
            browse: None,
            field_focused: false,
            tab: false,
            step: 0,
        })));
    }
}

/// The dialog's body. Returns the jobs to start and the folder to show, or
/// None while it stays open; `close` is set on Cancel too.
pub(super) fn extract_ui(ui: &mut Ui, d: &mut ExtractDlg, close: &mut bool) -> Option<(Vec<Op>, Option<PathBuf>)> {
    ui.set_width(560.0);
    let weak = ui.visuals().weak_text_color();
    let one = d.archives.len() == 1;
    let stem = archive::stem(&d.archives[0]);
    if one {
        let n = archive::parts(&d.archives[0]).len();
        let parts = if n > 1 { trf!(" ({n} parts)") } else { String::new() };
        ui.heading(trf!("Extract \u{201c}{}\u{201d}{parts}", archive::whole_name(&d.archives[0])));
    } else {
        ui.heading(trf!("Extract {} archives", d.archives.len()));
    }
    ui.add_space(theme::SP_XS);

    // Contents.
    let listing = d.listing.lock().unwrap().clone();
    let single_folder = listing
        .as_ref()
        .and_then(|l| l.as_ref().ok())
        .is_some_and(|l| l.tops.len() == 1 && l.tops[0] == stem && l.entries.iter().any(|e| e.2 || e.0.contains('/')));
    if one && d.browse.is_none() {
        match &listing {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(tr!("Reading the contents…")).color(weak));
                });
            }
            Some(Err(e)) => {
                ui.label(RichText::new(trf!("Can't read this archive: {e}")).color(ui.visuals().warn_fg_color));
            }
            Some(Ok(l)) if l.unknown => {
                ui.label(RichText::new(tr!("The parts are joined first, so the contents show up once extracted.")).color(weak));
            }
            Some(Ok(l)) => {
                let items = crate::i18n::files(l.files as u64);
                ui.label(RichText::new(trf!("{items}, {} unpacked", fs::format_size(l.size))).color(weak));
                egui::Frame::new()
                    .fill(ui.visuals().extreme_bg_color)
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical().max_height(200.0).auto_shrink([false, true]).show_rows(
                            ui,
                            18.0,
                            l.entries.len(),
                            |ui, rows| {
                                for (name, size, dir) in &l.entries[rows] {
                                    ui.horizontal(|ui| {
                                        let depth = name.matches('/').count();
                                        ui.add_space(depth as f32 * 14.0);
                                        let leaf = name.rsplit('/').next().unwrap_or(name);
                                        let text = if *dir { format!("{leaf}/") } else { leaf.to_owned() };
                                        ui.label(RichText::new(text).size(theme::TEXT_S));
                                        if !dir {
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                ui.label(RichText::new(fs::format_size(*size)).size(theme::TEXT_S).color(weak));
                                            });
                                        }
                                    });
                                }
                            },
                        );
                        if (l.entries.len() as u64) < l.files {
                            ui.label(RichText::new(trf!("…showing the first {}", l.entries.len())).size(theme::TEXT_S).color(weak));
                        }
                    });
            }
        }
        ui.add_space(theme::SP_S);
    }

    // Destination.
    ui.label(tr!("Extract to"));
    // Arrow keys and Tab drive the picker while the path box has focus;
    // take them before the text box sees them.
    let step = std::mem::take(&mut d.step);
    let mut enter_row = std::mem::take(&mut d.tab);
    if step != 0 && d.browse.is_none() {
        d.browse = Some(Browser::new());
    }
    let (field, browse_btn) = ui
        .horizontal(|ui| {
            let b = ui.button(if d.browse.is_some() { tr!("Hide folders") } else { tr!("Browse\u{2026}") });
            let f = ui.add(
                egui::TextEdit::singleline(&mut d.dest)
                    .id_salt("extract-dest")
                    .desired_width(f32::INFINITY)
                    .hint_text(tr!("Type a folder, or click to pick one")),
            );
            (f, b)
        })
        .inner;
    d.field_focused = field.has_focus();
    if d.focus {
        field.request_focus();
        d.focus = false;
    }
    if field.clicked() && d.browse.is_none() {
        d.browse = Some(Browser::new());
    }
    if browse_btn.clicked() {
        d.browse = if d.browse.is_some() { None } else { Some(Browser::new()) };
        d.focus = true;
    }
    let mut picked: Option<PathBuf> = None;
    let mut close_browser = false;
    if let Some(b) = d.browse.as_mut() {
        b.sync(&d.dest);
        let n = b.folders.len();
        if step != 0 && n > 0 {
            let c = match b.cursor {
                None if step > 0 => 0,
                None => n - 1,
                Some(c) => (c as i32 + step).rem_euclid(n as i32) as usize,
            };
            b.cursor = Some(c);
            b.scroll_to = true;
        }
        if enter_row {
            // Tab: into the highlighted folder, or the only match.
            let k = b.cursor.or((n == 1).then_some(0));
            match k {
                Some(k) => picked = Some(b.folders[k].1.clone()),
                None => enter_row = false,
            }
        }
        egui::Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let up = b.dir.parent().map(Path::to_path_buf).or_else(|| (!fs::is_root(&b.dir)).then(fs::root));
                    if ui.add_enabled(up.is_some(), egui::Button::new(tr!("Up one level"))).on_hover_text(tr!("Parent folder")).clicked() {
                        picked = up;
                    }
                    ui.label(RichText::new(fs::display_name(&b.dir)).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if super::mini_button(ui, tr!("Close")).clicked() {
                            close_browser = true;
                        }
                    });
                });
                ui.separator();
                if let Some(e) = &b.error {
                    ui.label(RichText::new(e).color(ui.visuals().warn_fg_color));
                } else if b.folders.is_empty() {
                    ui.label(RichText::new(tr!("No folders here. Extract creates the folder you type.")).size(theme::TEXT_S).color(weak));
                }
                egui::ScrollArea::vertical().max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
                    for (k, (name, path)) in b.folders.iter().enumerate() {
                        let on = b.cursor == Some(k);
                        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), egui::Sense::click());
                        let v = ui.visuals();
                        let bg = if on {
                            v.selection.bg_fill
                        } else if r.hovered() {
                            v.widgets.hovered.weak_bg_fill
                        } else {
                            egui::Color32::TRANSPARENT
                        };
                        let text_color = if on { v.selection.stroke.color } else { v.text_color() };
                        ui.painter().rect_filled(rect, 4.0, bg);
                        let g = egui::Rect::from_center_size(egui::pos2(rect.left() + 14.0, rect.center().y), vec2(15.0, 15.0));
                        theme::paint_folder(ui.painter(), g, theme::folder_color(None), None, false);
                        ui.painter().text(
                            egui::pos2(rect.left() + 30.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            name,
                            egui::FontId::proportional(theme::TEXT_M),
                            text_color,
                        );
                        if on && b.scroll_to {
                            r.scroll_to_me(None);
                        }
                        if r.clicked() {
                            picked = Some(path.clone());
                        }
                    }
                });
                b.scroll_to = false;
                ui.label(
                    RichText::new(tr!("Click a folder to open it \u{b7} Up/Down arrows choose, Tab opens \u{b7} Enter extracts"))
                        .size(theme::TEXT_S)
                        .color(weak),
                );
            });
    }
    if close_browser {
        d.browse = None;
        d.focus = true;
    }
    if let Some(p) = picked {
        d.dest = dir_text(&p);
        d.focus = true;
        if let Some(b) = d.browse.as_mut() {
            b.for_text = "\u{0}".to_owned();
        }
    }
    if d.browse.is_none() {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (label, p) in &d.places {
            let on = Path::new(d.dest.trim()) == p.as_path();
            if ui.selectable_label(on, label).on_hover_text(p.display().to_string()).clicked() {
                d.dest = p.display().to_string();
                // Back to the path box, so Enter extracts.
                d.focus = true;
            }
        }
    });
    }
    ui.add_space(theme::SP_XS);
    let label = if one {
        trf!("Put it in a new folder \u{201c}{stem}\u{201d}")
    } else {
        tr!("Put each archive in a new folder named after it").to_owned()
    };
    ui.checkbox(&mut d.new_folder, label);
    if d.new_folder && single_folder {
        ui.label(
            RichText::new(trf!("The archive already holds one folder \u{201c}{stem}\u{201d}: it won't be nested twice."))
                .size(theme::TEXT_S)
                .color(weak),
        );
    }
    ui.checkbox(&mut d.open_after, tr!("Show the extracted files when done"));

    let dest = resolve(d.dest.trim());
    let problem = match &dest {
        None => Some(tr!("Type a full folder path").to_owned()),
        Some(p) if p.exists() && !p.is_dir() => Some(tr!("That is a file, not a folder").to_owned()),
        _ => None,
    };
    let hint = match (&dest, &problem) {
        (_, Some(e)) => RichText::new(e.clone()).color(ui.visuals().warn_fg_color),
        (Some(p), None) => {
            let target = if d.new_folder && one { p.join(&stem) } else { p.clone() };
            let mut t = trf!("Goes to {}", target.display());
            if !p.exists() {
                t.push_str(tr!(" (the folder will be created)"));
            }
            RichText::new(t).color(weak)
        }
        _ => RichText::new(""),
    };
    ui.add(egui::Label::new(hint.size(theme::TEXT_S)).wrap());

    ui.add_space(theme::SP_S);
    let mut ok = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    if ok && let Some(b) = d.browse.as_mut() && let Some(k) = b.cursor && k < b.folders.len() {
        ok = false;
        d.dest = dir_text(&b.folders[k].1);
        b.for_text = "\u{0}".to_owned();
        d.focus = true;
    }
    let _ = enter_row;
    let mut cancel = ui.input(|i| i.key_pressed(Key::Escape));
    if cancel && d.browse.is_some() {
        cancel = false;
        d.browse = None;
        d.focus = true;
    }
    ui.horizontal(|ui| {
        ok |= ui.add_enabled(problem.is_none(), primary_button(ui, tr!("Extract"))).clicked();
        cancel |= ui.button(tr!("Cancel")).clicked();
        ui.label(RichText::new(tr!("Enter extracts · Esc cancels")).size(theme::TEXT_S).color(weak));
    });
    if !field.has_focus() && !field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !ui.ctx().memory(|m| m.focused().is_some()) {
        ok = true;
    }
    if cancel {
        *close = true;
        return None;
    }
    let dest = dest.filter(|_| ok && problem.is_none())?;
    *close = true;
    let ops = d
        .archives
        .iter()
        .map(|a| Op::Extract {
            archive: a.clone(),
            parent: dest.clone(),
            here: !d.new_folder,
        })
        .collect();
    Some((ops, d.open_after.then_some(dest)))
}

/// A typed folder path: "~" is the home folder; it must be absolute.
fn resolve(s: &str) -> Option<PathBuf> {
    let p = match s.strip_prefix('~') {
        Some(rest) => super::home_dir()?.join(rest.trim_start_matches(['/', '\\'])),
        None => fs::typed_path(s),
    };
    p.is_absolute().then_some(p)
}
