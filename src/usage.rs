//! What fills a drive: how big every folder is, kept from the last scan for
//! the folder sizes in the lists, the drive map, and to tell which folders
//! grew since an earlier scan.
//!
//! A drive is read folder by folder (`crawl`), or, on a Windows drive with
//! administrator rights, from its file table in one go (`mft`).
//!
//! Sizes are what the files hold, except where they take less room on the
//! drive: files kept in the cloud only, compressed ones and ones with holes.

use std::collections::HashMap;
#[cfg(unix)]
use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::index::{os_bytes, os_string};

/// Files this big are kept one by one; smaller ones only add to their folder.
pub const BIG: u64 = 10 << 20;
/// Older scans keep only folders from this size on, and no files.
const SLIM: u64 = 1 << 20;
/// Scans kept per drive.
const KEEP: usize = 12;
/// A folder that grew less isn't worth telling.
const GREW: i64 = 10 << 20;

const DIR: u8 = 1;
/// A folder that could not be read.
const UNREAD: u8 = 2;
const GONE: u8 = 4;

const MAGIC: &[u8; 8] = b"CBUSAGE1";

/// Puts a tree together. A folder comes before what is in it; 0 is the root.
pub struct Builder {
    parent: Vec<u32>,
    /// Of the files in it that are not kept one by one.
    bytes: Vec<u64>,
    files: Vec<u32>,
    flags: Vec<u8>,
    off: Vec<u32>,
    pool: Vec<u8>,
}

impl Builder {
    pub fn new() -> Self {
        Self { parent: vec![0], bytes: vec![0], files: vec![0], flags: vec![DIR], off: vec![0, 0], pool: Vec::new() }
    }

    fn add(&mut self, parent: u32, name: &[u8], flags: u8, bytes: u64, files: u32) -> Option<u32> {
        let id = u32::try_from(self.parent.len()).ok()?;
        let end = u32::try_from(self.pool.len() + name.len()).ok()?;
        self.pool.extend_from_slice(name);
        self.off.push(end);
        self.parent.push(parent);
        self.bytes.push(bytes);
        self.files.push(files);
        self.flags.push(flags);
        Some(id)
    }

    pub fn folder(&mut self, parent: u32, name: &[u8]) -> Option<u32> {
        self.add(parent, name, DIR, 0, 0)
    }

    pub fn file(&mut self, parent: u32, name: &[u8], bytes: u64) {
        if bytes < BIG || self.add(parent, name, 0, bytes, 1).is_none() {
            self.more(parent, bytes, 1);
        }
    }

    /// Files that only add to their folder.
    fn more(&mut self, folder: u32, bytes: u64, files: u32) {
        let k = folder as usize;
        self.bytes[k] = self.bytes[k].saturating_add(bytes);
        self.files[k] = self.files[k].saturating_add(files);
    }

    fn unread(&mut self, folder: u32) {
        self.flags[folder as usize] |= UNREAD;
    }

    /// Adds everything up, and puts what is in a folder next to each other,
    /// the biggest first.
    pub fn finish(mut self) -> Tree {
        let n = self.parent.len();
        for k in (1..n).rev() {
            let (b, f) = (self.bytes[k], self.files[k]);
            self.more(self.parent[k], b, f);
        }
        let mut count = vec![0u32; n];
        self.parent[1..].iter().for_each(|&p| count[p as usize] += 1);
        let mut start = Vec::with_capacity(n);
        let mut at = 0u32;
        for c in &count {
            start.push(at);
            at += c;
        }
        let mut list = vec![0u32; n - 1];
        let mut fill = start.clone();
        for k in 1..n {
            let f = &mut fill[self.parent[k] as usize];
            list[*f as usize] = k as u32;
            *f += 1;
        }
        let mut t = Tree::with_capacity(n, self.pool.len());
        // Old numbers in their new order; a folder's own comes before its contents.
        let mut order = vec![0u32];
        let mut next = 0;
        while next < order.len() {
            let k = order[next] as usize;
            let (a, c) = (start[k] as usize, count[k] as usize);
            let kids = &mut list[a..a + c];
            kids.sort_by_key(|&x| std::cmp::Reverse(self.bytes[x as usize]));
            t.push(&self.pool[self.off[k] as usize..self.off[k + 1] as usize], self.flags[k], self.bytes[k], self.files[k], order.len() as u32, c as u32);
            t.parent[order.len()..order.len() + c].fill(next as u32);
            order.extend_from_slice(kids);
            next += 1;
        }
        t.look_up();
        t
    }
}

