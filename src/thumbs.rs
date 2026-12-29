//! Thumbnails for images, PDFs and (on Windows) anything the shell can draw,
//! such as videos and Office files.
//!
//! Decoding happens on a few worker threads. The newest request is served
//! first, so scrolling through a big folder shows what is on screen without
//! waiting for what scrolled past. Finished thumbnails are kept as textures,
//! least recently used first out.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;

use crossbeam_channel::{Receiver, Sender, unbounded};
use egui::{ColorImage, TextureHandle, TextureOptions};

use crate::fs::Entry;
use crate::preview;

/// Sizes thumbnails are made at, in pixels. A request uses the smallest that
/// is at least as big as what is drawn.
const BUCKETS: [u32; 4] = [48, 128, 256, 512];
/// Textures kept at most.
const MAX_KEPT: usize = 600;
/// Requests waiting at most; older ones are dropped (they scrolled away).
const MAX_WAITING: usize = 400;
/// Images bigger than this are not decoded for a thumbnail.
const MAX_FILE_BYTES: u64 = 80 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Key {
    path: PathBuf,
    modified: Option<SystemTime>,
    px: u32,
}

enum Slot {
    Waiting,
    Ready(TextureHandle),
    None,
}

struct Queue {
    jobs: Mutex<Vec<Key>>,
    ready: Condvar,
}

pub struct Thumbs {
    slots: HashMap<Key, (Slot, u64)>,
    queue: Arc<Queue>,
    rx: Receiver<(Key, Option<ColorImage>)>,
    frame: u64,
}

