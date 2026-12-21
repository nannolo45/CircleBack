//! Archives split into several files, read as one. The naming conventions
//! CircleBack knows:
//!
//! - numbered parts: `name.7z.001`, `name.7z.002`, … (7-Zip, HJSplit, Total
//!   Commander; also starting at `.000`, and 2- or 4-digit numbers or
//!   `.part1` after an archive name, like `name.zip.01` or `name.zip.part1`):
//!   the parts are simply the archive cut in pieces;
//! - letter parts from `split`: `name.tar.gz.aa`, `name.tar.gz.ab`, …;
//! - split zip sets: `name.z01`, `name.z02`, …, `name.zip` (Info-ZIP, WinZip,
//!   7-Zip "split zip"): each part is a "disk" and the zip's directory gives
//!   offsets per disk. The zip crate can't read those, so the directory is
//!   rewritten in memory with offsets into the joined parts, which reads as
//!   an ordinary single zip;
//! - RAR volumes: `name.part1.rar`, `name.part2.rar`, … (RAR 3 and later) or
//!   `name.rar`, `name.r00`, `name.r01`, … (older WinRAR). UnRAR reads those
//!   itself, starting from the first volume.
//!
//! Any part of a set opens the whole set.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// How the parts of a split archive make up the archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The archive cut in pieces: join them back to back.
    Concat,
    /// A split zip: join, then rewrite the directory.
    ZipDisks,
    /// RAR volumes, which UnRAR opens from the first one.
    Rar,
}

/// The files of a split archive, in order, and how it reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Set {
    pub parts: Vec<PathBuf>,
    /// The name the archive has without the split: `name.7z` for
    /// `name.7z.001`, `name.zip` for `name.z01`, `name.rar` for
    /// `name.part2.rar`.
    pub joined_name: String,
    pub mode: Mode,
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    /// `base.001`
    Num,
    /// `base.part1` (after an archive name)
    NumPart,
    /// `base.aa`
    Alpha,
    /// `base.part1.rar`
    RarPart,
    /// `base.rar` (index 0), `base.r00` (1), … `base.r99`, `base.s00`, …
    RarOld,
    /// `base.z01` (1), … and `base.zip` (last)
    ZipDisk,
}

/// What a file name says about the split archive it may belong to.
#[derive(Clone, Debug)]
struct Part {
    style: Style,
    /// The name before the part marker, as written.
    base: String,
    /// Digits or letters in the part marker (for naming a missing part).
    width: usize,
    index: u64,
    joined: String,
}

/// The index `base.zip` has in a zip disk set: after every `.zNN`.
const ZIP_LAST: u64 = u64::MAX;

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn named_archive(name: &str) -> bool {
    crate::archive::named_kind(name).is_some()
}

