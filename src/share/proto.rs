//! Messages of the LocalSend protocol (v2.2) and the names of received files.
//!
//! <https://github.com/localsend/protocol>. CircleBack adds optional
//! `circleback` fields, which LocalSend ignores: two CircleBacks can resume a
//! broken transfer, keep empty folders and pair with a six-digit code.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

pub const VERSION: &str = "2.2";
/// Version of the CircleBack additions.
pub const EXT: u32 = 1;

/// Who a device is: announced, registered, and sent along with every offer.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Info {
    pub alias: String,
    pub version: String,
    pub device_model: Option<String>,
    pub device_type: Option<String>,
    pub fingerprint: String,
    pub port: u16,
    pub protocol: String,
    pub download: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub announce: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub circleback: Option<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FileInfo {
    pub id: String,
    pub file_name: String,
    pub size: u64,
    #[serde(default)]
    pub file_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// The text itself, when a message is sent instead of a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Times>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Times {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Default)]
pub struct Offer {
    pub info: Info,
    pub files: HashMap<String, FileInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub circleback: Option<OfferExt>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct OfferExt {
    /// Empty folders.
    pub dirs: Vec<String>,
    /// The same for every try of one transfer, so sending the same files
    /// twice at once isn't mistaken for a new try.
    pub transfer: String,
}

#[derive(Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Accepted {
    pub session_id: String,
    pub files: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub circleback: Option<AcceptedExt>,
}

#[derive(Serialize, Deserialize, Debug, Default)]
#[serde(default)]
pub struct AcceptedExt {
    /// Bytes of each file that arrived in an earlier, broken attempt.
    pub offsets: HashMap<String, u64>,
}

/// The messages of pairing; see `share::pair_code`.
#[derive(Serialize, Deserialize, Debug, Default)]
#[serde(default)]
pub struct PairMsg {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub info: Option<Info>,
    pub commit: String,
    pub nonce: String,
    pub ok: bool,
}

/// A name from another device, safe to show: one line, no invisible or
/// direction-changing characters, not too long.
pub fn clean_label(s: &str, max: usize) -> String {
    let s: String = s
        .chars()
        .filter(|c| !c.is_control() && !matches!(*c as u32, 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x2069 | 0xFEFF))
        .take(max)
        .collect();
    let s = s.trim();
    if s.is_empty() { "Unnamed device".to_owned() } else { s.to_owned() }
}

/// One part of a received path as a legal file name here.
fn clean_part(part: &str) -> String {
    let mut s: String = part
        .nfc()
        .map(|c| {
            let illegal = c.is_control() || c == '/' || (cfg!(windows) && "<>:\"\\|?*".contains(c));
            if illegal { '_' } else { c }
        })
        .collect();
    if cfg!(windows) {
        s.truncate(s.trim_end_matches(['.', ' ']).len());
        let stem = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
        let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|r| r.chars().count() == 1 && "0123456789¹²³".contains(r));
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
            s.insert(0, '_');
        }
    }
    // Room for " (2)" and the like within the usual 255 bytes.
    if s.len() > 240 {
        let ext = Path::new(&s).extension().map(|e| format!(".{}", e.to_string_lossy())).filter(|e| e.len() < 20).unwrap_or_default();
        let mut end = 240 - ext.len();
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push_str(&ext);
    }
    if s.is_empty() { "_".to_owned() } else { s }
}

/// A received path, relative to where it is saved. None when it tries to
/// leave that folder or names nothing.
pub fn clean_path(name: &str) -> Option<Vec<String>> {
    let name = if cfg!(windows) { name.replace('\\', "/") } else { name.to_owned() };
    let mut out = Vec::new();
    for p in name.split('/') {
        match p {
            "" | "." => {}
            ".." => return None,
            p => out.push(clean_part(p)),
        }
    }
    (!out.is_empty() && out.len() <= 64).then_some(out)
}

/// "name (2).ext".
pub fn numbered(name: &str, n: usize, is_dir: bool) -> String {
    let p = Path::new(name);
    match (p.file_stem(), p.extension()) {
        (Some(s), Some(e)) if !is_dir => format!("{} ({n}).{}", s.to_string_lossy(), e.to_string_lossy()),
        _ => format!("{name} ({n})"),
    }
}

/// Where each offered file goes, relative to the staging folder. No two land
/// on one file, also on disks that don't tell upper from lower case.
pub fn plan(files: &HashMap<String, FileInfo>, dirs: &[String]) -> Option<(HashMap<String, PathBuf>, Vec<PathBuf>)> {
    let key = |parts: &[String]| parts.join("/").to_lowercase();
    let mut order: Vec<(&String, Vec<String>)> = Vec::new();
    for (id, f) in files {
        order.push((id, clean_path(&f.file_name)?));
    }
    order.sort_by(|a, b| (&files[a.0].file_name, a.0).cmp(&(&files[b.0].file_name, b.0)));
    let mut folders = HashSet::new();
    let mut empty = Vec::new();
    for d in dirs {
        let p = clean_path(d)?;
        for k in 1..=p.len() {
            folders.insert(key(&p[..k]));
        }
        empty.push(p);
    }
    for (_, p) in &order {
        for k in 1..p.len() {
            folders.insert(key(&p[..k]));
        }
    }
    let mut taken = HashSet::new();
    let mut out = HashMap::new();
    for (id, mut p) in order {
        let last = p.pop()?;
        let mut name = last.clone();
        let mut n = 2;
        loop {
            p.push(name);
            let k = key(&p);
            if !folders.contains(&k) && taken.insert(k) {
                break;
            }
            p.pop();
            name = numbered(&last, n, false);
            n += 1;
        }
        out.insert(id.clone(), p.iter().collect());
    }
    Some((out, empty.iter().map(|p| p.iter().collect()).collect()))
}

/// MIME type by extension: phones put pictures and videos in the gallery.
pub fn mime(name: &str) -> &'static str {
    let ext = Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "tif" | "tiff" => "image/tiff",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "txt" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "apk" => "application/vnd.android.package-archive",
        _ => "application/octet-stream",
    }
}
