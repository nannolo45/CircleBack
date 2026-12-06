//! Preview pane for the selected file: images and text, loaded off the UI thread.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crossbeam_channel::{Receiver, bounded};
use egui::{RichText, Ui};

use crate::fs::{self, Entry};

const TEXT_BYTES: usize = 64 * 1024;
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

enum TextState {
    Loading(Receiver<Option<String>>),
    Ready(Option<String>),
}

#[derive(Default)]
pub struct Preview {
    /// The file currently previewed, keyed with its mtime so edits show up.
    key: Option<(PathBuf, Option<SystemTime>)>,
    text: Option<TextState>,
    image_uri: Option<String>,
}

pub fn is_image(name: &str) -> bool {
    let ext = ext_of(name);
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico"
    )
}

fn ext_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Extensions we never try to show as text, to save a pointless read.
fn is_known_binary(name: &str) -> bool {
    matches!(
        ext_of(name).as_str(),
        "exe"
            | "dll"
            | "msi"
            | "zip"
            | "7z"
            | "rar"
            | "gz"
            | "xz"
            | "bz2"
            | "tar"
            | "iso"
            | "mp3"
            | "mp4"
            | "mkv"
            | "avi"
            | "mov"
            | "wav"
            | "flac"
            | "pdf"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "psd"
            | "bin"
            | "dat"
            | "db"
            | "sqlite"
            | "lnk"
    )
}

/// Reads the start of a file and returns it as text, or None if it looks binary.
pub fn read_text_prefix(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; TEXT_BYTES];
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => return None,
        }
    }
    buf.truncate(n);
    if buf.contains(&0) {
        return None;
    }
    // Cut a possibly split UTF-8 sequence at the end.
    let text = match std::str::from_utf8(&buf) {
        Ok(t) => t.to_owned(),
        Err(e) if e.error_len().is_none() => {
            String::from_utf8_lossy(&buf[..e.valid_up_to()]).into_owned()
        }
        Err(_) => return None,
    };
    Some(text)
}

impl Preview {
    fn reset(&mut self, ctx: &egui::Context, e: &Entry) {
        if let Some(uri) = self.image_uri.take() {
            ctx.forget_image(&uri);
        }
        self.text = None;
        self.key = Some((e.path.clone(), e.modified));
        if is_image(&e.name) {
            if e.size <= MAX_IMAGE_BYTES {
                self.image_uri = Some(format!("file://{}", e.path.display()));
            }
        } else if !is_known_binary(&e.name) && e.size > 0 {
            let (tx, rx) = bounded(1);
            let path = e.path.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(read_text_prefix(&path));
                ctx.request_repaint();
            });
            self.text = Some(TextState::Loading(rx));
        }
    }

    pub fn show(&mut self, ui: &mut Ui, e: &Entry) {
        if self.key.as_ref() != Some(&(e.path.clone(), e.modified)) {
            self.reset(ui.ctx(), e);
        }
        if let Some(TextState::Loading(rx)) = &self.text {
            if let Ok(t) = rx.try_recv() {
                self.text = Some(TextState::Ready(t));
            }
        }

        let has_text = matches!(&self.text, Some(TextState::Ready(Some(_))));
        if let Some(uri) = &self.image_uri {
            ui.add_space(8.0);
            ui.add(
                egui::Image::new(uri.clone())
                    .max_width(ui.available_width())
                    .max_height(ui.available_height() * 0.6)
                    .maintain_aspect_ratio(true)
                    .corner_radius(4.0)
                    .show_loading_spinner(true),
            );
        } else if !has_text {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                let (r, _) = ui.allocate_exact_size(egui::vec2(72.0, 72.0), egui::Sense::hover());
                crate::app::paint_file_icon(ui.painter(), r, &e.name);
            });
        }
        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            ui.add(egui::Label::new(RichText::new(&e.name).strong().size(15.0)).wrap());
        });
        ui.add_space(8.0);
        egui::Grid::new("preview_grid")
            .num_columns(2)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                ui.label(RichText::new("Kind").weak());
                ui.label(fs::kind_label(e));
                ui.end_row();
                ui.label(RichText::new("Size").weak());
                ui.label(format!("{} ({} bytes)", fs::format_size(e.size), e.size));
                ui.end_row();
                ui.label(RichText::new("Modified").weak());
                ui.label(fs::format_time(e.modified));
                ui.end_row();
            });

        match &self.text {
            Some(TextState::Loading(_)) => {
                ui.add_space(8.0);
                ui.spinner();
            }
            Some(TextState::Ready(Some(text))) => {
                ui.add_space(8.0);
                egui::Frame::new()
                    .fill(ui.visuals().extreme_bg_color)
                    .corner_radius(4.0)
                    .inner_margin(6.0)
                    .show(ui, |ui| {
                        egui::ScrollArea::both()
                            .id_salt("preview_text")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(text.as_str()).monospace().size(11.5),
                                    )
                                    .extend(),
                                );
                            });
                    });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_detection() {
        let dir = std::env::temp_dir().join(format!("cb-prev-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "héllo\nworld").unwrap();
        std::fs::write(dir.join("b.bin"), [1u8, 0, 2, 3]).unwrap();
        assert_eq!(
            read_text_prefix(&dir.join("a.txt")).unwrap(),
            "héllo\nworld"
        );
        assert!(read_text_prefix(&dir.join("b.bin")).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(is_image("Photo.JPG"));
        assert!(!is_image("notes.md"));
    }
}
