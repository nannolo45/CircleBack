//! Full-screen preview (Space), like Quick Look: images, PDFs and text.
//!
//! Everything heavy (reading, PDF rendering) happens on a worker thread; PDF
//! pages arrive one by one, so the first page shows quickly.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::{Receiver, unbounded};
use egui::{Color32, ColorImage, RichText, TextureHandle, TextureOptions, Ui};

use crate::fs::{self, Entry};
use crate::preview;

/// Pages rendered for a PDF; past this the file should be opened.
const MAX_PDF_PAGES: usize = 40;
/// Width PDF pages are rendered at, in pixels.
const PDF_WIDTH: f32 = 1100.0;
const TEXT_LIMIT: usize = 1024 * 1024;

enum Msg {
    Page(usize, ColorImage),
    Pages(usize),
    Text(Option<String>),
    Failed(String),
}

enum Body {
    Image(String),
    Pdf {
        pages: Vec<TextureHandle>,
        total: Option<usize>,
    },
    Text(Option<String>),
    Folder,
    Other,
    Failed(String),
}

pub struct QuickLook {
    pub entry: Entry,
    body: Body,
    rx: Option<Receiver<Msg>>,
    cancel: Arc<AtomicBool>,
    zoom: f32,
}

pub fn is_pdf(name: &str) -> bool {
    preview::ext_of(name) == "pdf"
}

