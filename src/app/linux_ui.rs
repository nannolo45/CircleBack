//! Linux-only entries in the right-click menu: Open With (installed apps for
//! the file type, default first, like GNOME Files), Show in GNOME Files, and Set as
//! Wallpaper.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use egui::{RichText, Ui};

use super::App;
use crate::linux::{self, AppInfo};

/// Apps for the paths the menu was last opened on. The menu is redrawn every
/// frame while open, and scanning apps is not free.
static APPS: Mutex<Option<(Vec<PathBuf>, Vec<AppInfo>)>> = Mutex::new(None);

fn apps_for(paths: &[PathBuf]) -> Vec<AppInfo> {
    let mut g = APPS.lock().unwrap();
    if let Some((p, apps)) = g.as_ref() {
        if p == paths {
            return apps.clone();
        }
    }
    let apps = linux::apps_for(paths);
    *g = Some((paths.to_vec(), apps.clone()));
    apps
}

impl App {
    /// The files a menu on `path` acts on: the selection if `path` is in it.
    fn menu_targets(&mut self, path: &Path) -> Vec<PathBuf> {
        let sel = self.selection();
        if sel.iter().any(|p| p == path) {
            sel
        } else {
            vec![path.to_path_buf()]
        }
    }

    pub(super) fn linux_item_menu(&mut self, ui: &mut Ui, path: &Path, is_dir: bool) {
        if !is_dir {
            let targets = self.menu_targets(path);
            ui.menu_button(tr!("Open With"), |ui| {
                let apps = apps_for(&targets);
                if apps.is_empty() {
                    ui.label(RichText::new(tr!("No apps for this file type")).weak());
                }
                for (i, app) in apps.iter().take(16).enumerate() {
                    let label = if i == 0 {
                        trf!("{}  (default)", app.name)
                    } else {
                        app.name.clone()
                    };
                    if ui.button(label).clicked() {
                        if let Err(e) = linux::launch(app, &targets) {
                            self.status = Some((e, true));
                        }
                        ui.close();
                    }
                }
            });
        }
        if ui.button(tr!("Show in GNOME Files")).clicked() {
            let targets = self.menu_targets(path);
            if let Err(e) = linux::show_in_file_manager(&targets) {
                self.status = Some((trf!("Couldn't open Files: {e}"), true));
            }
            ui.close();
        }
        if !is_dir && linux::is_image(path) && ui.button(tr!("Set as Wallpaper")).clicked() {
            self.status = Some(match linux::set_wallpaper(path) {
                Ok(()) => (tr!("Wallpaper set").to_owned(), false),
                Err(e) => (trf!("Couldn't set wallpaper: {e}"), true),
            });
            ui.close();
        }
    }
}