/// Every folder of a drive with what it holds in all, and its big files.
/// Node 0 is the drive.
#[derive(Clone, Default)]
pub struct Tree {
    parent: Vec<u32>,
    first: Vec<u32>,
    kids: Vec<u32>,
    bytes: Vec<u64>,
    files: Vec<u32>,
    flags: Vec<u8>,
    off: Vec<u32>,
    pool: Vec<u8>,
    /// Folders, by the one they are in and the hash of their name.
    lookup: HashMap<(u32, u64), u32>,
}

/// Names on Windows are the same in any case.
fn hash(name: &[u8]) -> u64 {
    name.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        let b = if cfg!(windows) { b.to_ascii_lowercase() } else { *b };
        (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn same(a: &[u8], b: &[u8]) -> bool {
    if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
}

impl Tree {
    fn with_capacity(n: usize, pool: usize) -> Self {
        let mut off = Vec::with_capacity(n + 1);
        off.push(0);
        Self {
            parent: vec![0; n],
            first: Vec::with_capacity(n),
            kids: Vec::with_capacity(n),
            bytes: Vec::with_capacity(n),
            files: Vec::with_capacity(n),
            flags: Vec::with_capacity(n),
            off,
            pool: Vec::with_capacity(pool),
            lookup: HashMap::new(),
        }
    }

    fn push(&mut self, name: &[u8], flags: u8, bytes: u64, files: u32, first: u32, kids: u32) {
        self.pool.extend_from_slice(name);
        self.off.push(self.pool.len() as u32);
        self.flags.push(flags);
        self.bytes.push(bytes);
        self.files.push(files);
        self.first.push(first);
        self.kids.push(kids);
    }

    fn look_up(&mut self) {
        let dirs = (1..self.len() as u32).filter(|&k| self.is_dir(k));
        self.lookup = dirs.map(|k| ((self.parent[k as usize], hash(self.name(k))), k)).collect();
    }

    pub fn len(&self) -> usize {
        self.first.len()
    }

    fn name(&self, k: u32) -> &[u8] {
        &self.pool[self.off[k as usize] as usize..self.off[k as usize + 1] as usize]
    }

    pub fn label(&self, k: u32) -> String {
        String::from_utf8_lossy(self.name(k)).into_owned()
    }

    pub fn is_dir(&self, k: u32) -> bool {
        self.flags[k as usize] & DIR != 0
    }

    pub fn bytes(&self, k: u32) -> u64 {
        self.bytes[k as usize]
    }

    /// How many files are in it, in all.
    pub fn files(&self, k: u32) -> u32 {
        self.files[k as usize]
    }

    /// What is in a folder: its folders and big files, the biggest first.
    pub fn kids(&self, k: u32) -> impl Iterator<Item = u32> + '_ {
        let a = self.first[k as usize];
        (a..a + self.kids[k as usize]).filter(|&k| self.flags[k as usize] & GONE == 0)
    }

    /// The files directly in a folder that are too small to be kept one by
    /// one: their size, and how many.
    pub fn small(&self, k: u32) -> (u64, u32) {
        let (b, f) = self.kids(k).fold((0u64, 0u32), |(b, f), k| (b + self.bytes(k), f + self.files(k)));
        (self.bytes(k).saturating_sub(b), self.files(k).saturating_sub(f))
    }

    /// It could not be read, so its size isn't known.
    pub fn closed(&self, k: u32) -> bool {
        self.flags[k as usize] & UNREAD != 0
    }

    pub fn unread(&self) -> usize {
        self.flags.iter().filter(|f| *f & UNREAD != 0).count()
    }

    fn folder_in(&self, k: u32, name: &[u8]) -> Option<u32> {
        let &d = self.lookup.get(&(k, hash(name)))?;
        (same(self.name(d), name) && self.flags[d as usize] & GONE == 0).then_some(d)
    }

    /// The folder at `p`, a path below the root.
    fn find(&self, p: &Path) -> Option<u32> {
        p.components().try_fold(0, |k, c| self.folder_in(k, &os_bytes(c.as_os_str())))
    }

    /// Path of a node below the root.
    fn path(&self, mut k: u32) -> PathBuf {
        let mut parts = Vec::new();
        while k != 0 {
            parts.push(os_string(self.name(k)));
            k = self.parent[k as usize];
        }
        parts.iter().rev().collect()
    }

    /// Something in it is deleted.
    fn remove(&mut self, p: &Path) {
        let Some(name) = p.file_name() else { return };
        let Some(dir) = self.find(p.parent().unwrap_or(Path::new(""))) else { return };
        let Some(k) = self.kids(dir).find(|&k| same(self.name(k), &os_bytes(name))) else { return };
        self.flags[k as usize] |= GONE;
        let (b, f) = (self.bytes(k), self.files(k));
        let mut up = k;
        while up != 0 {
            up = self.parent[up as usize];
            let u = up as usize;
            self.bytes[u] = self.bytes[u].saturating_sub(b);
            self.files[u] = self.files[u].saturating_sub(f);
        }
    }

    /// Only the folders that count, for comparing with later.
    fn slim(&self) -> Tree {
        let mut b = Builder::new();
        let mut new = vec![u32::MAX; self.len()];
        new[0] = 0;
        for k in 0..self.len() as u32 {
            let at = new[k as usize];
            if at == u32::MAX {
                continue;
            }
            let (mut bytes, mut files) = (self.bytes(k), self.files(k));
            for c in self.kids(k).filter(|&c| self.is_dir(c) && self.bytes(c) >= SLIM) {
                if let Some(n) = b.folder(at, self.name(c)) {
                    new[c as usize] = n;
                    bytes = bytes.saturating_sub(self.bytes(c));
                    files = files.saturating_sub(self.files(c));
                }
            }
            b.more(at, bytes, files);
        }
        b.finish()
    }

    pub fn write(&self, out: impl Write) -> io::Result<()> {
        let mut z = io::BufWriter::new(flate2::write::ZlibEncoder::new(out, flate2::Compression::fast()));
        z.write_all(&(self.len() as u32).to_le_bytes())?;
        for k in 0..self.len() {
            let name = self.name(k as u32);
            number(&mut z, self.kids[k] as u64)?;
            number(&mut z, self.bytes[k])?;
            number(&mut z, self.files[k] as u64)?;
            number(&mut z, name.len() as u64)?;
            z.write_all(&[self.flags[k]])?;
            z.write_all(name)?;
        }
        z.into_inner().map_err(|e| e.into_error())?.finish().map(drop)
    }

    pub fn read(input: impl Read) -> io::Result<Tree> {
        let bad = || io::Error::from(io::ErrorKind::InvalidData);
        let mut z = io::BufReader::new(flate2::read::ZlibDecoder::new(input));
        let mut n = [0; 4];
        z.read_exact(&mut n)?;
        let n = u32::from_le_bytes(n) as usize;
        let mut t = Tree::with_capacity(0, 0);
        // The drive itself is nobody's.
        let mut next = 1usize;
        for k in 0..n {
            let mut get = || read_number(&mut z);
            let (kids, bytes, files, len) = (get()?, get()?, get()?, get()?);
            let mut flags = [0];
            z.read_exact(&mut flags)?;
            let (kids, files) = (u32::try_from(kids).map_err(|_| bad())?, u32::try_from(files).map_err(|_| bad())?);
            if len > 1 << 16 || k >= next || next + kids as usize > n {
                return Err(bad());
            }
            let mut name = vec![0; len as usize];
            z.read_exact(&mut name)?;
            if t.pool.len() + name.len() > u32::MAX as usize {
                return Err(bad());
            }
            t.push(&name, flags[0], bytes, files, next as u32, kids);
            t.parent.resize(next.max(1), 0);
            t.parent.resize(next + kids as usize, k as u32);
            next += kids as usize;
        }
        if n == 0 || next != n {
            return Err(bad());
        }
        t.look_up();
        Ok(t)
    }
}

/// Small numbers take few bytes.
fn number(o: &mut impl Write, mut n: u64) -> io::Result<()> {
    while n >= 0x80 {
        o.write_all(&[n as u8 | 0x80])?;
        n >>= 7;
    }
    o.write_all(&[n as u8])
}

fn read_number(r: &mut impl Read) -> io::Result<u64> {
    let mut n = 0u64;
    for shift in (0..64).step_by(7) {
        let mut b = [0];
        r.read_exact(&mut b)?;
        n |= ((b[0] & 0x7f) as u64) << shift;
        if b[0] & 0x80 == 0 {
            return Ok(n);
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

// ----------------------------------------------------------------------
// Scans

#[derive(Clone)]
pub struct Scan {
    pub root: PathBuf,
    /// When it began.
    pub when: SystemTime,
    /// Read as administrator: it saw every folder.
    pub admin: bool,
    /// Capacity of the drive, to know another stick under the same letter.
    pub capacity: u64,
    /// Taken on the drive, but not by anything the scan saw.
    pub hidden: u64,
    pub tree: Tree,
}

impl Scan {
    /// The node of a folder on this drive.
    pub fn node(&self, p: &Path) -> Option<u32> {
        self.tree.find(p.strip_prefix(&self.root).ok()?)
    }

    pub fn path(&self, k: u32) -> PathBuf {
        if k == 0 { self.root.clone() } else { self.root.join(self.tree.path(k)) }
    }

    pub fn remove(&mut self, p: &Path) {
        if let Ok(p) = p.strip_prefix(&self.root) {
            self.tree.remove(p);
        }
    }
}

/// How far a scan is.
#[derive(Default)]
pub struct Progress {
    pub stop: AtomicBool,
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    /// Of the file table, when that is read: done, and in all.
    pub table: (AtomicU64, AtomicU64),
    pub folder: Mutex<PathBuf>,
}

impl Progress {
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Earlier states of the folders that storage devices and Linux systems keep:
/// the same files again and again, mostly taking no room of their own.
fn is_snapshots(name: &[u8]) -> bool {
    [&b"#snapshot"[..], b"~snapshot", b".snapshot", b".snapshots", b"@Recently-Snapshot", b".zfs"].contains(&name)
}

#[cfg(windows)]
fn size_of(path: &Path, m: &std::fs::Metadata) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::GetCompressedFileSizeW;
    const SPARSE: u32 = 0x200;
    const COMPRESSED: u32 = 0x800;
    if crate::cleanup::online_only(m) {
        return 0;
    }
    if m.file_attributes() & (SPARSE | COMPRESSED) == 0 {
        return m.len();
    }
    let w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut high = 0;
    let low = unsafe { GetCompressedFileSizeW(windows::core::PCWSTR(w.as_ptr()), Some(&mut high)) };
    // It says this also for errors.
    if low == u32::MAX { m.len() } else { m.len().min((high as u64) << 32 | low as u64) }
}

#[cfg(unix)]
fn size_of(_path: &Path, m: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    // Some network file systems don't tell the blocks.
    if m.blocks() == 0 { m.len() } else { m.len().min(m.blocks() * 512) }
}

/// Other drives mounted inside this one, and what is mounted twice.
struct Edges {
    /// Where something is mounted, and whether it is of the same drive.
    #[cfg(target_os = "linux")]
    mounts: HashMap<PathBuf, bool>,
    #[cfg(unix)]
    devices: Mutex<HashSet<u64>>,
    /// Files with several names, counted once.
    #[cfg(unix)]
    seen: Mutex<HashSet<(u64, u64)>>,
}

impl Edges {
    #[cfg(unix)]
    fn new(root: &Path) -> Self {
        use std::os::unix::fs::MetadataExt;
        let dev = std::fs::metadata(root).map(|m| m.dev()).ok();
        Self {
            #[cfg(target_os = "linux")]
            mounts: mounts(&std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(), root),
            devices: Mutex::new(dev.into_iter().collect()),
            seen: Mutex::default(),
        }
    }

    #[cfg(not(unix))]
    fn new(_root: &Path) -> Self {
        Self {}
    }

    /// Whether to go into a folder.
    #[cfg(target_os = "linux")]
    fn enters(&self, p: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        match self.mounts.get(p) {
            None => true,
            Some(false) => false,
            // Parts of one drive (/home on btrfs), but each only once.
            Some(true) => std::fs::symlink_metadata(p).is_ok_and(|m| self.devices.lock().unwrap().insert(m.dev())),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn enters(&self, _p: &Path) -> bool {
        true
    }

    #[cfg(unix)]
    fn counted(&self, m: &std::fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        m.nlink() > 1 && !self.seen.lock().unwrap().insert((m.dev(), m.ino()))
    }

    #[cfg(not(unix))]
    fn counted(&self, _m: &std::fs::Metadata) -> bool {
        false
    }
}

#[cfg(target_os = "linux")]
fn mounts(text: &str, root: &Path) -> HashMap<PathBuf, bool> {
    let all: Vec<(PathBuf, &str)> = text
        .lines()
        .filter_map(|l| {
            let (left, right) = l.split_once(" - ")?;
            let at = left.split(' ').nth(4)?.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\");
            Some((PathBuf::from(at), right.split(' ').nth(1)?))
        })
        .collect();
    // Later ones cover earlier ones.
    let own = all.iter().rev().filter(|m| root.starts_with(&m.0)).max_by_key(|m| m.0.components().count()).map(|m| m.1);
    let real = own.is_some_and(|s| s.starts_with('/'));
    all.iter().map(|(p, s)| (p.clone(), real && Some(*s) == own)).collect()
}

struct Jobs {
    waiting: Vec<(u32, PathBuf)>,
    busy: usize,
}

/// Read a drive folder by folder. None when it was stopped.
pub fn crawl(root: &Path, threads: usize, progress: &Progress) -> io::Result<Option<Tree>> {
    std::fs::read_dir(root)?;
    let edges = Edges::new(root);
    let out = Mutex::new(Builder::new());
    let jobs = Mutex::new(Jobs { waiting: vec![(0, root.to_path_buf())], busy: 0 });
    let more = Condvar::new();
    let work = || {
        loop {
            let (node, dir) = {
                let mut j = jobs.lock().unwrap();
                loop {
                    if progress.stopped() {
                        return;
                    }
                    if let Some(x) = j.waiting.pop() {
                        j.busy += 1;
                        break x;
                    }
                    if j.busy == 0 {
                        return;
                    }
                    j = more.wait(j).unwrap();
                }
            };
            if let Ok(mut f) = progress.folder.try_lock() {
                f.clone_from(&dir);
            }
            let found = read_folder(node, &dir, &edges, &out, progress);
            let mut j = jobs.lock().unwrap();
            j.busy -= 1;
            j.waiting.extend(found);
            more.notify_all();
        }
    };
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(work);
        }
    });
    Ok((!progress.stopped()).then(|| out.into_inner().unwrap().finish()))
}

/// Adds what is in a folder, and returns the folders to go on with.
fn read_folder(node: u32, dir: &Path, edges: &Edges, out: &Mutex<Builder>, progress: &Progress) -> Vec<(u32, PathBuf)> {
    let Ok(list) = std::fs::read_dir(dir) else {
        out.lock().unwrap().unread(node);
        return Vec::new();
    };
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    let mut broken = false;
    for e in list {
        if progress.stopped() {
            return Vec::new();
        }
        let Ok(e) = e else {
            // Some systems say the same error again and again.
            broken = true;
            break;
        };
        // Links and junctions are not followed: what they lead to is elsewhere.
        let Ok(t) = e.file_type() else { continue };
        let name = os_bytes(&e.file_name()).into_owned();
        if t.is_dir() {
            let p = e.path();
            if !is_snapshots(&name) && edges.enters(&p) {
                dirs.push((name, p));
            }
        } else if t.is_file() {
            let Ok(m) = e.metadata() else { continue };
            if !edges.counted(&m) {
                files.push((name, size_of(&e.path(), &m)));
            }
        }
    }
    progress.files.fetch_add(files.len() as u64, Ordering::Relaxed);
    progress.bytes.fetch_add(files.iter().map(|f| f.1).sum(), Ordering::Relaxed);
    let mut b = out.lock().unwrap();
    if broken {
        b.unread(node);
    }
    files.iter().for_each(|(n, s)| b.file(node, n, *s));
    dirs.into_iter().filter_map(|(n, p)| Some((b.folder(node, &n)?, p))).collect()
}

// ----------------------------------------------------------------------
// Scans kept between runs

/// An earlier scan on the disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Past {
    pub when: SystemTime,
    pub admin: bool,
    file: PathBuf,
}

pub fn dir() -> Option<PathBuf> {
    Some(crate::index::default_dir()?.join("sizes"))
}

fn key(root: &Path) -> String {
    format!("{:016x}", hash(&os_bytes(root.as_os_str())))
}

/// The kept scans of a drive, the last one first.
pub fn past(dir: &Path, root: &Path) -> Vec<Past> {
    let key = key(root);
    let mut v: Vec<Past> = all(dir).into_iter().filter(|(k, _)| *k == key).map(|(_, p)| p).collect();
    v.sort_by_key(|p| std::cmp::Reverse(p.when));
    v
}

fn all(dir: &Path) -> Vec<(String, Past)> {
    let list = std::fs::read_dir(dir).into_iter().flatten().flatten();
    list.filter_map(|e| {
        let name = e.file_name().into_string().ok()?;
        let mut parts = name.strip_suffix(".sizes")?.split('-');
        let (key, secs, how) = (parts.next()?, parts.next()?.parse().ok()?, parts.next()?);
        Some((key.to_owned(), Past { when: UNIX_EPOCH.checked_add(Duration::from_secs(secs))?, admin: how == "a", file: e.path() }))
    })
    .collect()
}

pub fn load(p: &Past) -> io::Result<Scan> {
    let mut f = io::BufReader::new(std::fs::File::open(&p.file)?);
    let mut magic = [0; 8];
    f.read_exact(&mut magic)?;
    if magic != *MAGIC {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let (capacity, hidden, len) = (read_number(&mut f)?, read_number(&mut f)?, read_number(&mut f)?);
    if len > 1 << 16 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut root = vec![0; len as usize];
    f.read_exact(&mut root)?;
    Ok(Scan { root: os_string(&root).into(), when: p.when, admin: p.admin, capacity, hidden, tree: Tree::read(f)? })
}

/// The last scan of every drive.
pub fn last(dir: &Path) -> Vec<Scan> {
    let mut newest: HashMap<String, Past> = HashMap::new();
    for (k, p) in all(dir) {
        let at = newest.entry(k).or_insert_with(|| p.clone());
        if p.when > at.when {
            *at = p;
        }
    }
    newest.values().filter_map(|p| load(p).ok()).collect()
}

fn store(dir: &Path, s: &Scan) -> io::Result<()> {
    let secs = s.when.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let file = dir.join(format!("{}-{secs}-{}.sizes", key(&s.root), if s.admin { "a" } else { "n" }));
    let part = file.with_extension("part");
    let mut f = io::BufWriter::new(std::fs::File::create(&part)?);
    let root = os_bytes(s.root.as_os_str());
    f.write_all(MAGIC)?;
    number(&mut f, s.capacity)?;
    number(&mut f, s.hidden)?;
    number(&mut f, root.len() as u64)?;
    f.write_all(&root)?;
    s.tree.write(&mut f)?;
    f.into_inner().map_err(|e| e.into_error())?;
    std::fs::rename(part, file)
}

/// Keep a new scan. The one before is cut down to what comparing needs, and
/// of too many, the one closest to its neighbors goes.
pub fn save(dir: &Path, s: &Scan) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    if let Some(p) = past(dir, &s.root).first()
        && let Ok(mut old) = load(p)
    {
        old.tree = old.tree.slim();
        store(dir, &old)?;
    }
    store(dir, s)?;
    let mut v = past(dir, &s.root);
    while v.len() > KEEP {
        let gap = |k: usize| v[k - 1].when.duration_since(v[k + 1].when).unwrap_or_default();
        let Some(k) = (1..v.len() - 1).min_by_key(|&k| gap(k)) else { break };
        std::fs::remove_file(&v.remove(k).file)?;
    }
    Ok(())
}

// ----------------------------------------------------------------------
// What grew

#[derive(Clone, Debug, PartialEq)]
pub struct Grown {
    pub path: PathBuf,
    pub before: u64,
    pub now: u64,
}

/// The folders that account for the growth from `old` to `new`: the innermost
/// ones that grew notably by themselves. Many folders in one that grew a
/// little each show up as that one. The biggest growth comes first.
pub fn grown(old: &Scan, new: &Scan) -> Vec<Grown> {
    let (o, n) = (&old.tree, &new.tree);
    let len = n.len();
    // The same folder in the old scan.
    let mut was: Vec<Option<u32>> = vec![None; len];
    was[0] = Some(0);
    // Growth in a folder that none of its folders accounts for.
    let mut loose = vec![0i64; len];
    for k in 0..len as u32 {
        if !n.is_dir(k) || n.flags[k as usize] & GONE != 0 {
            continue;
        }
        let w = was[k as usize];
        if w == Some(u32::MAX) {
            n.kids(k).for_each(|c| was[c as usize] = w);
            continue;
        }
        let (mut now, mut before) = (n.bytes(k), w.map_or(0, |w| o.bytes(w)));
        for c in n.kids(k).filter(|&c| n.is_dir(c)) {
            let old_kid = w.and_then(|w| o.folder_in(w, n.name(c)));
            // Small ones are missing from older scans: they count as part of this.
            if old_kid.is_some() || n.bytes(c) >= SLIM {
                was[c as usize] = old_kid;
                now = now.saturating_sub(n.bytes(c));
                before = before.saturating_sub(old_kid.map_or(0, |x| o.bytes(x)));
            } else {
                // Its contents are not looked at again.
                was[c as usize] = Some(u32::MAX);
            }
        }
        // Folders that were here and are gone made this smaller.
        if let Some(w) = w {
            let gone = o.kids(w).filter(|&c| o.is_dir(c) && n.folder_in(k, o.name(c)).is_none()).map(|c| o.bytes(c)).sum();
            before = before.saturating_sub(gone);
        }
        loose[k as usize] = (now as i64 - before as i64).max(0);
    }
    let least = (loose.iter().sum::<i64>() / 50).max(GREW);
    let mut out = Vec::new();
    for k in (0..len).rev() {
        if loose[k] == 0 {
            continue;
        }
        let before = was[k].filter(|w| *w != u32::MAX).map_or(0, |w| o.bytes(w));
        let now = n.bytes(k as u32);
        let net = now as i64 - before as i64;
        if loose[k] >= least && net >= least {
            out.push(Grown { path: new.path(k as u32), before, now });
        } else if k > 0 {
            loose[n.parent[k] as usize] += loose[k].min(net.max(0));
        }
    }
    out.sort_by_key(|g| std::cmp::Reverse(g.now - g.before));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    /// "a/b 5" is a file of 5 MB, "a/" a folder.
    fn tree(lines: &[(&str, u64)]) -> Tree {
        let mut b = Builder::new();
        let mut dirs: HashMap<String, u32> = HashMap::from([(String::new(), 0)]);
        for (p, mb) in lines {
            let mut at = (0, String::new());
            let parts: Vec<&str> = p.split('/').collect();
            for d in &parts[..parts.len() - 1] {
                let path = format!("{}/{d}", at.1);
                let n = *dirs.entry(path.clone()).or_insert_with(|| b.folder(at.0, d.as_bytes()).unwrap());
                at = (n, path);
            }
            b.file(at.0, parts[parts.len() - 1].as_bytes(), mb * MB);
        }
        b.finish()
    }

    fn scan(when: u64, t: Tree) -> Scan {
        Scan { root: "/d".into(), when: UNIX_EPOCH + Duration::from_secs(when), admin: false, capacity: 0, hidden: 0, tree: t }
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cb-usage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn sizes_add_up() {
        let mut s = scan(1, tree(&[("a/x/one", 20), ("a/x/two", 3), ("b/three", 50), ("four", 1)]));
        let t = &s.tree;
        assert_eq!((t.bytes(0), t.files(0)), (74 * MB, 4));
        let names: Vec<String> = t.kids(0).map(|k| t.label(k)).collect();
        assert_eq!(names, ["b", "a"]);
        assert_eq!(t.small(0), (MB, 1));
        let x = s.node(Path::new("/d/a/x")).unwrap();
        assert_eq!((t.bytes(x), t.small(x), s.path(x)), (23 * MB, (3 * MB, 1), PathBuf::from("/d/a/x")));
        assert!(s.node(Path::new("/d/a/y")).is_none() && s.node(Path::new("/e")).is_none());
        // Through a file and back.
        let mut bytes = Vec::new();
        t.write(&mut bytes).unwrap();
        let r = Tree::read(&bytes[..]).unwrap();
        assert_eq!((&r.parent, &r.bytes, &r.pool, &r.lookup), (&t.parent, &t.bytes, &t.pool, &t.lookup));
        assert!(Tree::read(&bytes[..bytes.len() / 2]).is_err());
        s.remove(Path::new("/d/a/x/one"));
        assert_eq!((s.tree.bytes(0), s.tree.bytes(x)), (54 * MB, 3 * MB));
        s.remove(Path::new("/d/a"));
        assert!(s.node(Path::new("/d/a/x")).is_none());
        assert_eq!((s.tree.bytes(0), s.tree.files(0)), (51 * MB, 2));
    }

    #[test]
    fn growth_is_told_where_it_happened() {
        let old = scan(1, tree(&[("film/a", 100), ("photos/1/p", 30), ("music/m", 40), ("old/x", 500), ("tiny/t/s", 0)]));
        let mut now = vec![("film/a", 100), ("film/new/b", 900), ("photos/1/p", 30), ("music/m", 42), ("tiny/t/s", 0), ("tiny/u/s", 0)];
        // A little in each of many folders.
        let days: Vec<String> = (2..60).map(|k| format!("photos/{k}/p")).collect();
        now.extend(days.iter().map(|d| (d.as_str(), 11)));
        let new = scan(2, tree(&now));
        let want = [
            Grown { path: "/d/film/new".into(), before: 0, now: 900 * MB },
            Grown { path: "/d/photos".into(), before: 30 * MB, now: (30 + 58 * 11) * MB },
        ];
        assert_eq!(grown(&old, &new), want);
        // The same with what is kept of older scans.
        let slim = Scan { tree: old.tree.slim(), ..old.clone() };
        assert_eq!(slim.tree.bytes(0), old.tree.bytes(0));
        assert_eq!(grown(&slim, &new), want);
        assert!(grown(&new, &new).is_empty());
    }

    #[test]
    fn scans_are_kept_and_thinned_out() {
        let d = temp("keep");
        assert!(last(&d).is_empty());
        for k in 0..20 {
            save(&d, &scan(1000 + k * 100, tree(&[("a/x", k)]))).unwrap();
        }
        save(&d, &Scan { root: "/e".into(), ..scan(5, tree(&[("z", 1)])) }).unwrap();
        let p = past(&d, Path::new("/d"));
        assert_eq!(p.len(), KEEP);
        let at = |p: &Past| p.when.duration_since(UNIX_EPOCH).unwrap().as_secs();
        // The first and the last stay.
        assert_eq!((at(&p[0]), at(&p[KEEP - 1])), (2900, 1000));
        let mut l = last(&d);
        l.sort_by(|a, b| a.root.cmp(&b.root));
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].tree.bytes(0), l[1].root.as_path()), (19 * MB, Path::new("/e")));
        std::fs::write(d.join("0000000000000000-9-n.sizes"), "junk").unwrap();
        assert_eq!(last(&d).len(), 2);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn folders_are_read() {
        let d = temp("crawl");
        for p in ["a/b", "c", "#snapshot/x"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        for (p, n) in [("a/b/f", 5000), ("a/g", 70_000), ("h", 300), ("#snapshot/x/h", 300)] {
            std::fs::write(d.join(p), vec![7u8; n]).unwrap();
        }
        let holes = if cfg!(unix) { 4096 } else { 0 };
        let all = 75_300 + holes;
        #[cfg(unix)]
        {
            // A second name, a link, and a file that is mostly a hole.
            std::fs::hard_link(d.join("h"), d.join("c/h2")).unwrap();
            std::os::unix::fs::symlink(d.join("a"), d.join("c/link")).unwrap();
            let f = std::fs::File::create(d.join("c/hole")).unwrap();
            f.set_len(1 << 30).unwrap();
            std::os::unix::fs::FileExt::write_at(&f, &[1; 4096], 0).unwrap();
        }
        let p = Progress::default();
        let t = crawl(&d, 4, &p).unwrap().unwrap();
        assert_eq!(t.bytes(0), all);
        assert_eq!(t.bytes(t.find(Path::new("a")).unwrap()), 75_000);
        assert_eq!(p.bytes.load(Ordering::Relaxed), all);
        assert!(t.find(Path::new("#snapshot")).is_none());
        p.stop.store(true, Ordering::Relaxed);
        assert!(crawl(&d, 4, &p).unwrap().is_none());
        assert!(crawl(&d.join("none"), 4, &Progress::default()).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn other_drives_are_left_out() {
        let text = "1 0 0:30 /root / rw - btrfs /dev/sda3 rw\n\
            2 1 0:30 /home /home rw - btrfs /dev/sda3 rw\n\
            3 1 0:5 / /proc rw - proc proc rw\n\
            4 1 8:1 / /mnt/my\\040stick rw - ext4 /dev/sdb1 rw\n";
        let m = mounts(text, Path::new("/"));
        assert_eq!((m[Path::new("/home")], m[Path::new("/proc")], m[Path::new("/mnt/my stick")]), (true, false, false));
    }

    /// CB_USAGE_BENCH=folder: how long a scan takes.
    #[test]
    #[ignore]
    fn usage_speed() {
        let root = PathBuf::from(std::env::var_os("CB_USAGE_BENCH").unwrap_or("/".into()));
        let t = std::time::Instant::now();
        let tree = crawl(&root, crate::index::threads(), &Progress::default()).unwrap().unwrap();
        println!("{} files, {} bytes, {} nodes, {} unread in {:?}", tree.files(0), tree.bytes(0), tree.len(), tree.unread(), t.elapsed());
        let (t, mut v) = (std::time::Instant::now(), Vec::new());
        tree.write(&mut v).unwrap();
        println!("{} bytes saved in {:?}", v.len(), t.elapsed());
        let t = std::time::Instant::now();
        Tree::read(&v[..]).unwrap();
        println!("read in {:?}", t.elapsed());
    }
}