fn parse(name: &str) -> Option<Part> {
    let lower = name.to_lowercase();
    let (base, ext) = name.rsplit_once('.')?;
    if base.is_empty() {
        return None;
    }
    let lext = ext.to_lowercase();
    let part = |style, width, index, joined: String| {
        Some(Part { style, base: base.to_owned(), width, index, joined })
    };
    if lext == "rar" {
        // name.part3.rar
        if let Some((b, p)) = base.rsplit_once('.')
            && p.len() > 4
            && p[..4].eq_ignore_ascii_case("part")
            && digits(&p[4..])
            && !b.is_empty()
        {
            let n: u64 = p[4..].parse().ok()?;
            return Some(Part { style: Style::RarPart, base: b.to_owned(), width: p.len() - 4, index: n, joined: format!("{b}.{ext}") });
        }
        return part(Style::RarOld, 0, 0, name.to_owned());
    }
    if lext == "zip" {
        return part(Style::ZipDisk, 2, ZIP_LAST, name.to_owned());
    }
    let b = lext.as_bytes();
    // name.r00 … name.r99, name.s00 … (old RAR volumes).
    if b.len() == 3 && (b'r'..=b'y').contains(&b[0]) && digits(&lext[1..]) {
        let n = (b[0] - b'r') as u64 * 100 + lext[1..].parse::<u64>().ok()? + 1;
        return part(Style::RarOld, 2, n, format!("{base}.rar"));
    }
    // name.z01 (split zip disks).
    if b.len() >= 3 && b[0] == b'z' && digits(&lext[1..]) {
        let n: u64 = lext[1..].parse().ok()?;
        return (n >= 1).then(|| Part {
            style: Style::ZipDisk,
            base: base.to_owned(),
            width: b.len() - 1,
            index: n,
            joined: format!("{base}.zip"),
        });
    }
    // name.7z.001 (any name with three digits), name.zip.01 / .0001.
    if digits(ext) && (ext.len() == 3 || (2..=4).contains(&ext.len()) && named_archive(base)) {
        return part(Style::Num, ext.len(), ext.parse().ok()?, base.to_owned());
    }
    // name.zip.part1
    if lext.len() > 4 && lext.starts_with("part") && digits(&lext[4..]) && named_archive(base) {
        return part(Style::NumPart, lext.len() - 4, lext[4..].parse().ok()?, base.to_owned());
    }
    // name.tar.gz.aa (split), but not name.tar.gz itself.
    if (2..=3).contains(&ext.len())
        && ext.bytes().all(|c| c.is_ascii_lowercase())
        && named_archive(base)
        && !named_archive(&lower)
    {
        let n = ext.bytes().fold(0u64, |n, c| n * 26 + (c - b'a') as u64);
        return part(Style::Alpha, ext.len(), n, base.to_owned());
    }
    None
}

/// The file name of part `index` in the style of `p`.
fn part_name(p: &Part, index: u64) -> String {
    let (base, w) = (&p.base, p.width);
    match p.style {
        Style::Num => format!("{base}.{index:0w$}"),
        Style::NumPart => format!("{base}.part{index:0w$}"),
        Style::Alpha => {
            let mut s = vec![b'a'; w];
            let mut n = index;
            for c in s.iter_mut().rev() {
                *c = b'a' + (n % 26) as u8;
                n /= 26;
            }
            format!("{base}.{}", String::from_utf8_lossy(&s))
        }
        Style::RarPart => format!("{base}.part{index:0w$}.rar"),
        Style::RarOld if index == 0 => format!("{base}.rar"),
        Style::RarOld => format!("{base}.{}{:02}", (b'r' + ((index - 1) / 100) as u8) as char, (index - 1) % 100),
        Style::ZipDisk if index == ZIP_LAST => format!("{base}.zip"),
        Style::ZipDisk => format!("{base}.z{index:02}"),
    }
}

/// The name a part stands for, when it is a part of a split archive (by
/// name alone, except that letter parts need an `.aa`):
/// `x.7z.002` → `x.7z`, `x.z01` → `x.zip`, `x.part2.rar` / `x.r00` → `x.rar`.
pub fn joined_name(path: &Path) -> Option<String> {
    let name = name_of(path);
    let p = parse(&name)?;
    if p.joined == name {
        return None;
    }
    if p.style == Style::Alpha {
        let dir = path.parent().unwrap_or(Path::new("."));
        find_ci(dir, &part_name(&p, 0))?;
    }
    Some(p.joined)
}

