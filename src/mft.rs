//! How big all folders of an NTFS drive are, read from its file table (MFT)
//! in one go instead of folder by folder. The table has a record for every
//! file with its name, its size and the folder it is in. Reading it takes
//! administrator rights, so this runs in the helper (see `elevate`).
//!
//! Only reads. The layout is the publicly documented one of NTFS 3.x.

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read, Seek, SeekFrom};

use crate::usage::{Builder, Tree};

/// The record of the top folder.
const ROOT: usize = 5;
/// The record listing bad clusters: it claims the size of the whole drive.
const BAD_CLUSTERS: usize = 8;
const CHUNK: u64 = 4 << 20;
const NONE: u32 = u32::MAX;

const USED: u8 = 1;
const DIR: u8 = 2;

const FILE_NAME: u32 = 0x30;
const DATA: u32 = 0x80;
const END: u32 = 0xFFFF_FFFF;

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

fn num<const N: usize>(b: &[u8], at: usize) -> Option<[u8; N]> {
    b.get(at..at + N)?.try_into().ok()
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    num(b, at).map(u16::from_le_bytes)
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    num(b, at).map(u32::from_le_bytes)
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    num(b, at).map(u64::from_le_bytes)
}

/// The number of a record, without the count of how often it was used.
fn record_of(reference: u64) -> u32 {
    u32::try_from(reference & 0xFFFF_FFFF_FFFF).unwrap_or(NONE)
}

/// Reads a drive ("C"). `told` gets what is done and what there is, and
/// returns false to stop.
#[cfg(windows)]
pub fn read_drive(drive: &str, told: impl FnMut(u64, u64) -> bool) -> io::Result<Tree> {
    if drive.len() != 1 || !drive.as_bytes()[0].is_ascii_alphabetic() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let volume = format!(r"\\.\{drive}:");
    // What Windows has changed but not written yet wouldn't be seen.
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&volume) {
        let _ = f.sync_all();
    }
    read(std::fs::File::open(&volume)?, told)
}

#[cfg(not(windows))]
pub fn read_drive(_drive: &str, _told: impl FnMut(u64, u64) -> bool) -> io::Result<Tree> {
    Err(io::ErrorKind::Unsupported.into())
}

/// A piece of the table on the drive: where, and how long, in bytes.
type Piece = (u64, u64);

/// Takes the marks out of a record that show whether it was written whole.
fn mend(r: &mut [u8]) -> Option<()> {
    if r.get(..4)? != b"FILE" {
        return None;
    }
    let (at, n) = (u16_at(r, 4)? as usize, u16_at(r, 6)? as usize);
    let parts = n.checked_sub(1).filter(|p| *p > 0)?;
    let size = r.len() / parts;
    let mark = u16_at(r, at)?;
    for k in 1..=parts {
        let end = (k * size).checked_sub(2)?;
        let real: [u8; 2] = num(r, at + 2 * k)?;
        if u16_at(r, end)? != mark {
            return None;
        }
        r[end..end + 2].copy_from_slice(&real);
    }
    Some(())
}

struct Attribute<'a> {
    kind: u32,
    named: bool,
    resident: bool,
    all: &'a [u8],
}

