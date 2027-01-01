//! Files that hold the edits of a photo and lie next to it under its name
//! ("DSCF1.xmp" or "DSCF1.RAF.xmp"): Lightroom, darktable, DxO, RawTherapee.
//! darktable keeps several versions of a photo, as "DSCF1_01.RAF.xmp".
//! Without them the edits are lost to the program, so they stay with their photo.

use crate::cleanup::RAW;
use crate::photos::Shot;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const EXT: [&str; 4] = ["xmp", "dop", "pp3", "dtdata"];
/// Photos and videos that programs keep such files for, besides raw photos.
const PICTURES: [&str; 14] = ["jpg", "jpeg", "tif", "tiff", "heic", "heif", "hif", "png", "psd", "webp", "avif", "jxl", "mp4", "mov"];
/// More than this is no such file.
const MOST: u64 = 64 << 20;

fn cut(name: &str) -> Option<(&str, &str)> {
    name.rsplit_once('.').filter(|(s, _)| !s.is_empty())
}

fn is_raw(ext: &str) -> bool {
    RAW.iter().any(|r| r.eq_ignore_ascii_case(ext))
}

pub fn is_photo(name: &str) -> bool {
    cut(name).is_some_and(|(_, x)| is_raw(x) || PICTURES.iter().any(|p| p.eq_ignore_ascii_case(x)))
}

pub fn is_raw_name(name: &str) -> bool {
    cut(name).is_some_and(|x| is_raw(x.1))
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
    // Copies that another program keeps of such files: "a.raf.orig.xmp".
    if cut(inner).is_some_and(|x| x.1.eq_ignore_ascii_case("orig")) {
        return None;
    }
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

/// The photo's name and the number of the version in "DSCF1_01" of
/// "DSCF1_01.RAF.xmp". A photo can also be called that itself.
pub fn version<'a>(n: &Named<'a>) -> Option<(&'a str, &'a str)> {
    n.photo_ext?;
    let at = n.stem.rfind('_').filter(|&k| k > 0)?;
    let (stem, v) = n.stem.split_at(at);
    ((3..=5).contains(&v.len()) && v[1..].bytes().all(|b| b.is_ascii_digit())).then_some((stem, v))
}

/// Where the file called `side` goes when its photo is `photo`.
pub fn beside(side: &str, photo: &Path) -> Option<PathBuf> {
    let n = named(side)?;
    let like = |s: &str| photo.file_stem().and_then(|p| p.to_str()).is_some_and(|p| same(base(p), base(s)));
    let v = version(&n).filter(|v| !like(n.stem) && like(v.0)).map_or("", |v| v.1);
    placed(&n, v, photo)
}

fn placed(n: &Named, version: &str, photo: &Path) -> Option<PathBuf> {
    let (stem, ext) = cut(photo.file_name()?.to_str()?)?;
    let ext = if n.photo_ext.is_some() { format!(".{ext}") } else { String::new() };
    Some(photo.with_file_name(format!("{stem}{version}{ext}.{}", n.ext)))
}

/// What `side`, which holds edits of the photo `old`, is called once that is `new`.
/// `names`: what is in their folder.
pub fn renamed(side: &str, old: &str, new: &str, names: &[String]) -> Option<String> {
    let n = named(side)?;
    let v = version_of(&n, cut(old)?.0, |p| names.iter().any(|x| same(x, p)))?;
    Some(placed(&n, v, Path::new(new))?.to_str()?.to_owned())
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
        if !same(stem, n.stem) && !version(&n).is_some_and(|v| same(stem, v.0)) {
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

/// The version that `n` holds the edits of, if its photo is called `stem`.
/// `photos`: whether there is a photo of a name.
fn version_of<'a>(n: &Named<'a>, stem: &str, photos: impl Fn(&str) -> bool) -> Option<&'a str> {
    if same(n.stem, stem) {
        return Some("");
    }
    version(n).filter(|v| same(v.0, stem) && !photos(&format!("{}.{}", n.stem, n.photo_ext.unwrap_or_default()))).map(|v| v.1)
}

