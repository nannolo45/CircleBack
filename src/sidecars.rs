//! Files that hold the edits of a photo and lie next to it under its name
//! ("DSCF1.xmp" or "DSCF1.RAF.xmp"): Lightroom, darktable, DxO, RawTherapee.
//! Without them the edits are lost to the program, so they stay with their photo.

use crate::cleanup::RAW;
use crate::photos::Shot;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const EXT: [&str; 3] = ["xmp", "dop", "pp3"];
/// Photos and videos that programs keep such files for, besides raw photos.
const PICTURES: [&str; 13] = ["jpg", "jpeg", "tif", "tiff", "heic", "heif", "png", "psd", "webp", "avif", "jxl", "mp4", "mov"];
/// More than this is no such file.
const MOST: u64 = 64 << 20;

fn cut(name: &str) -> Option<(&str, &str)> {
    name.rsplit_once('.').filter(|(s, _)| !s.is_empty())
}

fn is_raw(ext: &str) -> bool {
    RAW.iter().any(|r| r.eq_ignore_ascii_case(ext))
}

/// What the name of such a file says about its photo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Named<'a> {
    /// The photo's name without its extension.
    pub stem: &'a str,
    /// The photo's extension, if that is in the name too.
    pub photo_ext: Option<&'a str>,
    pub ext: &'a str,
}

/// None: `name` is no such file.
pub fn named(name: &str) -> Option<Named<'_>> {
    let (inner, ext) = cut(name)?;
    if !EXT.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
        return None;
    }
    Some(match cut(inner) {
        Some((stem, x)) if is_raw(x) || PICTURES.iter().any(|p| p.eq_ignore_ascii_case(x)) => Named { stem, photo_ext: Some(x), ext },
        _ => Named { stem: inner, photo_ext: None, ext },
    })
}

fn same(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

/// Where the file called `side` goes when its photo is `photo`.
pub fn beside(side: &str, photo: &Path) -> Option<PathBuf> {
    let n = named(side)?;
    let name = photo.file_name()?.to_str()?;
    let base = if n.photo_ext.is_some() { name } else { cut(name)?.0 };
    Some(photo.with_file_name(format!("{base}.{}", n.ext)))
}

/// Whether nothing in the folder with these `names` is the photo of `side`.
/// None: only what is in the file can tell, as there is a JPG of that name, but
/// the edits may be those of a raw photo.
pub fn alone<'a>(side: &str, names: impl IntoIterator<Item = &'a str>) -> Option<bool> {
    let Some(n) = named(side) else { return Some(false) };
    let mut other = false;
    for x in names {
        if named(x).is_some() {
            continue;
        }
        let Some((stem, ext)) = cut(x) else { continue };
        if !same(stem, n.stem) {
            continue;
        }
        match n.photo_ext {
            Some(p) if same(p, ext) => return Some(false),
            Some(_) => {}
            None if is_raw(ext) => return Some(false),
            None => other = true,
        }
    }
    if other { None } else { Some(true) }
}

/// Those of `names` that hold the edits of `photo`, which is one of them, and
/// whether they are only that one's.
pub fn of<'a>(photo: &str, names: &'a [String]) -> Vec<(&'a str, bool)> {
    let Some((stem, ext)) = cut(photo) else { return Vec::new() };
    // Another raw photo of this name, such as a DNG made from it.
    let raws = names.iter().filter(|x| **x != photo && cut(x).is_some_and(|(s, e)| same(s, stem) && is_raw(e))).count();
    let mut out = Vec::new();
    for x in names {
        let Some(n) = named(x).filter(|n| same(n.stem, stem)) else { continue };
        match n.photo_ext {
            Some(p) if same(p, ext) => out.push((x.as_str(), true)),
            Some(_) => {}
            None if is_raw(ext) => out.push((x.as_str(), raws == 0)),
            // Next to a raw photo they are not the JPG's.
            None if raws == 0 => out.push((x.as_str(), true)),
            None => {}
        }
    }
    out
}

/// A name as it was before a program made it another: "a (1)", "a-2", "a - Copy".
pub fn base(stem: &str) -> &str {
    let s = stem.trim_end();
    let digits = |n: &str| (1..=2).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit());
    if let Some((before, n)) = s.strip_suffix(')').and_then(|x| x.rsplit_once('('))
        && digits(n)
        && !before.trim().is_empty()
    {
        return before.trim_end();
    }
    if let Some((before, n)) = s.rsplit_once('-')
        && !before.is_empty()
        && n.len() == 1
        && digits(n)
    {
        return before;
    }
    for w in [" - copy", " - kopie", " - copia", " - копия"] {
        let at = s.char_indices().rev().nth(w.chars().count() - 1).map(|x| x.0);
        if let Some(at) = at.filter(|&at| at > 0 && s[at..].to_lowercase() == w) {
            return &s[..at];
        }
    }
    s
}