impl QuickLook {
    pub fn new(ctx: &egui::Context, e: &Entry) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut rx = None;
        let body = if e.is_dir {
            Body::Folder
        } else if preview::is_image(&e.name) {
            Body::Image(preview::file_uri(&e.path))
        } else if is_pdf(&e.name) {
            let (tx, r) = unbounded();
            let (path, ctx, cancel) = (e.path.clone(), ctx.clone(), cancel.clone());
            std::thread::spawn(move || {
                render_pdf(&path, MAX_PDF_PAGES, PDF_WIDTH, &cancel, |m| {
                    let ok = tx.send(m).is_ok();
                    ctx.request_repaint();
                    ok
                });
            });
            rx = Some(r);
            Body::Pdf {
                pages: Vec::new(),
                total: None,
            }
        } else if !preview::is_known_binary(&e.name) && e.size > 0 {
            let (tx, r) = unbounded();
            let (path, ctx) = (e.path.clone(), ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(Msg::Text(preview::read_text(&path, TEXT_LIMIT)));
                ctx.request_repaint();
            });
            rx = Some(r);
            Body::Text(None)
        } else {
            Body::Other
        };
        Self {
            entry: e.clone(),
            body,
            rx,
            cancel,
            zoom: 1.0,
        }
    }

    pub fn path(&self) -> &Path {
        &self.entry.path
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.rx else { return };
        while let Ok(m) = rx.try_recv() {
            match (m, &mut self.body) {
                (Msg::Page(k, img), Body::Pdf { pages, .. }) => {
                    let name = format!("ql-pdf-{}-{k}", self.entry.path.display());
                    pages.push(ctx.load_texture(name, img, TextureOptions::LINEAR));
                }
                (Msg::Pages(n), Body::Pdf { total, .. }) => *total = Some(n),
                (Msg::Text(t), Body::Text(slot)) => {
                    *slot = Some(t.unwrap_or_else(|| tr!("This file does not look like text.").to_owned()));
                }
                (Msg::Failed(err), _) => self.body = Body::Failed(err),
                _ => {}
            }
        }
    }

    /// Draws the preview over the whole window. Returns true when the user
    /// clicked outside it (which closes it).
    pub fn show(&mut self, ctx: &egui::Context, pal: &crate::theme::Palette, hint: &str) -> bool {
        self.poll(ctx);
        let screen = ctx.content_rect();
        let mut close = false;
        egui::Area::new(egui::Id::unique("quick_look"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let bg = ui.interact(screen, egui::Id::unique("ql_backdrop"), egui::Sense::click());
                ui.painter()
                    .rect_filled(screen, 0.0, Color32::from_black_alpha(170));
                if bg.clicked() {
                    close = true;
                }
                let card = screen.shrink2(egui::vec2(
                    (screen.width() * 0.06).max(24.0),
                    (screen.height() * 0.05).max(20.0),
                ));
                ui.painter().rect_filled(card, 10.0, pal.bg);
                ui.painter().rect_stroke(
                    card,
                    10.0,
                    egui::Stroke::new(1.0, pal.border),
                    egui::StrokeKind::Inside,
                );
                // Swallow clicks on the card so they don't close it.
                ui.interact(card, egui::Id::unique("ql_card"), egui::Sense::click());
                let mut cui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(card.shrink(14.0))
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                cui.set_clip_rect(card.shrink(2.0));
                self.header(&mut cui, pal, hint);
                cui.add_space(6.0);
                self.content(&mut cui, pal);
            });
        close
    }

    fn header(&mut self, ui: &mut Ui, pal: &crate::theme::Palette, hint: &str) {
        let e = &self.entry;
        ui.horizontal(|ui| {
            ui.label(RichText::new(&e.name).size(15.0).strong().color(pal.text));
            let mut meta = Vec::new();
            if !e.is_dir {
                meta.push(fs::format_size(e.size));
            }
            if let Body::Pdf { total: Some(n), .. } = &self.body {
                meta.push(if *n == 1 { tr!("1 page").to_owned() } else { trf!("{n} pages") });
            }
            let t = fs::format_time(e.modified);
            if !t.is_empty() {
                meta.push(t);
            }
            ui.label(RichText::new(meta.join("  ·  ")).color(pal.muted));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(hint).small().color(pal.muted));
                if matches!(self.body, Body::Pdf { .. } | Body::Image(_)) {
                    if crate::app::mini_button(ui, "+").on_hover_text(tr!("Zoom in (Ctrl+wheel)")).clicked() {
                        self.zoom = (self.zoom * 1.25).min(5.0);
                    }
                    if crate::app::mini_button(ui, "-").on_hover_text(tr!("Zoom out")).clicked() {
                        self.zoom = (self.zoom / 1.25).max(0.2);
                    }
                }
            });
        });
        ui.separator();
    }

    fn content(&mut self, ui: &mut Ui, pal: &crate::theme::Palette) {
        let (zoom_delta, _) = ui.input(|i| (i.zoom_delta(), ()));
        if zoom_delta != 1.0 && matches!(self.body, Body::Pdf { .. } | Body::Image(_)) {
            self.zoom = (self.zoom * zoom_delta).clamp(0.2, 5.0);
        }
        let zoom = self.zoom;
        match &self.body {
            Body::Image(uri) => {
                let avail = ui.available_size();
                egui::ScrollArea::both()
                    .id_salt("ql_image")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add(
                                egui::Image::new(uri.clone())
                                    .max_width(avail.x * zoom)
                                    .max_height(avail.y * zoom)
                                    .fit_to_exact_size(avail * zoom)
                                    .maintain_aspect_ratio(true)
                                    .show_loading_spinner(true),
                            );
                        });
                    });
            }
            Body::Pdf { pages, total } => {
                let w = (ui.available_width() * 0.92 * zoom).min(ui.available_width() * 4.0);
                let page_w = if zoom <= 1.0 { w.min(900.0 * zoom.max(0.2) / 1.0) } else { w };
                egui::ScrollArea::both()
                    .id_salt("ql_pdf")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            for tex in pages {
                                let s = tex.resolution_vec2();
                                let size = egui::vec2(page_w, page_w * s.y / s.x);
                                ui.add(egui::Image::new((tex.id(), size)).corner_radius(2.0));
                                ui.add_space(10.0);
                            }
                            let shown = pages.len();
                            match total {
                                None => {
                                    ui.add_space(20.0);
                                    ui.spinner();
                                }
                                Some(n) if shown < (*n).min(MAX_PDF_PAGES) => {
                                    ui.spinner();
                                }
                                Some(n) if *n > shown => {
                                    ui.label(
                                        RichText::new(trf!(
                                            "Showing the first {shown} of {n} pages. Press Enter to open the file."
                                        ))
                                        .color(pal.muted),
                                    );
                                }
                                _ => {}
                            }
                        });
                    });
            }
            Body::Text(None) => {
                ui.spinner();
            }
            Body::Text(Some(t)) => {
                egui::ScrollArea::both()
                    .id_salt("ql_text")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(t.as_str())
                                    .monospace()
                                    .size(13.0 * zoom)
                                    .color(pal.text),
                            )
                            .extend(),
                        );
                    });
            }
            Body::Folder | Body::Other | Body::Failed(_) => {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.25);
                    let (r, _) = ui.allocate_exact_size(egui::vec2(120.0, 120.0), egui::Sense::hover());
                    if matches!(self.body, Body::Folder) {
                        crate::theme::paint_folder(
                            ui.painter(),
                            r,
                            crate::theme::folder_color(None),
                            None,
                            false,
                        );
                    } else {
                        crate::app::paint_file_icon(ui.painter(), r, &self.entry.name);
                    }
                    ui.add_space(12.0);
                    let msg = match &self.body {
                        Body::Folder => tr!("Folder. Press Enter to open it.").to_owned(),
                        Body::Failed(e) => trf!("Could not preview this file: {e}"),
                        _ => tr!("No preview for this kind of file. Press Enter to open it.").to_owned(),
                    };
                    ui.label(RichText::new(msg).color(pal.muted));
                });
            }
        }
    }
}