impl<'a> Attribute<'a> {
    /// The value, if it is right here.
    fn value(&self) -> Option<&'a [u8]> {
        let (len, at) = (u32_at(self.all, 0x10)? as usize, u16_at(self.all, 0x14)? as usize);
        self.all.get(at..at.checked_add(len)?).filter(|_| self.resident)
    }

    /// What the data takes up; only the first part of it knows.
    fn size(&self) -> Option<u64> {
        if self.resident {
            return u32_at(self.all, 0x10).map(u64::from);
        }
        if u64_at(self.all, 0x10)? != 0 {
            return None;
        }
        let holes = u16_at(self.all, 0x0C)? & 0x80FF != 0;
        let real = u64_at(self.all, 0x30)?;
        // Compressed data and data with holes says what it takes for real.
        Some(if holes { real.min(u64_at(self.all, 0x40)?) } else { real })
    }

    /// Where the data is, and which cluster of it that starts with.
    fn pieces(&self, cluster: u64) -> Option<(u64, Vec<Piece>)> {
        let first = u64_at(self.all, 0x10)?;
        let mut b = self.all.get(u16_at(self.all, 0x20)? as usize..).filter(|_| !self.resident)?;
        let mut at = 0i64;
        let mut out = Vec::new();
        while let Some(&head) = b.first().filter(|h| **h != 0) {
            let (l, o) = ((head & 15) as usize, (head >> 4) as usize);
            if l > 8 || o == 0 || o > 8 {
                return None;
            }
            let (len, off) = (b.get(1..1 + l)?, b.get(1 + l..1 + l + o)?);
            let len = len.iter().rev().fold(0u64, |n, b| n << 8 | *b as u64);
            let sign = if off[o - 1] & 0x80 != 0 { -1i64 } else { 0 };
            at = at.checked_add(off.iter().rev().fold(sign, |n, b| n << 8 | *b as i64))?;
            out.push((u64::try_from(at).ok()?.checked_mul(cluster)?, len.checked_mul(cluster)?));
            b = &b[1 + l + o..];
        }
        Some((first, out))
    }
}

fn attributes(r: &[u8]) -> impl Iterator<Item = Attribute<'_>> {
    let mut at = u16_at(r, 0x14).unwrap_or(0) as usize;
    std::iter::from_fn(move || {
        let kind = u32_at(r, at).filter(|k| *k != END)?;
        let len = u32_at(r, at + 4)? as usize;
        let all = r.get(at..at.checked_add(len)?).filter(|a| a.len() >= 0x18)?;
        at += len;
        Some(Attribute { kind, named: all[9] != 0, resident: all[8] == 0, all })
    })
}

/// What is known about the files, by the number of their record.
struct Table {
    parent: Vec<u32>,
    bytes: Vec<u64>,
    flags: Vec<u8>,
    /// Where the name is in `names`.
    name: Vec<(u64, u16)>,
    names: Vec<u8>,
}

impl Table {
    fn new(n: usize) -> Self {
        Self { parent: vec![NONE; n], bytes: vec![0; n], flags: vec![0; n], name: vec![(0, 0); n], names: Vec::new() }
    }

    /// Takes in a record. Returns where more of the table itself is, if it
    /// says so.
    fn add(&mut self, at: usize, r: &mut [u8], cluster: u64) -> Option<(u64, Vec<Piece>)> {
        mend(r)?;
        let flags = u16_at(r, 0x16)?;
        if flags & 1 == 0 {
            return None;
        }
        // What doesn't fit in a file's record goes on in others.
        let base = match u64_at(r, 0x20)? {
            0 => at,
            b => record_of(b) as usize,
        };
        if base >= self.flags.len() {
            return None;
        }
        if base == at {
            self.flags[at] |= USED | if flags & 2 != 0 { DIR } else { 0 };
        }
        let mut more = None;
        for a in attributes(r) {
            if a.kind == FILE_NAME
                && let Some(v) = a.value()
            {
                self.name(base, v);
            } else if a.kind == DATA {
                if base == 0 && !a.named && let Some(p) = a.pieces(cluster) {
                    more = Some(p);
                }
                if base != BAD_CLUSTERS {
                    self.bytes[base] = self.bytes[base].saturating_add(a.size().unwrap_or(0));
                }
            }
        }
        more
    }