/// What an XMP file says about its photo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    pub shot: Shot,
    /// The extension of the photo, in small letters.
    pub ext: Option<String>,
}

impl About {
    /// The shot in `photo`, a file with the extension `ext`, is the one these
    /// edits are for. Without a time that can't be said.
    pub fn is_of(&self, photo: &Shot, ext: &str) -> bool {
        let agree = |a: &str, b: &str| a.is_empty() || b.is_empty() || same(a, b);
        let part = |s: &str| format!("0.{s}").parse::<f64>().ok().filter(|_| !s.is_empty());
        let fraction = match (part(&self.shot.fraction), part(&photo.fraction)) {
            (Some(a), Some(b)) => (a - b).abs() < 0.011,
            _ => true,
        };
        let kind = match &self.ext {
            Some(e) => same(e, ext),
            None => is_raw(ext),
        };
        !self.shot.taken.is_empty() && self.shot.taken == photo.taken && agree(&self.shot.model, &photo.model) && fraction && kind
    }
}

/// The value of `key`, written as an attribute or as an element.
fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(k) = text[from..].find(key) {
        let start = from + k;
        let rest = &text[start + key.len()..];
        from = start + key.len();
        let before = text[..start].chars().next_back();
        let v = if before == Some('<') {
            rest.strip_prefix('>').and_then(|r| r.split_once('<')).map(|x| x.0)
        } else if before.is_some_and(char::is_whitespace) {
            let r = rest.trim_start().strip_prefix('=').map(str::trim_start);
            r.and_then(|r| r.chars().next().filter(|q| matches!(q, '"' | '\'')).and_then(|q| r[1..].split_once(q))).map(|x| x.0)
        } else {
            None
        };
        if let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) {
            return Some(v);
        }
    }
    None
}

/// "2026-08-26T10:00:00.12+02:00" as cameras write it, and the part of the second.
fn time(s: &str) -> Option<(String, String)> {
    let b = s.as_bytes();
    let fits = b.len() >= 19 && b[..19].iter().enumerate().all(|(k, c)| match k {
        4 | 7 => matches!(c, b'-' | b':'),
        10 => matches!(c, b'T' | b' '),
        13 | 16 => *c == b':',
        _ => c.is_ascii_digit(),
    });
    if !fits {
        return None;
    }
    let fraction = s[19..].strip_prefix('.').map(|r| r.chars().take_while(char::is_ascii_digit).collect()).unwrap_or_default();
    Some((format!("{} {}", s[..10].replace('-', ":"), &s[11..19]), fraction))
}

fn about_text(name: &str, text: &str) -> About {
    let mut a = About::default();
    if let Some((t, f)) = ["exif:DateTimeOriginal", "photoshop:DateCreated", "xmp:CreateDate"].iter().find_map(|k| time(value(text, k)?)) {
        (a.shot.taken, a.shot.fraction) = (t, f);
    }
    a.shot.model = value(text, "tiff:Model").unwrap_or_default().to_owned();
    let inside = ["crs:RawFileName", "xmpMM:DerivedFrom"].iter().find_map(|k| cut(value(text, k)?)).map(|x| x.1).filter(|e| is_raw(e));
    a.ext = named(name).and_then(|n| n.photo_ext).or(inside).map(str::to_lowercase);
    a
}

pub fn about(p: &Path) -> Option<About> {
    Some(about_text(p.file_name()?.to_str()?, &String::from_utf8_lossy(&contents(p).ok()?)))
}

fn contents(p: &Path) -> io::Result<Vec<u8>> {
    if p.metadata()?.len() > MOST {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    std::fs::read(p)
}

/// What is at the place for such a file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum There {
    Nothing,
    /// The same edits.
    Same,
    /// Others, last changed then.
    Others(Option<SystemTime>),
}

