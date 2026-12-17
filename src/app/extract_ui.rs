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
}

impl App {
    /// Open the Extract dialog for these archives.
    pub(super) fn extract_dialog(&mut self, archives: Vec<PathBuf>) {
        let archives: Vec<PathBuf> = archives
            .into_iter()
            .filter(|p| !p.is_dir() && archive::is_archive(p))
            .collect();
        let Some(first) = archives.first().cloned() else {
            self.status = Some(("Select a zip, 7z or tar archive to extract".to_owned(), true));
            return;
        };
        let parent = first.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut places = vec![("Next to the archive".to_owned(), parent.clone())];
        let mut add = |label: String, p: PathBuf| {
            if p.is_dir() && !places.iter().any(|(_, q)| *q == p) {
                places.push((label, p));
            }
        };
        let here = self.current_dir();
        add(format!("This folder ({})", fs::display_name(&here)), here);
        if self.split {
            if let Some(o) = self.other.as_ref().and_then(|o| o.columns.get(o.active)) {
                add(format!("Other pane ({})", fs::display_name(&o.dir)), o.dir.clone());
            }
        }
        for (name, p) in self.places.iter().take(6) {
            add(name.clone(), p.clone());
        }
        for p in self.pins.iter().take(8) {
            add(fs::display_name(p), p.clone());
        }
        if let Some(h) = super::home_dir() {
            add("Home".to_owned(), h);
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
        ui.heading(format!("Extract \u{201c}{}\u{201d}", fs::display_name(&d.archives[0])));
    } else {
        ui.heading(format!("Extract {} archives", d.archives.len()));
    }
    ui.add_space(theme::SP_XS);

    // Contents.
    let listing = d.listing.lock().unwrap().clone();
    let single_folder = listing
        .as_ref()
        .and_then(|l| l.as_ref().ok())
        .is_some_and(|l| l.tops.len() == 1 && l.tops[0] == stem && l.entries.iter().any(|e| e.2 || e.0.contains('/')));
    if one {
        match &listing {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Reading the contents…").color(weak));
                });
            }
            Some(Err(e)) => {
                ui.label(RichText::new(format!("Can't read this archive: {e}")).color(ui.visuals().warn_fg_color));
            }
            Some(Ok(l)) => {
                let items = if l.files == 1 { "1 file".to_owned() } else { format!("{} files", l.files) };
                ui.label(RichText::new(format!("{items}, {} unpacked", fs::format_size(l.size))).color(weak));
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
                            ui.label(RichText::new(format!("…showing the first {}", l.entries.len())).size(theme::TEXT_S).color(weak));
                        }
                    });
            }
        }
        ui.add_space(theme::SP_S);
    }

    // Destination.
    ui.label("Extract to");
    let field = ui.add(egui::TextEdit::singleline(&mut d.dest).desired_width(f32::INFINITY));
    if d.focus {
        field.request_focus();
        d.focus = false;
    }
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
    ui.add_space(theme::SP_XS);
    let label = if one {
        format!("Put it in a new folder \u{201c}{stem}\u{201d}")
    } else {
        "Put each archive in a new folder named after it".to_owned()
    };
    ui.checkbox(&mut d.new_folder, label);
    if d.new_folder && single_folder {
        ui.label(
            RichText::new(format!("The archive already holds one folder \u{201c}{stem}\u{201d}: it won't be nested twice."))
                .size(theme::TEXT_S)
                .color(weak),
        );
    }
    ui.checkbox(&mut d.open_after, "Show the extracted files when done");

    let dest = resolve(d.dest.trim());
    let problem = match &dest {
        None => Some("Type a full folder path".to_owned()),
        Some(p) if p.exists() && !p.is_dir() => Some("That is a file, not a folder".to_owned()),
        _ => None,
    };
    let hint = match (&dest, &problem) {
        (_, Some(e)) => RichText::new(e.clone()).color(ui.visuals().warn_fg_color),
        (Some(p), None) => {
            let target = if d.new_folder && one { p.join(&stem) } else { p.clone() };
            let mut t = format!("Goes to {}", target.display());
            if !p.exists() {
                t.push_str(" (the folder will be created)");
            }
            RichText::new(t).color(weak)
        }
        _ => RichText::new(""),
    };
    ui.add(egui::Label::new(hint.size(theme::TEXT_S)).wrap());

    ui.add_space(theme::SP_S);
    let mut ok = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    let mut cancel = ui.input(|i| i.key_pressed(Key::Escape));
    ui.horizontal(|ui| {
        ok |= ui.add_enabled(problem.is_none(), primary_button(ui, "Extract")).clicked();
        cancel |= ui.button("Cancel").clicked();
        ui.label(RichText::new("Enter extracts · Esc cancels").size(theme::TEXT_S).color(weak));
    });
    if !field.has_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !ui.ctx().memory(|m| m.focused().is_some()) {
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
        None => PathBuf::from(s),
    };
    p.is_absolute().then_some(p)
}