/// What kind of thumbnail a file can have.
pub fn kind(name: &str) -> Option<Kind> {
    if preview::is_image(name) {
        Some(Kind::Image)
    } else if crate::quicklook::is_pdf(name) {
        Some(Kind::Pdf)
    } else if matches!(preview::ext_of(name).as_str(), "raf" | "nef" | "arw" | "cr2" | "dng") {
        Some(Kind::Raw)
    } else if cfg!(windows) && shell_kind(name) {
        Some(Kind::Shell)
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Image,
    Pdf,
    /// Raw photos hold a JPG made by the camera.
    Raw,
    Shell,
}

/// Files Windows usually has a thumbnail handler for.
fn shell_kind(name: &str) -> bool {
    matches!(
        preview::ext_of(name).as_str(),
        "mp4" | "mkv" | "mov" | "avi" | "wmv" | "webm" | "m4v" | "mpg" | "mpeg" | "3gp" | "heic" | "heif"
            | "avif" | "tif" | "tiff" | "svg" | "psd" | "docx" | "xlsx" | "pptx" | "cr3" | "orf" | "rw2" | "mp3" | "flac" | "m4a"
    )
}

impl Thumbs {
    pub fn new(ctx: &egui::Context) -> Self {
        let queue = Arc::new(Queue {
            jobs: Mutex::new(Vec::new()),
            ready: Condvar::new(),
        });
        let (tx, rx) = unbounded();
        let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 3);
        for k in 0..workers {
            let (queue, tx, ctx): (Arc<Queue>, Sender<_>, _) = (queue.clone(), tx.clone(), ctx.clone());
            let _ = std::thread::Builder::new().name(format!("thumbs-{k}")).spawn(move || {
                crate::shell::init_thread();
                loop {
                    let key = {
                        let mut jobs = queue.jobs.lock().unwrap();
                        loop {
                            if let Some(k) = jobs.pop() {
                                break k;
                            }
                            jobs = queue.ready.wait(jobs).unwrap();
                        }
                    };
                    let img = make(&key.path, key.px);
                    if tx.send((key, img)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
        }
        Self {
            slots: HashMap::new(),
            queue,
            rx,
            frame: 0,
        }
    }

    /// Upload finished thumbnails and drop old ones. Call once per frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        while let Ok((key, img)) = self.rx.try_recv() {
            let slot = match img {
                Some(img) => Slot::Ready(ctx.load_texture(
                    format!("thumb:{}:{}", key.path.display(), key.px),
                    img,
                    TextureOptions::LINEAR,
                )),
                None => Slot::None,
            };
            let used = self.slots.get(&key).map(|s| s.1).unwrap_or(self.frame);
            self.slots.insert(key, (slot, used));
        }
        let kept = self.slots.values().filter(|s| matches!(s.0, Slot::Ready(_))).count();
        if kept > MAX_KEPT {
            let mut ages: Vec<(u64, Key)> = self
                .slots
                .iter()
                .filter(|(_, s)| matches!(s.0, Slot::Ready(_)))
                .map(|(k, s)| (s.1, k.clone()))
                .collect();
            ages.sort_by_key(|a| a.0);
            for (_, k) in ages.into_iter().take(kept - MAX_KEPT) {
                self.slots.remove(&k);
            }
        }
    }

    /// The thumbnail for an entry drawn `px` physical pixels wide, if it is
    /// ready; otherwise it is queued and a smaller ready one (or None) is
    /// returned. Returns the texture and its size in pixels.
    pub fn get(&mut self, e: &Entry, px: f32) -> Option<(egui::TextureId, egui::Vec2)> {
        if e.is_dir || kind(&e.name).is_none() {
            return None;
        }
        if kind(&e.name) == Some(Kind::Image) && e.size > MAX_FILE_BYTES {
            return None;
        }
        let want = BUCKETS.iter().copied().find(|b| *b as f32 >= px).unwrap_or(512);
        let key = Key {
            path: e.path.clone(),
            modified: e.modified,
            px: want,
        };
        let frame = self.frame;
        match self.slots.get_mut(&key) {
            Some((Slot::Ready(t), used)) => {
                *used = frame;
                return Some((t.id(), t.resolution_vec2()));
            }
            Some((Slot::None, _)) => return None,
            Some((Slot::Waiting, used)) => {
                *used = frame;
            }
            None => {
                self.slots.insert(key.clone(), (Slot::Waiting, frame));
                let mut jobs = self.queue.jobs.lock().unwrap();
                jobs.push(key.clone());
                if jobs.len() > MAX_WAITING {
                    let extra = jobs.len() - MAX_WAITING;
                    for k in jobs.drain(..extra) {
                        // Forget it, so it is asked for again if it comes back.
                        self.slots.remove(&k);
                    }
                }
                self.queue.ready.notify_one();
            }
        }
        // Meanwhile, any other size that is ready.
        BUCKETS.iter().rev().find_map(|b| {
            let k = Key { px: *b, ..key.clone() };
            match self.slots.get_mut(&k) {
                Some((Slot::Ready(t), used)) => {
                    *used = frame;
                    Some((t.id(), t.resolution_vec2()))
                }
                _ => None,
            }
        })
    }
}

/// Make one thumbnail, at most `px` pixels on its longer side.
fn make(path: &Path, px: u32) -> Option<ColorImage> {
    let name = path.file_name()?.to_string_lossy().to_string();
    match kind(&name)? {
        Kind::Image => image_thumb(path, px),
        Kind::Pdf => {
            // Render about the right width; pages are taller than wide.
            let img = crate::quicklook::pdf_thumbnail(path, px as f32 * 0.75)?;
            Some(img)
        }
        Kind::Shell => shell_thumb(path, px),
        // Windows can draw them too, and keeps what it drew.
        Kind::Raw => shell_thumb(path, px).or_else(|| shrunk(image::ImageReader::new(std::io::Cursor::new(crate::photos::picture_in(path)?)), px)),
    }
}

fn shell_thumb(path: &Path, px: u32) -> Option<ColorImage> {
    crate::shell::thumbnail(path, px).map(|i| ColorImage::from_rgba_unmultiplied([i.width, i.height], &i.rgba))
}

fn image_thumb(path: &Path, px: u32) -> Option<ColorImage> {
    shrunk(image::ImageReader::open(path).ok()?, px)
}

fn shrunk(r: image::ImageReader<impl std::io::BufRead + std::io::Seek>, px: u32) -> Option<ColorImage> {
    use image::ImageDecoder;
    let mut decoder = r.with_guessed_format().ok()?.into_decoder().ok()?;
    let orientation = decoder.orientation().ok();
    let mut img = image::DynamicImage::from_decoder(decoder).ok()?;
    if img.width() > px || img.height() > px {
        img = img.thumbnail(px, px);
    }
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let rgba = img.to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}

/// Fit an image of `size` into `rect`, keeping its shape, centred.
pub fn fit(rect: egui::Rect, size: egui::Vec2) -> egui::Rect {
    if size.x <= 0.0 || size.y <= 0.0 {
        return rect;
    }
    let s = (rect.width() / size.x).min(rect.height() / size.y);
    egui::Rect::from_center_size(rect.center(), size * s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_photos_show_the_picture_of_the_camera() {
        use crate::photos::tests::{jpg, picture, raf};
        let p = std::env::temp_dir().join(format!("cb-thumb-{}.raf", std::process::id()));
        std::fs::write(&p, raf(&jpg(&picture(1200, 800), 90, "2026:01:02 03:04:05", "x"), 1000)).unwrap();
        let t = make(&p, 128).unwrap();
        std::fs::remove_file(&p).unwrap();
        assert!(t.width() == 128 && (84..=86).contains(&t.height()));
    }

    #[test]
    fn makes_image_thumbnails() {
        let dir = std::env::temp_dir().join(format!("cb-thumbs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("big.png");
        image::RgbaImage::from_pixel(800, 400, image::Rgba([200, 30, 30, 255])).save(&p).unwrap();
        let t = make(&p, 128).expect("thumbnail");
        assert_eq!(t.size(), [128, 64]);
        let small = dir.join("small.png");
        image::RgbaImage::from_pixel(20, 10, image::Rgba([0, 0, 0, 255])).save(&small).unwrap();
        assert_eq!(make(&small, 128).unwrap().size(), [20, 10]);
        assert!(kind("notes.txt").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