    fn name(&mut self, k: usize, v: &[u8]) -> Option<()> {
        // A file with several names counts where the first one is. The short
        // names for DOS are left out.
        const DOS: u8 = 2;
        if self.parent[k] != NONE || *v.get(0x41)? == DOS {
            return None;
        }
        let chars = v.get(0x42..0x42 + 2 * *v.get(0x40)? as usize)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
        let start = self.names.len();
        for c in char::decode_utf16(chars) {
            let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
            self.names.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
        self.name[k] = (start as u64, (self.names.len() - start) as u16);
        self.parent[k] = record_of(u64_at(v, 0)?);
        Some(())
    }

    fn tree(self) -> Option<Tree> {
        let n = self.flags.len();
        if n <= ROOT || self.flags[ROOT] & DIR == 0 {
            return None;
        }
        // What is in each folder, as chains.
        let (mut first, mut next) = (vec![NONE; n], vec![NONE; n]);
        for k in (0..n).filter(|&k| k != ROOT && self.flags[k] & USED != 0) {
            if let Some(f) = first.get_mut(self.parent[k] as usize) {
                next[k] = std::mem::replace(f, k as u32);
            }
        }
        let mut b = Builder::new();
        let mut waiting = vec![(ROOT as u32, 0u32)];
        while let Some((folder, node)) = waiting.pop() {
            let mut k = first[folder as usize];
            while k != NONE {
                let i = k as usize;
                let (at, len) = self.name[i];
                let name = &self.names[at as usize..at as usize + len as usize];
                if self.flags[i] & DIR != 0 {
                    waiting.push((k, b.folder(node, name)?));
                } else {
                    b.file(node, name, self.bytes[i]);
                }
                k = next[i];
            }
        }
        Some(b.finish())
    }
}

/// Reads the table of an NTFS drive.
pub fn read(mut drive: impl Read + Seek, mut told: impl FnMut(u64, u64) -> bool) -> io::Result<Tree> {
    let mut boot = vec![0u8; 4096];
    drive.seek(SeekFrom::Start(0))?;
    drive.read_exact(&mut boot)?;
    if &boot[3..11] != b"NTFS    " {
        return Err(bad("not an NTFS drive"));
    }
    let sector = u16::from_le_bytes([boot[0x0B], boot[0x0C]]) as u64;
    // Small numbers as they are, big ones as powers of two.
    let power = |n: u8| 1u64.checked_shl(n.wrapping_neg() as u32).filter(|p| *p <= 1 << 21);
    let cluster = match boot[0x0D] {
        n @ 1..=128 => Some(n as u64),
        n => power(n),
    }
    .and_then(|n| n.checked_mul(sector));
    let cluster = cluster.filter(|c| (512..=2 << 20).contains(c) && c.is_power_of_two()).ok_or_else(|| bad("cluster size"))?;
    let size = match boot[0x40] {
        n @ 1..=127 => Some(n as u64 * cluster),
        n => power(n),
    };
    let size = size.filter(|s| (1024..=65536).contains(s) && s.is_power_of_two()).ok_or_else(|| bad("record size"))?;
    let start = u64_at(&boot, 0x30).and_then(|c| c.checked_mul(cluster)).ok_or_else(|| bad("table"))?;

    // The first record is the table itself.
    let block = size.max(cluster).max(4096);
    let mut first = vec![0u8; block as usize];
    drive.seek(SeekFrom::Start(start))?;
    drive.read_exact(&mut first)?;
    let r = &mut first[..size as usize];
    mend(r).ok_or_else(|| bad("first record"))?;
    let data = attributes(r).find(|a| a.kind == DATA && !a.named).ok_or_else(|| bad("table data"))?;
    let all = u64_at(data.all, 0x30).filter(|_| !data.resident).ok_or_else(|| bad("table size"))?;
    // On a very full or old drive the table is in so many pieces that its
    // record has room only for some. The others are in records found on the way.
    let mut found: BTreeMap<u64, Vec<Piece>> = BTreeMap::new();
    let (at, pieces) = data.pieces(cluster).ok_or_else(|| bad("table pieces"))?;
    found.insert(at, pieces);

    let n = usize::try_from(all / size).ok().filter(|n| *n < NONE as usize).ok_or_else(|| bad("table size"))?;
    let mut table = Table::new(n);
    // Bytes of the table read so far, and a record that continues in the next piece.
    let mut done = 0u64;
    let mut buf: Vec<u8> = Vec::new();
    let mut at = 0usize;
    while done < all {
        let mut pieces: VecDeque<Piece> = found.remove(&(done / cluster)).ok_or_else(|| bad("part of the table is missing"))?.into();
        if pieces.iter().all(|p| p.1 == 0) {
            return Err(bad("empty part of the table"));
        }
        while let Some((from, len)) = pieces.pop_front().filter(|_| done < all) {
            let now = len.min(CHUNK);
            if len > now {
                pieces.push_front((from + now, len - now));
            }
            let kept = buf.len();
            buf.resize(kept + now as usize, 0);
            drive.seek(SeekFrom::Start(from))?;
            drive.read_exact(&mut buf[kept..])?;
            done += now;
            let whole = buf.len() - buf.len() % size as usize;
            for r in buf[..whole].chunks_exact_mut(size as usize) {
                if at < n
                    && let Some((vcn, p)) = table.add(at, r, cluster)
                    && vcn > 0
                {
                    found.insert(vcn, p);
                }
                at += 1;
            }
            buf.drain(..whole);
            if !told(done.min(all), all) {
                return Err(io::ErrorKind::Interrupted.into());
            }
        }
    }
    table.tree().ok_or_else(|| bad("no top folder"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small drive made with mkntfs and filled through ntfs-3g: see
    /// tests/data/ntfs/make.sh for what is on it.
    #[test]
    fn a_drive_is_read_from_its_table() {
        let z = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/ntfs/small.img.gz")).unwrap();
        let mut img = Vec::new();
        flate2::read::GzDecoder::new(&z[..]).read_to_end(&mut img).unwrap();
        let mut calls = 0;
        let t = read(io::Cursor::new(&img), |done, all| {
            calls += 1;
            done <= all
        })
        .unwrap();
        assert!(calls > 0);
        let under = |k: u32, name: &str| t.kids(k).find(|&x| t.label(x) == name).unwrap_or_else(|| panic!("{name}"));
        let docs = under(0, "Documents");
        // 300 small files of 3 bytes, kept in their records, and one of 70,000.
        assert_eq!((t.bytes(docs), t.files(docs)), (300 * 3 + 70_000, 301));
        let deep = under(under(docs, "Ünïcode and a name that is too long for DOS"), "deep");
        assert_eq!((t.bytes(deep), t.files(deep)), (70_000, 1));
        // A file of 64 MB that is a hole but for its first 64 KB.
        let holes = under(0, "holes");
        assert!(t.bytes(holes) >= 65_536 && t.bytes(holes) < 1 << 20, "{}", t.bytes(holes));
        // A file with two names counts once.
        assert_eq!(t.bytes(under(0, "once")) + t.bytes(under(0, "twice")), 50_000);
        // Deleted folders are gone, and the whole fits on the drive.
        assert!(t.kids(0).all(|k| t.label(k) != "deleted"));
        assert!(t.bytes(0) < img.len() as u64, "{}", t.bytes(0));
        assert!(read(io::Cursor::new(&img), |_, _| false).is_err());
    }

    #[test]
    fn broken_tables_are_refused() {
        assert!(read(io::Cursor::new(vec![0u8; 1 << 16]), |_, _| true).is_err());
        let mut boot = vec![0u8; 1 << 16];
        boot[3..11].copy_from_slice(b"NTFS    ");
        for (k, b) in [(0x0B, 0), (0x0C, 2), (0x0D, 8), (0x40, 0xF6), (0x30, 4)] {
            boot[k] = b;
        }
        assert!(read(io::Cursor::new(boot), |_, _| true).is_err());
        assert!(read_drive("C:\\x", |_, _| true).is_err());
    }

    /// The same folder both ways, on the real drive. Needs administrator
    /// rights, which the runners of the build have.
    #[cfg(windows)]
    #[test]
    fn the_table_agrees_with_the_folders() {
        let dir = std::env::temp_dir().canonicalize().unwrap().join(format!("cb-mft-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for k in 0..40usize {
            let d = dir.join(format!("folder {}", k % 7));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join(format!("file {k}")), vec![k as u8; k * k * 1500]).unwrap();
        }
        let s = dir.to_string_lossy().into_owned();
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
        let t = std::time::Instant::now();
        let tree = match read_drive(&s[..1], |_, _| true) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return println!("not an administrator"),
            r => r.unwrap(),
        };
        println!("{} files, {} bytes in {:?}", tree.files(0), tree.bytes(0), t.elapsed());
        let scan = crate::usage::Scan { root: s[..3].into(), when: std::time::SystemTime::now(), admin: true, capacity: 0, hidden: 0, tree };
        let real = crate::usage::crawl(&dir, 4, &Default::default()).unwrap().unwrap();
        let k = scan.node(std::path::Path::new(s)).expect("the folder is in the table");
        assert_eq!((scan.tree.bytes(k), scan.tree.files(k)), (real.bytes(0), real.files(0)));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