/// Those of `names` that hold the edits of `photo`, which is one of them, and
/// whether they are only that one's.
pub fn of<'a>(photo: &str, names: &'a [String]) -> Vec<(&'a str, bool)> {
    let Some((stem, ext)) = cut(photo) else { return Vec::new() };
    // Another raw photo of this name, such as a DNG made from it.
    let raws = names.iter().filter(|x| **x != photo && cut(x).is_some_and(|(s, e)| same(s, stem) && is_raw(e))).count();
    let mut out = Vec::new();
    for x in names {
        let Some(n) = named(x).filter(|n| version_of(n, stem, |p| names.iter().any(|x| same(x, p))).is_some()) else { continue };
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
    /// The name of the photo without its extension, if that is noted.
    pub photo: Option<String>,
    /// Nobody has worked on it yet.
    pub plain: bool,
    /// When somebody last did, if that is noted.
    pub edited: Option<SystemTime>,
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
        // darktable writes ".000" when the camera doesn't say.
        (a.shot.taken, a.shot.fraction) = (t, if f.bytes().all(|b| b == b'0') { String::new() } else { f });
    }
    a.shot.model = value(text, "tiff:Model").unwrap_or_default().to_owned();
    let inside = ["crs:RawFileName", "xmpMM:DerivedFrom"].iter().find_map(|k| cut(value(text, k)?)).filter(|x| is_raw(x.1));
    a.ext = named(name).and_then(|n| n.photo_ext).or(inside.map(|x| x.1)).map(str::to_lowercase);
    a.photo = inside.map(|x| x.0.replace("&amp;", "&").replace("&apos;", "'"));
    a.plain = plain(text);
    a.edited = edited(text);
    a
}

/// What somebody did to a photo, by what darktable notes of it: the last state of
/// each step, stars, labels, tags and texts. Empty: nobody has worked on it, as
/// darktable writes an XMP file for every photo. None: it can't be told, such as
/// for the files of another program.
fn work(text: &str) -> Option<BTreeMap<String, String>> {
    if !text.contains("darktable:history") || text.split_whitespace().any(|w| w.starts_with("crs:")) {
        return None;
    }
    let get = |k| value(text, k);
    // It notes a hash of the steps, and which one it is with only what darktable
    // does by itself.
    let untouched = match get("darktable:history_current_hash") {
        Some(now) => [get("darktable:history_basic_hash"), get("darktable:history_auto_hash")].contains(&Some(now)),
        None => false,
    };
    let end = get("darktable:history_end").and_then(|e| e.parse::<usize>().ok());
    let untouched = untouched || end == Some(0);
    const LISTS: [&str; 10] =
        ["darktable:history", "darktable:masks_history", "darktable:colorlabels", "dc:subject", "dc:title", "dc:description", "dc:creator", "dc:rights", "acdsee:notes", "lr:hierarchicalSubject"];
    let mut out = BTreeMap::new();
    let (mut tags, mut own, mut others) = (Vec::new(), HashSet::from(["darktable", "format"]), HashSet::new());
    let (mut list, mut steps) = ("", 0);
    for r in text.split('<').skip(1) {
        let name = r.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or_default();
        if let Some(l) = LISTS.iter().find(|l| **l == name) {
            list = if r.split('>').next().is_some_and(|t| t.ends_with('/')) { "" } else { l };
        } else if name.strip_prefix('/') == Some(list) {
            list = "";
        }
        if name != "rdf:li" {
            continue;
        }
        let of = |k| value(r, k).unwrap_or_default();
        let content = r.split_once('>').map_or("", |x| x.1).trim();
        match list {
            "darktable:history" => {
                let at = of("darktable:num").parse().unwrap_or(steps);
                steps += 1;
                if !untouched && end.is_none_or(|e| at < e) {
                    let state = ["darktable:enabled", "darktable:modversion", "darktable:params", "darktable:blendop_params"].map(of).join("|");
                    out.insert(format!("step {} {}", of("darktable:operation"), of("darktable:multi_priority")), state);
                }
            }
            "darktable:masks_history" if !untouched => {
                out.insert(format!("mask {}", of("darktable:mask_id")), format!("{}|{}", of("darktable:mask_points"), of("darktable:mask_src")));
            }
            // The same tags with their place: darktable sets some by itself.
            "lr:hierarchicalSubject" => match content.strip_prefix("darktable|") {
                Some(t) => own.extend(t.split('|')),
                None => others.extend(content.split('|')),
            },
            "dc:subject" => tags.push(content),
            "" | "darktable:masks_history" => {}
            _ if !content.is_empty() => _ = out.insert(format!("{list} {content}"), String::new()),
            _ => {}
        }
    }
    if !untouched && steps == 0 {
        return None;
    }
    let by_itself = |t: &str| t.is_empty() || t.starts_with("darktable|") || own.contains(t) && !others.contains(t);
    out.extend(tags.into_iter().filter(|t| !by_itself(t)).map(|t| (format!("tag {t}"), String::new())));
    for k in ["exif:GPSLatitude", "exif:GPSLongitude"] {
        out.extend(get(k).map(|v| (k.to_owned(), v.to_owned())));
    }
    out.extend(get("xmp:Rating").filter(|r| !matches!(*r, "0" | "1")).map(|r| ("stars".to_owned(), r.to_owned())));
    Some(out)
}