/// Compare `side` with what is at `to`. An error is no answer: it must not count
/// as nothing there.
pub fn there(side: &Path, to: &Path) -> io::Result<There> {
    let m = match to.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(There::Nothing),
        m => m?,
    };
    let equal = m.is_file() && m.len() == side.metadata()?.len() && contents(side)? == contents(to)?;
    Ok(if equal { There::Same } else { There::Others(m.modified().ok()) })
}

/// Put a copy of `side` at `to`, where nothing may be, with its date.
pub fn copy_new(side: &Path, to: &Path) -> io::Result<()> {
    let (data, modified) = (contents(side)?, side.metadata()?.modified()?);
    let mut f = std::fs::File::create_new(to)?;
    let done = io::Write::write_all(&mut f, &data).and_then(|_| f.set_modified(modified)).and_then(|_| f.sync_all());
    drop(f);
    let done = done.and_then(|_| if contents(to)? == data { Ok(()) } else { Err(io::ErrorKind::InvalidData.into()) });
    if done.is_err() {
        // Ours, and not all there.
        let _ = std::fs::remove_file(to);
    }
    done
}

/// Before the copy of a photo goes: what becomes of its edits.
#[derive(Debug, PartialEq)]
pub enum Fate {
    /// They are next to the photo that stays now. These go with the copy.
    Goes(Vec<PathBuf>),
    /// The photo that stays has others: when these and those were changed.
    Clash(Option<SystemTime>, Option<SystemTime>),
}

/// The names in the folders of photos.
#[derive(Default)]
pub struct Folders(HashMap<PathBuf, Vec<String>>);

impl Folders {
    fn names(&mut self, dir: &Path) -> io::Result<&Vec<String>> {
        if !self.0.contains_key(dir) {
            let names = std::fs::read_dir(dir)?.map(|e| Ok(e?.file_name().to_string_lossy().into_owned())).collect::<io::Result<_>>()?;
            self.0.insert(dir.to_path_buf(), names);
        }
        Ok(&self.0[dir])
    }

    /// The files with the edits of `photo`.
    pub fn of(&mut self, photo: &Path) -> io::Result<Vec<(PathBuf, bool)>> {
        let (Some(dir), Some(name)) = (photo.parent(), photo.file_name()) else { return Ok(Vec::new()) };
        Ok(of(&name.to_string_lossy(), self.names(dir)?).into_iter().map(|(n, own)| (dir.join(n), own)).collect())
    }