/// The set this file belongs to, if it is part of a split archive. A plain
/// `.zip` is the last part of a set when `name.z01` lies next to it, and a
/// plain `.rar` the first when `name.r00` does.
pub fn set_of(path: &Path) -> io::Result<Option<Set>> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = name_of(path);
    let Some(me) = parse(&name) else { return Ok(None) };
    // Every file next to it in the same style with the same base.
    let key = me.base.to_lowercase();
    let mut found: BTreeMap<u64, PathBuf> = BTreeMap::new();
    found.insert(me.index, path.to_path_buf());
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if let Some(p) = parse(&n)
                && p.style == me.style
                && p.base.to_lowercase() == key
                && (p.style != Style::Alpha || p.width == me.width)
                && e.path().is_file()
            {
                found.entry(p.index).or_insert_with(|| e.path());
            }
        }
    }
    let first = match me.style {
        Style::RarOld | Style::Alpha => 0,
        Style::Num if found.contains_key(&0) => 0,
        _ => 1,
    };
    match me.style {
        // A plain .zip or .rar on its own is no split archive.
        Style::ZipDisk if found.len() == 1 && me.index == ZIP_LAST => return Ok(None),
        Style::RarOld if found.len() == 1 && me.index == 0 => return Ok(None),
        Style::Alpha if !found.contains_key(&0) => return Ok(None),
        _ => {}
    }
    let last_numbered = found.range(..ZIP_LAST).next_back().map(|(k, _)| *k).unwrap_or(0);
    let mut parts = Vec::new();
    for i in first..=last_numbered.max(first) {
        match found.get(&i) {
            Some(p) => parts.push(p.clone()),
            None => return Err(missing(&part_name(&me, i))),
        }
    }
    let mode = match me.style {
        Style::ZipDisk => {
            match found.get(&ZIP_LAST) {
                Some(p) => parts.push(p.clone()),
                None => return Err(missing(&part_name(&me, ZIP_LAST))),
            }
            Mode::ZipDisks
        }
        Style::RarOld | Style::RarPart => Mode::Rar,
        _ => Mode::Concat,
    };
    Ok(Some(Set { parts, joined_name: me.joined, mode }))
}

fn missing(name: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("part \u{201c}{name}\u{201d} of this split archive is missing"))
}

/// `dir/name`, also when its case differs (Windows tools write `.Z01`).
fn find_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    let p = dir.join(name);
    if p.is_file() {
        return Some(p);
    }
    let want = name.to_lowercase();
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().to_lowercase() == want)
        .map(|e| e.path())
        .filter(|p| p.is_file())
}

/// The joined parts as one seekable stream: parts back to back, then for a
/// split zip the bytes up to its directory followed by the rewritten
/// directory.
pub struct Joined {
    files: Vec<(PathBuf, u64)>,
    /// Where each part starts in the joined parts.
    starts: Vec<u64>,
    open: Option<(usize, File)>,
    /// Bytes skipped at the very start (a split zip's spanning marker).
    skip: u64,
    /// Length of the part of the stream read from the files.
    data_len: u64,
    tail: Vec<u8>,
    pos: u64,
}

impl Joined {
    pub fn open(set: &Set) -> io::Result<Joined> {
        let mut files = Vec::new();
        let mut starts = Vec::new();
        let mut at = 0;
        for p in &set.parts {
            let len = std::fs::metadata(p)?.len();
            starts.push(at);
            at += len;
            files.push((p.clone(), len));
        }
        let mut j = Joined { files, starts, open: None, skip: 0, data_len: at, tail: Vec::new(), pos: 0 };
        if set.mode == Mode::ZipDisks {
            j.rewrite_zip()?;
        }
        Ok(j)
    }

    pub fn len(&self) -> u64 {
        self.data_len + self.tail.len() as u64
    }

    /// Read from the joined files at `at` (ignoring skip and tail).
    fn read_raw(&mut self, at: u64, buf: &mut [u8]) -> io::Result<usize> {
        let Some(k) = self.starts.iter().rposition(|&s| s <= at) else { return Ok(0) };
        let (path, len) = &self.files[k];
        let within = at - self.starts[k];
        if within >= *len {
            return Ok(0);
        }
        if self.open.as_ref().is_none_or(|(i, _)| *i != k) {
            self.open = Some((k, File::open(path)?));
        }
        let f = &mut self.open.as_mut().unwrap().1;
        f.seek(SeekFrom::Start(within))?;
        let n = buf.len().min((len - within) as usize);
        f.read(&mut buf[..n])
    }