fn plain(text: &str) -> bool {
    work(text).is_some_and(|w| w.is_empty())
}

/// All that `less` holds is in `more` too.
fn covers(more: &BTreeMap<String, String>, less: &BTreeMap<String, String>) -> bool {
    less.iter().all(|(k, v)| more.get(k) == Some(v))
}

/// darktable counts microseconds since the year 1.
fn edited(text: &str) -> Option<SystemTime> {
    let t = value(text, "darktable:change_timestamp")?.parse::<u64>().ok()?;
    let since_1970 = t.checked_sub(62_135_596_800_000_000).filter(|t| *t < 1 << 53)?;
    Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_micros(since_1970))
}

/// When the edits in `p` were made: the file's own date says when it was put there.
pub fn changed(p: &Path) -> Option<SystemTime> {
    about(p).and_then(|a| a.edited).or_else(|| p.metadata().ok()?.modified().ok())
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
    /// All edits of `side`, if it has any.
    Same,
    /// Nothing that `side` hasn't too. It can go to the bin.
    Less,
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
    if !m.is_file() {
        return Ok(There::Others(m.modified().ok()));
    }
    let (new, old) = (contents(side)?, contents(to)?);
    let [mine, theirs] = [&new, &old].map(|x| work(&String::from_utf8_lossy(x)));
    let less = |a: &Option<_>, b: &Option<BTreeMap<_, _>>| match (a, b) {
        (Some(a), Some(b)) => covers(b, a),
        // Without any edits it is less than whatever the other holds.
        (Some(a), None) => a.is_empty(),
        _ => false,
    };
    Ok(if new == old || less(&mine, &theirs) {
        There::Same
    } else if less(&theirs, &mine) {
        There::Less
    } else {
        There::Others(changed(to))
    })
}

/// Give a file that was put somewhere today's date: darktable, at its start,
/// only looks at XMP files that are newer than what it has in its library.
pub fn date_now(p: &Path) -> io::Result<()> {
    std::fs::File::options().write(true).open(p)?.set_modified(SystemTime::now())
}