    /// `copy` is about to be removed, and `stays` is the same photo. Edits that
    /// only the copy has are copied over. `decided`: the user saw that both have
    /// edits, and chose. `same_kind`: the edits of one also fit the other.
    pub fn bring(&mut self, copy: &Path, stays: &Path, decided: bool, same_kind: bool) -> io::Result<Fate> {
        let mut free = Vec::new();
        let mut goes = Vec::new();
        for (side, own) in self.of(copy)? {
            let changed = side.metadata()?.modified().ok();
            if !same_kind {
                return Ok(Fate::Clash(changed, None));
            }
            let name = side.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let to = beside(&name, stays).ok_or(io::ErrorKind::InvalidFilename)?;
            match there(&side, &to)? {
                There::Nothing => free.push((side.clone(), to)),
                There::Others(t) if !decided => return Ok(Fate::Clash(changed, t)),
                There::Same | There::Others(_) => {}
            }
            if own {
                goes.push(side);
            }
        }
        // Only once nothing speaks against it.
        for (side, to) in free {
            copy_new(&side, &to)?;
        }
        Ok(Fate::Goes(goes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_tell_the_photo() {
        let n = |s| named(s).map(|n| (n.stem, n.photo_ext));
        assert_eq!(n("DSCF1.xmp"), Some(("DSCF1", None)));
        assert_eq!(n("DSCF1.RAF.XMP"), Some(("DSCF1", Some("RAF"))));
        assert_eq!(n("Rome 12.5.xmp"), Some(("Rome 12.5", None)));
        assert_eq!((n("a.raf"), n(".xmp")), (None, None));
        assert_eq!(beside("a (1).xmp", Path::new("/x/a.RAF")), Some("/x/a.xmp".into()));
        assert_eq!(beside("b.RAF.xmp", Path::new("/x/a.RAF")), Some("/x/a.RAF.xmp".into()));
        for (s, b) in [("a (1)", "a"), ("a-2", "a"), ("IMG-20", "IMG-20"), ("a - Copia", "a"), ("a - копия", "a"), ("a", "a"), ("(1)", "(1)"), ("è - x", "è - x")] {
            assert_eq!(base(s), b);
        }
    }

    #[test]
    fn whose_edits_they_are() {
        assert_eq!(alone("a.xmp", ["a.xmp", "b.raf", "a.dop"]), Some(true));
        assert_eq!(alone("a.xmp", ["A.RAF"]), Some(false));
        assert_eq!(alone("a.xmp", ["a.jpg"]), None);
        assert_eq!(alone("a.raf.xmp", ["a.jpg"]), Some(true));
        let names: Vec<String> = ["a.raf", "a.jpg", "a.xmp", "a.JPG.xmp", "b.jpg", "b.xmp", "c.raf", "c.dng", "c.xmp"].map(String::from).into();
        assert_eq!(of("a.raf", &names), [("a.xmp", true)]);
        assert_eq!(of("a.jpg", &names), [("a.JPG.xmp", true)]);
        assert_eq!(of("b.jpg", &names), [("b.xmp", true)]);
        assert_eq!(of("c.raf", &names), [("c.xmp", false)]);
    }

    #[test]
    fn edits_know_their_shot() {
        let a = about_text(
            "a.xmp",
            r#"<rdf:Description rdf:about="" tiff:Model="X-T5" exif:DateTimeOriginal="2026-08-26T10:00:00.12"
               xmp:CreateDate="2020-01-01T00:00:00" crs:RawFileName="DSCF1.RAF"/>"#,
        );
        assert_eq!((a.shot.taken.as_str(), a.shot.fraction.as_str(), a.shot.model.as_str(), a.ext.as_deref()), ("2026:08:26 10:00:00", "12", "X-T5", Some("raf")));
        let shot = |taken: &str, fraction: &str, model: &str| Shot { taken: taken.into(), fraction: fraction.into(), model: model.into(), software: "x".into() };
        assert!(a.is_of(&shot("2026:08:26 10:00:00", "12", "X-T5"), "RAF"));
        assert!(a.is_of(&shot("2026:08:26 10:00:00", "", "X-T5"), "raf"));
        for (s, e) in [(shot("2026:08:26 10:00:01", "12", "X-T5"), "raf"), (shot("2026:08:26 10:00:00", "50", "X-T5"), "raf"), (shot("2026:08:26 10:00:00", "12", "X-H2"), "raf"), (shot("2026:08:26 10:00:00", "12", "X-T5"), "jpg")] {
            assert!(!a.is_of(&s, e), "{s:?}");
        }
        let b = about_text("a.RAF.xmp", "<x><exif:DateTimeOriginal>2026:08:26 10:00:00</exif:DateTimeOriginal></x>");
        assert_eq!((b.shot.taken.as_str(), b.ext.as_deref()), ("2026:08:26 10:00:00", Some("raf")));
        // Nothing to go by: then it is nobody's.
        let c = about_text("a.xmp", "<x/>");
        assert!(!c.is_of(&shot("", "", ""), "raf"));
    }

    #[test]
    fn edits_go_along_or_stop_it() {
        let d = std::env::temp_dir().join(format!("cb-sidecars-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let put = |p: &str, text: &str| {
            let p = d.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        };
        let (copy, stays) = (put("new/a (1).raf", "photo"), put("old/a.raf", "photo"));
        let bring = |decided, kind| Folders::default().bring(&copy, &stays, decided, kind).unwrap();
        assert_eq!(bring(false, true), Fate::Goes(vec![]));
        let side = put("new/a (1).xmp", "mine");
        assert!(matches!(bring(false, false), Fate::Clash(..)));
        assert!(!d.join("old/a.xmp").exists());
        assert_eq!(bring(false, true), Fate::Goes(vec![side.clone()]));
        assert_eq!(std::fs::read_to_string(d.join("old/a.xmp")).unwrap(), "mine");
        assert_eq!(side.metadata().unwrap().modified().unwrap(), d.join("old/a.xmp").metadata().unwrap().modified().unwrap());
        // Once more: they are the same now.
        assert_eq!(bring(false, true), Fate::Goes(vec![side.clone()]));
        let other = put("old/a.xmp", "others");
        assert!(matches!(bring(false, true), Fate::Clash(Some(_), Some(_))));
        assert_eq!(bring(true, true), Fate::Goes(vec![side]));
        // Never written over.
        assert_eq!(std::fs::read_to_string(other).unwrap(), "others");
        assert!(copy_new(&copy, &stays).is_err());
        assert_eq!(std::fs::read_to_string(&stays).unwrap(), "photo");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
