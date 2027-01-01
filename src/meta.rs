//! Photo and audio details for the info panel: picture size and camera
//! settings (EXIF), song tags and length. Read in the background and cached.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::SystemTime;

pub type Fields = Vec<(&'static str, String)>;

pub struct Meta {
    cache: HashMap<PathBuf, (Option<SystemTime>, Option<Fields>)>,
    tx: Sender<(PathBuf, Option<SystemTime>, Fields)>,
    rx: Receiver<(PathBuf, Option<SystemTime>, Fields)>,
}

impl Meta {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self { cache: HashMap::new(), tx, rx }
    }

    /// The details of a file, or None while they are being read.
    pub fn get(&mut self, ctx: &egui::Context, path: &Path, modified: Option<SystemTime>) -> Option<&Fields> {
        while let Ok((p, m, f)) = self.rx.try_recv() {
            self.cache.insert(p, (m, Some(f)));
        }
        if !self.cache.get(path).is_some_and(|(m, _)| *m == modified) {
            if self.cache.len() > 500 {
                self.cache.clear();
            }
            self.cache.insert(path.to_path_buf(), (modified, None));
            let (tx, ctx, p) = (self.tx.clone(), ctx.clone(), path.to_path_buf());
            std::thread::spawn(move || {
                let f = read(&p);
                let _ = tx.send((p, modified, f));
                ctx.request_repaint();
            });
        }
        self.cache.get(path)?.1.as_ref()
    }
}

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Whether `read` finds anything for this kind of file.
pub fn read_kind(p: &Path) -> bool {
    !matches!(kind(p), Kind::Other)
}

enum Kind {
    Image,
    Audio,
    Other,
}

fn kind(p: &Path) -> Kind {
    match ext(p).as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "tif" | "tiff" | "heic" | "heif" | "gif" | "bmp" | "avif" => Kind::Image,
        "mp3" | "flac" | "ogg" | "opus" | "m4a" | "aac" | "wav" | "aiff" | "aif" | "wv" | "ape" | "mpc" | "spx" => Kind::Audio,
        _ => Kind::Other,
    }
}

pub fn read(p: &Path) -> Fields {
    match kind(p) {
        Kind::Image => image(p),
        Kind::Audio => audio(p),
        Kind::Other => Vec::new(),
    }
}

fn image(p: &Path) -> Fields {
    let mut out = Fields::new();
    if let Ok((w, h)) = image::image_dimensions(p) {
        let mp = w as f64 * h as f64 / 1e6;
        out.push((tr!("Dimensions"), format!("{w} × {h}  ({mp:.1} MP)")));
    }
    let Ok(file) = std::fs::File::open(p) else { return out };
    let mut r = std::io::BufReader::new(file);
    let Ok(ex) = exif::Reader::new().read_from_container(&mut r) else { return out };
    let raw = |t: exif::Tag| {
        ex.get_field(t, exif::In::PRIMARY).map(|f| f.display_value().to_string().trim_matches('"').trim().to_owned())
    };
    if let Some(d) = raw(exif::Tag::DateTimeOriginal).or_else(|| raw(exif::Tag::DateTime)) {
        out.push((tr!("Taken"), d));
    }
    let make = raw(exif::Tag::Make).unwrap_or_default();
    let model = raw(exif::Tag::Model).unwrap_or_default();
    let camera = if model.to_lowercase().starts_with(&make.to_lowercase()) || make.is_empty() {
        model
    } else {
        format!("{make} {model}")
    };
    if !camera.is_empty() {
        out.push((tr!("Camera"), camera));
    }
    if let Some(l) = raw(exif::Tag::LensModel) {
        out.push((tr!("Lens"), l));
    }
    let num = |t: exif::Tag| -> Option<f64> {
        let f = ex.get_field(t, exif::In::PRIMARY)?;
        match &f.value {
            exif::Value::Rational(v) => v.first().map(|r| r.to_f64()),
            exif::Value::SRational(v) => v.first().map(|r| r.to_f64()),
            exif::Value::Short(v) => v.first().map(|&x| x as f64),
            exif::Value::Long(v) => v.first().map(|&x| x as f64),
            _ => None,
        }
        .filter(|x| x.is_finite() && *x > 0.0)
    };
    let mut shot = Vec::new();
    if let Some(v) = num(exif::Tag::FNumber) {
        shot.push(format!("f/{v:.1}"));
    }
    if let Some(v) = num(exif::Tag::ExposureTime) {
        shot.push(if v < 1.0 { format!("1/{:.0} s", 1.0 / v) } else { format!("{v:.1} s") });
    }
    if let Some(v) = num(exif::Tag::PhotographicSensitivity) {
        shot.push(format!("ISO {v:.0}"));
    }
    if !shot.is_empty() {
        out.push((tr!("Exposure"), shot.join("  ·  ")));
    }
    if let Some(v) = num(exif::Tag::FocalLength) {
        out.push((tr!("Focal length"), format!("{v:.0} mm")));
    }
    if let Some(v) = raw(exif::Tag::Flash) {
        out.push((tr!("Flash"), v));
    }
    if let (Some(lat), Some(lon)) = (gps(&ex, exif::Tag::GPSLatitude, exif::Tag::GPSLatitudeRef), gps(&ex, exif::Tag::GPSLongitude, exif::Tag::GPSLongitudeRef)) {
        out.push((tr!("Location"), format!("{lat:.5}, {lon:.5}")));
    }
    out
}