    fn read_raw_exact(&mut self, mut at: u64, mut buf: &mut [u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = self.read_raw(at, buf)?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "split zip is cut short"));
            }
            at += n as u64;
            buf = &mut buf[n..];
        }
        Ok(())
    }

    /// Build the single-zip view of a split zip set.
    fn rewrite_zip(&mut self) -> io::Result<()> {
        let bad = |m: &str| io::Error::other(format!("not a valid split zip: {m}"));
        let total: u64 = self.files.iter().map(|f| f.1).sum();
        // Spanning marker "PK\x07\x08" (or "PK00") before the first entry.
        let mut sig = [0u8; 4];
        self.read_raw_exact(0, &mut sig)?;
        if sig == [b'P', b'K', 7, 8] || sig == [b'P', b'K', b'0', b'0'] {
            self.skip = 4;
        }
        // End of central directory record, in the last part.
        let last = self.files.len() - 1;
        let last_start = self.starts[last];
        let last_len = self.files[last].1;
        let n = last_len.min(65_557 + 20) as usize;
        let mut end = vec![0u8; n];
        self.read_raw_exact(last_start + last_len - n as u64, &mut end)?;
        let e = (0..=n.saturating_sub(22)).rev().find(|&i| end[i..i + 4] == [0x50, 0x4b, 0x05, 0x06]).ok_or_else(|| bad("no end record"))?;
        let r16 = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as u64;
        let r32 = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as u64;
        let r64 = |b: &[u8], o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let eocd = end[e..].to_vec();
        let mut disks = r16(&eocd, 4) + 1;
        let mut cd_disk = r16(&eocd, 6);
        let mut entries = r16(&eocd, 10);
        let mut cd_size = r32(&eocd, 12);
        let mut cd_off = r32(&eocd, 16);
        // Zip64: the locator sits right before the end record.
        let mut z64: Option<Vec<u8>> = None;
        if e >= 20 && end[e - 20..e - 16] == [0x50, 0x4b, 0x06, 0x07] {
            let loc = &end[e - 20..e];
            let disk = r32(loc, 4) as usize;
            let off = r64(loc, 8);
            disks = r32(loc, 16);
            let at = *self.starts.get(disk).ok_or_else(|| bad("zip64 disk"))? + off;
            let mut rec = vec![0u8; 56];
            self.read_raw_exact(at, &mut rec)?;
            if rec[..4] != [0x50, 0x4b, 0x06, 0x06] {
                return Err(bad("zip64 end record"));
            }
            cd_disk = r32(&rec, 20);
            entries = r64(&rec, 32);
            cd_size = r64(&rec, 40);
            cd_off = r64(&rec, 48);
            z64 = Some(rec);
        }
        let found = self.files.len() as u64;
        if disks > found {
            let last = &self.files[self.files.len() - 1].0;
            let base = last.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return Err(missing(&format!("{base}.z{:02}", found)));
        }
        let starts = self.starts.clone();
        let disk_at = |d: u64| -> io::Result<u64> {
            Ok(*starts.get(d as usize).ok_or_else(|| bad("disk number"))?)
        };
        let cd_at = disk_at(cd_disk)? + cd_off;
        if cd_at + cd_size > total {
            return Err(bad("directory past the end"));
        }
        let mut cd = vec![0u8; cd_size as usize];
        self.read_raw_exact(cd_at, &mut cd)?;
        // Fix every entry's disk and local header offset.
        let skip = self.skip;
        let mut i = 0usize;
        for _ in 0..entries {
            if i + 46 > cd.len() || cd[i..i + 4] != [0x50, 0x4b, 0x01, 0x02] {
                return Err(bad("directory entry"));
            }
            let name_len = r16(&cd, i + 28) as usize;
            let extra_len = r16(&cd, i + 30) as usize;
            let comment_len = r16(&cd, i + 32) as usize;
            let usize32 = r32(&cd, i + 20) == 0xFFFF_FFFF;
            let csize32 = r32(&cd, i + 24) == 0xFFFF_FFFF;
            let mut disk = r16(&cd, i + 34);
            let mut off = r32(&cd, i + 42);
            // Where the values sit in a zip64 extra field, if they do.
            let mut off_slot = None;
            let mut disk_slot = None;
            let mut x = i + 46 + name_len;
            let xend = x + extra_len;
            while x + 4 <= xend.min(cd.len()) {
                let id = r16(&cd, x);
                let len = r16(&cd, x + 2) as usize;
                if id == 1 {
                    let mut p = x + 4;
                    if usize32 { p += 8; }
                    if csize32 { p += 8; }
                    if off == 0xFFFF_FFFF && p + 8 <= x + 4 + len {
                        off = r64(&cd, p);
                        off_slot = Some(p);
                        p += 8;
                    }
                    if disk == 0xFFFF && p + 4 <= x + 4 + len {
                        disk = r32(&cd, p);
                        disk_slot = Some(p);
                    }
                }
                x += 4 + len;
            }
            let new_off = disk_at(disk)? + off - skip;
            match off_slot {
                Some(p) => cd[p..p + 8].copy_from_slice(&new_off.to_le_bytes()),
                None if new_off < 0xFFFF_FFFF => cd[i + 42..i + 46].copy_from_slice(&(new_off as u32).to_le_bytes()),
                None => return Err(bad("an entry lies past 4 GB without zip64 data")),
            }
            match disk_slot {
                Some(p) => cd[p..p + 4].copy_from_slice(&0u32.to_le_bytes()),
                None => cd[i + 34..i + 36].copy_from_slice(&0u16.to_le_bytes()),
            }
            i += 46 + name_len + extra_len + comment_len;
        }
        // The stream: data up to the old directory, then the new one.
        self.data_len = cd_at - skip;
        let new_cd_off = self.data_len;
        let mut tail = cd;
        if let Some(mut rec) = z64 {
            let rec_at = new_cd_off + tail.len() as u64;
            rec[16..20].copy_from_slice(&0u32.to_le_bytes());
            rec[20..24].copy_from_slice(&0u32.to_le_bytes());
            rec[24..32].copy_from_slice(&entries.to_le_bytes());
            rec[48..56].copy_from_slice(&new_cd_off.to_le_bytes());
            tail.extend_from_slice(&rec);
            tail.extend_from_slice(&[0x50, 0x4b, 0x06, 0x07]);
            tail.extend_from_slice(&0u32.to_le_bytes());
            tail.extend_from_slice(&rec_at.to_le_bytes());
            tail.extend_from_slice(&1u32.to_le_bytes());
        }
        let mut eocd = eocd[..22].to_vec();
        eocd[4..8].copy_from_slice(&[0, 0, 0, 0]);
        let e16 = if entries >= 0xFFFF { 0xFFFF } else { entries as u16 };
        eocd[8..10].copy_from_slice(&e16.to_le_bytes());
        eocd[10..12].copy_from_slice(&e16.to_le_bytes());
        let off32 = if new_cd_off >= 0xFFFF_FFFF { 0xFFFF_FFFF } else { new_cd_off as u32 };
        eocd[16..20].copy_from_slice(&off32.to_le_bytes());
        eocd[20..22].copy_from_slice(&[0, 0]);
        tail.extend_from_slice(&eocd);
        self.tail = tail;
        Ok(())
    }
}