impl Drop for QuickLook {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Render up to `max` pages of a PDF at `width` pixels, sending each as it is
/// done. `send` returns false to stop.
fn render_pdf(
    path: &PathBuf,
    max: usize,
    width: f32,
    cancel: &AtomicBool,
    send: impl Fn(Msg) -> bool,
) {
    use hayro::hayro_interpret::InterpreterSettings;
    use hayro::hayro_syntax::Pdf;
    use hayro::vello_cpu::color::palette::css::WHITE;
    use hayro::{PixmapSettings, RenderCache, RenderSettings, render};

    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            send(Msg::Failed(e.to_string()));
            return;
        }
    };
    let pdf = match Pdf::new(data) {
        Ok(p) => p,
        Err(e) => {
            send(Msg::Failed(format!("{e:?}")));
            return;
        }
    };
    let pages = pdf.pages();
    if !send(Msg::Pages(pages.len())) {
        return;
    }
    let cache = RenderCache::new();
    let settings = InterpreterSettings::default();
    for (k, page) in pages.iter().enumerate().take(max) {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let (w, _) = page.render_dimensions();
        let scale = (width / w.max(1.0)).clamp(0.1, 4.0);
        // A broken page must not take the whole app down.
        let pix = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render(
                page,
                &cache,
                &settings,
                &RenderSettings::default(),
                &PixmapSettings {
                    x_scale: scale,
                    y_scale: scale,
                    bg_color: WHITE,
                },
            )
        }));
        let Ok(pix) = pix else {
            send(Msg::Failed(trf!("page {} could not be drawn", k + 1)));
            return;
        };
        let size = [pix.width() as usize, pix.height() as usize];
        let img = ColorImage::from_rgba_premultiplied(size, pix.data_as_u8_slice());
        if !send(Msg::Page(k, img)) {
            return;
        }
    }
}

/// First page of a PDF as an image, for the preview pane.
pub fn pdf_thumbnail(path: &Path, width: f32) -> Option<ColorImage> {
    let cancel = AtomicBool::new(false);
    let out = std::cell::RefCell::new(None);
    render_pdf(&path.to_path_buf(), 1, width, &cancel, |m| {
        if let Msg::Page(_, img) = m {
            *out.borrow_mut() = Some(img);
        }
        true
    });
    out.into_inner()
}