/// Put a copy of `side` at `to`, where nothing may be, with today's date.
pub fn copy_new(side: &Path, to: &Path) -> io::Result<()> {
    let data = contents(side)?;
    let mut f = std::fs::File::create_new(to)?;
    let done = io::Write::write_all(&mut f, &data).and_then(|_| f.sync_all());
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
        let stem = copy.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        for (side, own) in self.of(copy)? {
            let changed = changed(&side);
            if !same_kind {
                if about(&side).is_some_and(|a| a.plain) {
                    goes.extend(own.then_some(side));
                    continue;
                }
                return Ok(Fate::Clash(changed, None));
            }
            let name = side.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let to = named(&name).and_then(|n| placed(&n, version_of(&n, &stem, |_| false)?, stays)).ok_or(io::ErrorKind::InvalidFilename)?;
            match there(&side, &to)? {
                There::Nothing => free.push((side.clone(), to, false)),
                There::Less => free.push((side.clone(), to, true)),
                There::Others(t) if !decided => return Ok(Fate::Clash(changed, t)),
                There::Same | There::Others(_) => {}
            }
            if own {
                goes.push(side);
            }
        }
        // Only once nothing speaks against it.
        for (side, to, plain) in free {
            if plain {
                crate::recycle::one_or_kept(&to)?;
            }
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
        assert_eq!(renamed("a_01.raf.xmp", "a.raf", "b.RAF", &names).as_deref(), Some("b_01.RAF.xmp"));
        assert_eq!(renamed("a.xmp", "a.raf", "b.RAF", &names).as_deref(), Some("b.xmp"));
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
        std::fs::File::options().write(true).open(&side).unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
        assert!(matches!(bring(false, false), Fate::Clash(..)));
        assert!(!d.join("old/a.xmp").exists());
        assert_eq!(bring(false, true), Fate::Goes(vec![side.clone()]));
        assert_eq!(std::fs::read_to_string(d.join("old/a.xmp")).unwrap(), "mine");
        // darktable passes over files with an old date.
        assert!(d.join("old/a.xmp").metadata().unwrap().modified().unwrap() > side.metadata().unwrap().modified().unwrap());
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

    /// As darktable 4.6 writes them, without what is of no matter here.
    fn darktable(hash: &str, more: &str) -> String {
        format!(
            r#"<rdf:Description rdf:about=""
   exif:DateTimeOriginal="2026:08:26 10:00:01.000"
   xmp:Rating="1"
   xmpMM:DerivedFrom="DSCF1.RAF"
   darktable:change_timestamp="63934261544231016"
   darktable:history_end="5"
   darktable:history_basic_hash="8921fe8edb66aeacff411f85c52c8f4a"
   darktable:history_current_hash="{hash}">{more}</rdf:Description>"#
        )
    }
    const BASIC: &str = "8921fe8edb66aeacff411f85c52c8f4a";

    #[test]
    fn darktable_says_whether_there_are_edits() {
        assert!(plain(&darktable(BASIC, "")));
        for t in [darktable("d3b092a3", ""), darktable(BASIC, "<dc:subject><rdf:Bag><rdf:li>Rome</rdf:li></rdf:Bag></dc:subject>"), darktable(BASIC, "").replace("Rating=\"1\"", "Rating=\"4\""), "<x/>".into(), r#"<x crs:Exposure2012="1"/>"#.into()] {
            assert!(!plain(&t), "{t}");
        }
        assert!(plain(r#"<x darktable:history_end="0"/>"#) && !plain(r#"<x darktable:history_end="4"/>"#));
        // darktable's own tags are nobody's work.
        let tags = |more: &str| darktable(BASIC, &format!("<dc:subject><rdf:Seq><rdf:li>darktable</rdf:li><rdf:li>format</rdf:li><rdf:li>raf</rdf:li>{more}</rdf:Seq></dc:subject><lr:hierarchicalSubject><rdf:Seq><rdf:li>darktable|format|raf</rdf:li></rdf:Seq></lr:hierarchicalSubject>"));
        assert!(plain(&tags("")) && !plain(&tags("<rdf:li>Famiglia</rdf:li>")));
        let a = about_text("DSCF1_01.RAF.xmp", &darktable("d3b092a3", ""));
        assert_eq!((a.shot.fraction.as_str(), a.photo.as_deref(), a.ext.as_deref()), ("", Some("DSCF1"), Some("raf")));
        assert_eq!(a.edited.unwrap().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs(), 1_798_664_744);
        assert_eq!(about_text("a.xmp", r#"<x darktable:change_timestamp="-1"/>"#).edited, None);
        let shot = Shot { taken: "2026:08:26 10:00:01".into(), fraction: "53".into(), ..Shot::default() };
        assert!(a.is_of(&shot, "RAF"));
    }

    #[test]
    fn the_fuller_file_wins() {
        let d = std::env::temp_dir().join(format!("cb-fuller-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let step = |n: u8, op: &str, params: &str| format!(r#"<rdf:li darktable:num="{n}" darktable:operation="{op}" darktable:enabled="1" darktable:params="{params}" darktable:multi_priority="0"/>"#);
        let file = |name: &str, steps: &[String], stars: u8| {
            let t = darktable("mine", &format!("<darktable:history><rdf:Seq>{}</rdf:Seq></darktable:history>", steps.concat()));
            std::fs::write(d.join(name), t.replace("Rating=\"1\"", &format!("Rating=\"{stars}\""))).unwrap();
            d.join(name)
        };
        let (crop, look, other) = (step(0, "crop", "aa"), step(1, "sigmoid", "bb"), step(1, "sigmoid", "cc"));
        let one = file("one", &[crop.clone()], 1);
        let two = file("two", &[crop.clone(), look.clone()], 1);
        let stars = file("stars", &[crop.clone(), look], 4);
        let differs = file("differs", &[crop, other], 1);
        assert_eq!((there(&one, &two).unwrap(), there(&two, &one).unwrap(), there(&stars, &two).unwrap()), (There::Same, There::Less, There::Less));
        assert!(matches!(there(&two, &differs).unwrap(), There::Others(_)) && matches!(there(&differs, &stars).unwrap(), There::Others(_)));
        // Of another program nothing is known.
        std::fs::write(d.join("lr"), r#"<x crs:Exposure2012="1"/>"#).unwrap();
        assert!(matches!(there(&one, &d.join("lr")).unwrap(), There::Others(_)));
        assert_eq!((named("a.raf.orig.xmp"), named("a.orig.raf.xmp").map(|n| n.stem)), (None, Some("a.orig")));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn versions_of_a_photo_are_its_own() {
        assert_eq!(alone("a_01.raf.xmp", ["a.RAF"]), Some(false));
        assert_eq!(alone("a_01.raf.xmp", ["a_01.raf"]), Some(false));
        assert_eq!(alone("a_01.raf.xmp", ["a_02.raf", "a.jpg", "a.raf.xmp"]), Some(true));
        // Only darktable's kind of name has versions.
        assert_eq!(alone("a_01.xmp", ["a.raf"]), Some(true));
        let names: Vec<String> = ["a.raf", "a.raf.xmp", "a_01.raf.xmp", "a_02.raf.xmp", "a_02.raf", "a_1.raf.xmp", "a_01.raf.dtdata"].map(String::from).into();
        assert_eq!(of("a.raf", &names), [("a.raf.xmp", true), ("a_01.raf.xmp", true), ("a_01.raf.dtdata", true)]);
        assert_eq!(of("a_02.raf", &names), [("a_02.raf.xmp", true)]);
        for (side, photo, to) in [("a_01.RAF.xmp", "a.RAF", "a_01.RAF.xmp"), ("a_01.RAF.xmp", "a_01.RAF", "a_01.RAF.xmp"), ("a_01.RAF.xmp", "a (1).RAF", "a (1)_01.RAF.xmp"), ("a.RAF.xmp", "a.RAF", "a.RAF.xmp")] {
            assert_eq!(beside(side, &Path::new("/x").join(photo)), Some(Path::new("/x").join(to)));
        }
    }

    #[test]
    fn files_without_edits_make_room() {
        let d = crate::ops::trash_fallback::no_bin_drive("plain");
        let put = |p: &str, text: &str| {
            let p = d.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        };
        // The copy's own name looks like a version.
        let (copy, stays) = (put("new/a_01.raf", "photo"), put("old/a.raf", "photo"));
        let side = put("new/a_01.raf.xmp", &darktable("mine", ""));
        let second = put("new/a_01_01.raf.xmp", &darktable("second", ""));
        let old = put("old/a.raf.xmp", &darktable(BASIC, ""));
        let bring = |a: &Path, b: &Path| Folders::default().bring(a, b, false, true).unwrap();
        // One without edits is no reason to stop, and doesn't replace anything.
        assert_eq!(bring(&stays, &copy), Fate::Goes(vec![old.clone()]));
        assert_eq!(std::fs::read_to_string(&side).unwrap(), darktable("mine", ""));
        let Fate::Goes(mut v) = bring(&copy, &stays) else { panic!() };
        v.sort();
        assert_eq!(v, [side, second]);
        assert_eq!(std::fs::read_to_string(&old).unwrap(), darktable("mine", ""));
        assert_eq!(std::fs::read_to_string(d.join("old/a_01.raf.xmp")).unwrap(), darktable("second", ""));
        // It is in the bin.
        assert_eq!(crate::drivebin::list(&d).unwrap().iter().map(|k| k.from.clone().unwrap()).collect::<Vec<_>>(), [old.clone()]);
        std::fs::write(&old, darktable("others", "")).unwrap();
        assert!(matches!(bring(&copy, &stays), Fate::Clash(Some(_), Some(_))));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