impl Read for Joined {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let pos = self.pos;
        let n = if pos < self.data_len {
            let want = buf.len().min((self.data_len - pos) as usize);
            self.read_raw(pos + self.skip, &mut buf[..want])?
        } else {
            let t = (pos - self.data_len) as usize;
            if t >= self.tail.len() {
                return Ok(0);
            }
            let n = buf.len().min(self.tail.len() - t);
            buf[..n].copy_from_slice(&self.tail[t..t + n]);
            n
        };
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Joined {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::End(d) => self.len() as i128 + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if p < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(joined_name(Path::new("a.7z.002")).as_deref(), Some("a.7z"));
        assert_eq!(joined_name(Path::new("a.Z01")).as_deref(), Some("a.zip"));
        assert_eq!(joined_name(Path::new("a.zip")), None);
        assert_eq!(joined_name(Path::new("a.000")).as_deref(), Some("a"));
        assert_eq!(joined_name(Path::new("a.part2.rar")).as_deref(), Some("a.rar"));
        assert_eq!(joined_name(Path::new("a.PART01.RAR")).as_deref(), Some("a.RAR"));
        assert_eq!(joined_name(Path::new("a.r00")).as_deref(), Some("a.rar"));
        assert_eq!(joined_name(Path::new("a.s05")).as_deref(), Some("a.rar"));
        assert_eq!(joined_name(Path::new("a.rar")), None);
        assert_eq!(joined_name(Path::new("a.zip.01")).as_deref(), Some("a.zip"));
        assert_eq!(joined_name(Path::new("a.7z.0003")).as_deref(), Some("a.7z"));
        assert_eq!(joined_name(Path::new("a.zip.part2")).as_deref(), Some("a.zip"));
        // Only after an archive name: these are no parts.
        assert_eq!(joined_name(Path::new("Episode.01")), None);
        assert_eq!(joined_name(Path::new("notes.part2")), None);
        assert_eq!(joined_name(Path::new("photos.tar.gz")), None);
        let p = parse("a.s05").unwrap();
        assert_eq!(part_name(&p, p.index), "a.s05");
        let p = parse("a.part007.rar").unwrap();
        assert_eq!(part_name(&p, 8), "a.part008.rar");
        let p = parse("x.zip.ab").unwrap();
        assert_eq!((p.index, part_name(&p, 27)), (1, "x.zip.bb".to_owned()));
    }