/// When and with which camera a picture was taken, as its EXIF has it. For
/// kinds of files that `photos::shot` doesn't know, such as HEIC.
pub fn taken(p: &Path) -> Option<(String, String)> {
    if !matches!(kind(p), Kind::Image) && ext(p) != "hif" {
        return None;
    }
    let mut r = std::io::BufReader::new(std::fs::File::open(p).ok()?);
    let ex = exif::Reader::new().read_from_container(&mut r).ok()?;
    let text = |t| ex.get_field(t, exif::In::PRIMARY).map(|f| f.display_value().to_string().trim_matches('"').trim().to_owned()).unwrap_or_default();
    Some((text(exif::Tag::DateTimeOriginal), text(exif::Tag::Model)))
}

/// A GPS coordinate in decimal degrees.
fn gps(ex: &exif::Exif, tag: exif::Tag, rtag: exif::Tag) -> Option<f64> {
    let f = ex.get_field(tag, exif::In::PRIMARY)?;
    let exif::Value::Rational(v) = &f.value else { return None };
    if v.len() < 3 {
        return None;
    }
    let deg = v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0;
    let r = ex.get_field(rtag, exif::In::PRIMARY).map(|f| f.display_value().to_string()).unwrap_or_default();
    Some(if r.contains('S') || r.contains('W') { -deg } else { deg })
}

fn audio(p: &Path) -> Fields {
    use lofty::prelude::*;
    let mut out = Fields::new();
    let Ok(tf) = lofty::read_from_path(p) else { return out };
    if let Some(tag) = tf.primary_tag().or_else(|| tf.first_tag()) {
        for (k, v) in [
            (tr!("Title"), tag.title()),
            (tr!("Artist"), tag.artist()),
            (tr!("Album"), tag.album()),
            (tr!("Genre"), tag.genre()),
        ] {
            if let Some(v) = v.filter(|v| !v.trim().is_empty()) {
                out.push((k, v.into_owned()));
            }
        }
        if let Some(d) = tag.date() {
            out.push((tr!("Year"), d.year.to_string()));
        }
        if let Some(t) = tag.track() {
            out.push((tr!("Track"), match tag.track_total() {
                Some(n) => trf!("{t} of {n}"),
                None => t.to_string(),
            }));
        }
    }
    let pr = tf.properties();
    let secs = pr.duration().as_secs();
    if secs > 0 {
        out.push((tr!("Length"), format!("{}:{:02}", secs / 60, secs % 60)));
    }
    let mut q = Vec::new();
    if let Some(b) = pr.audio_bitrate() {
        q.push(format!("{b} kbps"));
    }
    if let Some(r) = pr.sample_rate() {
        q.push(format!("{:.1} kHz", r as f64 / 1000.0));
    }
    if let Some(c) = pr.channels() {
        q.push(match c {
            1 => tr!("mono").to_owned(),
            2 => tr!("stereo").to_owned(),
            n => trf!("{n} channels"),
        });
    }
    if !q.is_empty() {
        out.push((tr!("Quality"), q.join("  ·  ")));
    }
    out
}