    #[test]
    fn sets_by_style() {
        let d = std::env::temp_dir().join(format!("cb-vol-sets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let touch = |n: &str| std::fs::write(d.join(n), n).unwrap();
        let names = |s: Set| s.parts.iter().map(|p| name_of(p)).collect::<Vec<_>>().join(" ");
        for n in ["o.rar", "o.r00", "o.r01", "n.part1.rar", "n.part2.rar", "z.tar.gz.000", "z.tar.gz.001", "s.zip.aa", "s.zip.ab", "s.zip.ac"] {
            touch(n);
        }
        let set = set_of(&d.join("o.r01")).unwrap().unwrap();
        assert_eq!((set.mode, names(set)), (Mode::Rar, "o.rar o.r00 o.r01".to_owned()));
        let set = set_of(&d.join("n.part2.rar")).unwrap().unwrap();
        assert_eq!((set.mode, names(set)), (Mode::Rar, "n.part1.rar n.part2.rar".to_owned()));
        let set = set_of(&d.join("z.tar.gz.001")).unwrap().unwrap();
        assert_eq!((set.mode, names(set)), (Mode::Concat, "z.tar.gz.000 z.tar.gz.001".to_owned()));
        let set = set_of(&d.join("s.zip.ac")).unwrap().unwrap();
        assert_eq!(names(set), "s.zip.aa s.zip.ab s.zip.ac");
        touch("plain.rar");
        assert_eq!(set_of(&d.join("plain.rar")).unwrap(), None);
        // Gaps and a missing first part.
        touch("n.part4.rar");
        assert!(set_of(&d.join("n.part1.rar")).unwrap_err().to_string().contains("n.part3.rar"));
        std::fs::remove_file(d.join("o.rar")).unwrap();
        assert!(set_of(&d.join("o.r00")).unwrap_err().to_string().contains("o.rar"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn numbered_parts_join() {
        let d = std::env::temp_dir().join(format!("cb-vol-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let data: Vec<u8> = (0..2500u32).map(|i| (i % 251) as u8).collect();
        for (k, chunk) in data.chunks(1000).enumerate() {
            std::fs::write(d.join(format!("x.bin.{:03}", k + 1)), chunk).unwrap();
        }
        let set = set_of(&d.join("x.bin.002")).unwrap().unwrap();
        assert_eq!(set.parts.len(), 3);
        let mut j = Joined::open(&set).unwrap();
        let mut all = Vec::new();
        j.read_to_end(&mut all).unwrap();
        assert_eq!(all, data);
        j.seek(SeekFrom::Start(995)).unwrap();
        let mut b = [0u8; 10];
        j.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &data[995..1005]);
        std::fs::remove_file(d.join("x.bin.002")).unwrap();
        assert!(set_of(&d.join("x.bin.001")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
