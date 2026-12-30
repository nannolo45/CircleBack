//! A list of every file and folder name on the computer's own drives, kept
//! ready so that searching doesn't have to read the disk.
//!
//! One node per file or folder: its parent, its name and a few flags. Every
//! different name is stored once (most repeat), and a search looks at each
//! different name once. A node's parent always comes before it, so one pass
//! from front to back is enough to know what is in scope.
//!
//! Nothing runs while no one searches. What changed since is found when a
//! search starts, after the first answers are already on screen:
//! - Linux: a folder's change time tells whether something in it was added,
//!   removed or renamed. Checking those times is far cheaper than listing.
//! - Windows: the drive's change journal names the folders (`journal`).
//!
//! Only those folders are listed again. The list is saved between runs.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{RecvTimeoutError, unbounded};
use hashbrown::HashTable;

use crate::fs;

/// Is a folder (also a link to one).
pub const DIR: u8 = 1;
pub const HIDDEN: u8 = 2;
/// A symlink or junction: listed, never entered (they can loop).
const LINK: u8 = 4;
/// A folder that is left out on purpose (system places, network mounts).
const SKIP: u8 = 8;
/// Deleted or renamed since; so is everything inside.
const GONE: u8 = 16;

/// Stamp of a folder that has not been listed yet.
const NEVER: i64 = 0;
/// Stamp of a folder that was listed, but has to be looked at again.
const LISTED: i64 = 1;

/// Too many changed folders for listing them one by one: start over.
#[cfg(windows)]
const MAX_CHANGED: usize = 50_000;
const SAVE_EVERY: Duration = Duration::from_secs(600);
const MAGIC: &[u8; 8] = b"CBNAMES1";

pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8)
}

/// Network drives take long to answer, but several questions at once.
const NETWORK_THREADS: usize = 16;
/// So long before a search starts, what was read from a network drive still
/// counts for it: while someone types, searches follow each other closely.
const FRESH: Duration = Duration::from_secs(15);
/// Lists of places on network drives that are kept.
const MAX_FAR: usize = 20;

/// Nanoseconds since 1970.
fn nanos(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i64)
}

/// How far the reading of folders is that a search waits for.
#[derive(Default)]
pub struct Reading {
    at: Mutex<Option<At>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct At {
    /// The drive or folder whose contents are read, and which it is of how many.
    pub root: PathBuf,
    pub nth: (usize, usize),
    pub started: Instant,
    /// The folder read last.
    pub folder: PathBuf,
    /// Folders read, and how many there are; if `items`, names instead.
    pub done: usize,
    pub total: usize,
    pub items: bool,
    /// The total is (about) known; else it is what was found so far.
    pub sure: bool,
    /// A network drive: what is read is kept for the next search.
    pub far: bool,
}

impl Reading {
    pub fn begin(&self, root: &Path, nth: (usize, usize), far: bool) {
        *self.at.lock().unwrap() = Some(At {
            root: root.to_path_buf(),
            nth,
            started: Instant::now(),
            folder: root.to_path_buf(),
            done: 0,
            total: 0,
            items: false,
            sure: false,
            far,
        });
    }

    pub fn set(&self, f: impl FnOnce(&mut At)) {
        if let Some(at) = &mut *self.at.lock().unwrap() {
            f(at);
        }
    }

    pub fn end(&self) {
        *self.at.lock().unwrap() = None;
    }

    pub fn get(&self) -> Option<At> {
        self.at.lock().unwrap().clone()
    }
}

pub fn os_bytes(s: &OsStr) -> std::borrow::Cow<'_, [u8]> {
    #[cfg(unix)]
    {
        std::os::unix::ffi::OsStrExt::as_bytes(s).into()
    }
    #[cfg(not(unix))]
    {
        s.to_string_lossy().into_owned().into_bytes().into()
    }
}

pub fn os_string(b: &[u8]) -> OsString {
    #[cfg(unix)]
    {
        <OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b).to_os_string()
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(b).into_owned().into()
    }
}

/// Every different name once.
struct Names {
    pool: Vec<u8>,
    /// Name `k` is `pool[off[k]..off[k + 1]]`.
    off: Vec<u32>,
    lookup: HashTable<u32>,
}

impl Names {
    fn new() -> Self {
        Self { pool: Vec::new(), off: vec![0], lookup: HashTable::new() }
    }

    fn len(&self) -> usize {
        self.off.len() - 1
    }

    fn get(&self, k: u32) -> &[u8] {
        slice(&self.pool, &self.off, k)
    }

    fn find(&self, name: &[u8]) -> Option<u32> {
        self.lookup.find(hash(name), |&k| self.get(k) == name).copied()
    }

    /// The number of `name`, added if it is new. None when the table is full.
    fn intern(&mut self, name: &[u8]) -> Option<u32> {
        if let Some(k) = self.find(name) {
            return Some(k);
        }
        let end = u32::try_from(self.pool.len() + name.len()).ok()?;
        let k = self.len() as u32;
        self.pool.extend_from_slice(name);
        self.off.push(end);
        let (pool, off) = (&self.pool, &self.off);
        self.lookup.insert_unique(hash(name), k, |&j| hash(slice(pool, off, j)));
        Some(k)
    }
}

fn slice<'a>(pool: &'a [u8], off: &[u32], k: u32) -> &'a [u8] {
    &pool[off[k as usize] as usize..off[k as usize + 1] as usize]
}

fn hash(name: &[u8]) -> u64 {
    // FNV-1a, with the high bits mixed (hashbrown uses the top seven).
    let h = name.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3));
    (h ^ (h >> 32)).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

pub struct Index {
    root: PathBuf,
    /// Per node; node 0 is `root` itself.
    parent: Vec<u32>,
    name: Vec<u32>,
    flags: Vec<u8>,
    names: Names,
    /// The nodes that are folders to look into, in order, and what is known
    /// about when each was last listed.
    dirs: Vec<u32>,
    stamps: Vec<i64>,
    /// Windows: the change journal and the place in it this is current with.
    journal: Option<(u64, i64)>,
}

impl Index {
    pub fn new(root: PathBuf) -> Self {
        let mut names = Names::new();
        let empty = names.intern(b"").unwrap_or(0);
        Self {
            root,
            parent: vec![0],
            name: vec![empty],
            flags: vec![DIR],
            names,
            dirs: vec![0],
            stamps: vec![NEVER],
            journal: None,
        }
    }

    pub fn len(&self) -> usize {
        self.parent.len()
    }

    pub fn names_len(&self) -> usize {
        self.names.len()
    }

    pub fn name_bytes(&self, name: u32) -> &[u8] {
        self.names.get(name)
    }

    pub fn name_of(&self, node: u32) -> u32 {
        self.name[node as usize]
    }

    pub fn flags_of(&self, node: u32) -> u8 {
        self.flags[node as usize]
    }

    pub fn path(&self, node: u32) -> PathBuf {
        let mut parts = Vec::with_capacity(16);
        let mut n = node;
        while n != 0 {
            parts.push(self.name[n as usize]);
            n = self.parent[n as usize];
        }
        let mut p = self.root.clone();
        p.extend(parts.iter().rev().map(|&k| os_string(self.names.get(k))));
        p
    }

    /// How deep a node is, and whether it is inside `home`.
    pub fn place(&self, node: u32, home: Option<u32>) -> (u32, bool) {
        let (mut n, mut depth, mut inside) = (node, 0, false);
        while n != 0 {
            inside |= Some(n) == home;
            n = self.parent[n as usize];
            depth += 1;
        }
        (depth, inside)
    }

    /// The folder at `path`, if this list knows what is inside it.
    pub fn find(&self, path: &Path) -> Option<u32> {
        let mut at = 0u32;
        for part in path.strip_prefix(&self.root).ok()?.components() {
            let want = os_bytes(part.as_os_str());
            let same = |k: u32| {
                let have = self.names.get(k);
                if cfg!(windows) { have.eq_ignore_ascii_case(&want) } else { have == &*want }
            };
            let from = self.dirs.partition_point(|&d| d <= at);
            at = *self.dirs[from..].iter().find(|&&d| {
                let i = d as usize;
                self.parent[i] == at && self.flags[i] & (GONE | SKIP) == 0 && same(self.name[i])
            })?;
        }
        Some(at)
    }

    fn add(&mut self, parent: u32, name: &[u8], flags: u8) -> Option<u32> {
        let id = u32::try_from(self.len()).ok()?;
        let name = self.names.intern(name)?;
        self.parent.push(parent);
        self.name.push(name);
        self.flags.push(flags);
        if enters(flags | SKIP) {
            self.dirs.push(id);
            self.stamps.push(NEVER);
        }
        Some(id)
    }

    fn set_stamp(&mut self, node: u32, stamp: i64) {
        if let Ok(k) = self.dirs.binary_search(&node) {
            self.stamps[k] = stamp;
        }
    }

    /// The folders under `under` that a search enters, with their stamps.
    fn reach(&self, under: u32, hidden: bool) -> Vec<(u32, i64)> {
        let mut open = vec![false; self.len()];
        open[under as usize] = true;
        let mut out = Vec::new();
        for (&d, &stamp) in self.dirs.iter().zip(&self.stamps).skip_while(|(d, _)| **d < under) {
            let (i, f) = (d as usize, self.flags[d as usize]);
            open[i] |= open[self.parent[i] as usize] && f & (GONE | SKIP) == 0 && (hidden || f & HIDDEN == 0);
            if open[i] {
                out.push((d, stamp));
            }
        }
        out
    }

    /// Those of them that were never read.
    fn unread(&self, under: u32, hidden: bool) -> Vec<(u32, i64)> {
        let mut v = self.reach(under, hidden);
        v.retain(|d| d.1 == NEVER);
        v
    }

    /// Which nodes can be reached from the root.
    fn alive(&self) -> Vec<bool> {
        let mut ok = vec![false; self.len()];
        ok[0] = true;
        for i in 1..self.len() {
            let p = self.parent[i] as usize;
            ok[i] = ok[p] && self.flags[i] & GONE == 0 && self.flags[p] & SKIP == 0;
        }
        ok
    }

    /// The same list without what is gone.
    fn compact(&self) -> Index {
        let alive = self.alive();
        let mut out = Index::new(self.root.clone());
        out.journal = self.journal;
        let mut node = vec![0u32; self.len()];
        let mut name = vec![u32::MAX; self.names.len()];
        let mut dir = 0;
        for i in 0..self.len() {
            let is_dir = self.dirs.get(dir) == Some(&(i as u32));
            let stamp = if is_dir { self.stamps[dir] } else { NEVER };
            dir += is_dir as usize;
            if !alive[i] {
                continue;
            }
            if i > 0 {
                let k = self.name[i] as usize;
                if name[k] == u32::MAX {
                    let Some(n) = out.names.intern(self.names.get(k as u32)) else { continue };
                    name[k] = n;
                }
                node[i] = out.len() as u32;
                out.parent.push(node[self.parent[i] as usize]);
                out.name.push(name[k]);
                out.flags.push(self.flags[i]);
                if is_dir {
                    out.dirs.push(node[i]);
                    out.stamps.push(stamp);
                }
            } else {
                out.stamps[0] = stamp;
            }
        }
        out
    }

    fn save(&self, file: &Path) -> io::Result<()> {
        let tmp = file.with_extension(format!("tmp{}", std::process::id()));
        let r = self.write_to(&tmp).and_then(|_| std::fs::rename(&tmp, file));
        if r.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        r
    }

    fn write_to(&self, file: &Path) -> io::Result<()> {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        // Names of private files: for this user only.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let mut w = io::BufWriter::with_capacity(1 << 20, o.open(file)?);
        let root = os_bytes(self.root.as_os_str());
        let (id, pos) = self.journal.unwrap_or_default();
        w.write_all(MAGIC)?;
        for n in [root.len() as u64, self.len() as u64, self.names.len() as u64, self.names.pool.len() as u64, self.dirs.len() as u64, id, pos as u64] {
            w.write_all(&n.to_le_bytes())?;
        }
        w.write_all(&root)?;
        for v in [&self.parent, &self.name, &self.names.off, &self.dirs] {
            for x in v {
                w.write_all(&x.to_le_bytes())?;
            }
        }
        for x in &self.stamps {
            w.write_all(&x.to_le_bytes())?;
        }
        w.write_all(&self.flags)?;
        w.write_all(&self.names.pool)?;
        w.flush()
    }

    /// Read a saved list. Anything that doesn't add up is refused.
    fn load(file: &Path) -> Option<Index> {
        let mut data = Vec::new();
        std::fs::File::open(file).ok()?.read_to_end(&mut data).ok()?;
        let mut rest = data.as_slice().strip_prefix(MAGIC)?;
        let mut take = |n: usize| -> Option<&[u8]> {
            let (a, b) = rest.split_at_checked(n)?;
            rest = b;
            Some(a)
        };
        let mut head = [0u64; 7];
        for h in &mut head {
            *h = u64::from_le_bytes(take(8)?.try_into().ok()?);
        }
        let [root, nodes, names, pool, dirs, id, pos] = head;
        let size = |n: u64| usize::try_from(n).ok().filter(|&n| n <= u32::MAX as usize);
        let (nodes, names, dirs) = (size(nodes)?, size(names)?, size(dirs)?);
        let root = PathBuf::from(os_string(take(size(root)?)?));
        let mut u32s = |n: usize| -> Option<Vec<u32>> {
            Some(take(n.checked_mul(4)?)?.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect())
        };
        let (parent, name, off, dir) = (u32s(nodes)?, u32s(nodes)?, u32s(names + 1)?, u32s(dirs)?);
        let stamps: Vec<i64> = take(dirs.checked_mul(8)?)?.as_chunks::<8>().0.iter().map(|c| i64::from_le_bytes(*c)).collect();
        let flags = take(nodes)?.to_vec();
        let pool = take(size(pool)?)?.to_vec();
        let sound = nodes > 0
            && parent[0] == 0
            && parent.iter().enumerate().skip(1).all(|(i, &p)| (p as usize) < i)
            && name.iter().all(|&k| (k as usize) < names)
            && off[0] == 0
            && off.is_sorted()
            && off[names] as usize == pool.len()
            && dir.first() == Some(&0)
            && dir.windows(2).all(|w| w[0] < w[1])
            && dir.last().is_some_and(|&d| (d as usize) < nodes);
        if !sound {
            return None;
        }
        let mut lookup = HashTable::with_capacity(names);
        for k in 0..names as u32 {
            lookup.insert_unique(hash(slice(&pool, &off, k)), k, |&j| hash(slice(&pool, &off, j)));
        }
        Some(Index {
            root,
            parent,
            name,
            flags,
            names: Names { pool, off, lookup },
            dirs: dir,
            stamps,
            journal: (id != 0).then_some((id, pos as i64)),
        })
    }
}

/// Whether a folder's contents belong in the list.
fn enters(flags: u8) -> bool {
    flags & DIR != 0 && flags & LINK == 0
}

/// A list that may still be growing; searches read what is there so far.
pub struct Live {
    pub index: RwLock<Index>,
    pub done: AtomicBool,
    /// While it grows: names so far, about how many there will be (0: no
    /// idea), and how far it is in thousandths.
    names: AtomicUsize,
    expected: AtomicUsize,
    progress: AtomicUsize,
}

impl Live {
    pub fn new(root: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            index: RwLock::new(Index::new(root)),
            done: AtomicBool::new(false),
            names: AtomicUsize::new(0),
            expected: AtomicUsize::new(0),
            progress: AtomicUsize::new(0),
        })
    }

    fn finished(index: Index) -> Arc<Self> {
        Arc::new(Self {
            names: AtomicUsize::new(index.len()),
            index: RwLock::new(index),
            done: AtomicBool::new(true),
            expected: AtomicUsize::new(0),
            progress: AtomicUsize::new(1000),
        })
    }

    /// Names so far, and about how many there will be (0: no idea).
    pub fn grown(&self) -> (usize, usize) {
        (self.names.load(Ordering::Relaxed), self.expected.load(Ordering::Relaxed))
    }

    /// Read everything under the root, once.
    pub fn fill(&self, skip: &Skip, hidden: bool, cancel: &AtomicBool, reading: &Reading) {
        let root = self.index.read().unwrap().root.clone();
        let how = Crawl { hidden, reading: Some(reading), ..Crawl::new(skip, cancel) };
        crawl(self, vec![(0, root)], HashMap::new(), how);
        self.done.store(true, Ordering::Release);
    }
}

/// Folders that are not entered.
#[derive(Default)]
pub struct Skip {
    /// Leave out virtual file systems and system places.
    pub system: bool,
    /// Network mounts (Linux).
    pub network: HashSet<PathBuf>,
}

impl Skip {
    pub fn whole_disk() -> Self {
        Self { system: true, network: network_mounts() }
    }

    fn has(&self, p: &Path) -> bool {
        (self.system && skip_dir(p)) || self.network.contains(p)
    }
}

/// Folders a whole-disk search never enters: virtual file systems and
/// places full of system files nobody searches for.
fn skip_dir(p: &Path) -> bool {
    if cfg!(windows) {
        if p.parent().is_none_or(|q| q.parent().is_some()) {
            return false;
        }
        let s = p.to_string_lossy().to_lowercase();
        s.ends_with(r":\$recycle.bin") || s.ends_with(r":\.circleback-bin") || s.ends_with(r":\system volume information")
    } else {
        ["/proc", "/sys", "/dev", "/run", "/tmp", "/var/lib", "/snap"]
            .iter()
            .any(|x| p == Path::new(x))
    }
}

/// Where network file systems are mounted. They are slow and can change
/// without telling, so they are read live instead of being listed.
#[cfg(target_os = "linux")]
pub fn network_mounts() -> HashSet<PathBuf> {
    parse_mounts(&std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default())
}

#[cfg(not(target_os = "linux"))]
pub fn network_mounts() -> HashSet<PathBuf> {
    HashSet::new()
}

#[cfg(target_os = "linux")]
fn parse_mounts(text: &str) -> HashSet<PathBuf> {
    text.lines()
        .filter_map(|l| {
            let (left, right) = l.split_once(" - ")?;
            let kind = right.split(' ').next()?;
            let far = matches!(kind, "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "9p" | "ceph" | "afs" | "davfs")
                || kind.starts_with("fuse.") && !kind.starts_with("fuse.ntfs");
            let at = left.split(' ').nth(4)?;
            // Spaces and the like are written as octal codes.
            let at = at.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\");
            far.then(|| PathBuf::from(at))
        })
        .collect()
}

struct Listing {
    node: u32,
    path: PathBuf,
    /// None: could not be read right now, keep what was known.
    items: Option<(Vec<u8>, Vec<(u32, u8)>)>,
    stamp: i64,
}

/// A folder's change time. On Windows the journal does this job.
#[cfg(unix)]
fn stamp_of(path: &Path) -> Option<i64> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(path).ok()?;
    Some(m.ctime().wrapping_mul(1_000_000_000).wrapping_add(m.ctime_nsec()))
}

#[cfg(not(unix))]
fn stamp_of(_path: &Path) -> Option<i64> {
    Some(LISTED)
}

fn list(node: u32, path: PathBuf, far: bool, root: &Path) -> Listing {
    // The time is read first: a change during the listing then shows later.
    // One that just changed can change again within the clock's grain, so it
    // is not trusted.
    let now = nanos(SystemTime::now());
    // Change times on network drives can't be relied on: there the stamp is
    // when the folder was read.
    let stamp = if far { now } else { stamp_of(&path).filter(|&s| s < now - 2_000_000_000).unwrap_or(LISTED) };
    #[cfg(test)]
    std::thread::sleep(Duration::from_micros(tests::DELAY.load(Ordering::Relaxed)));
    let (mut pool, mut items) = (Vec::new(), Vec::new());
    let r = fs::list_names(&path, |name, is_dir, is_link, hidden| {
        pool.extend_from_slice(&os_bytes(name));
        let flags = if is_dir { DIR } else { 0 } | if is_link { LINK } else { 0 } | if hidden { HIDDEN } else { 0 };
        items.push((pool.len() as u32, flags));
    });
    let readable = match r {
        Ok(()) => true,
        Err(e) => matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied | io::ErrorKind::NotADirectory)
            // A lost connection also says "not found", for every folder.
            && (!far || !gone_away(root)),
    };
    Listing { node, path, items: readable.then_some((pool, items)), stamp }
}

/// Whether a place can't be reached at all right now.
pub fn gone_away(root: &Path) -> bool {
    std::fs::read_dir(root).is_err()
}

/// How to go through folders.
#[derive(Clone, Copy)]
struct Crawl<'a> {
    skip: &'a Skip,
    cancel: &'a AtomicBool,
    /// In the background.
    gentle: bool,
    /// Enter hidden folders too.
    hidden: bool,
    /// On a network drive.
    far: bool,
    reading: Option<&'a Reading>,
}

impl<'a> Crawl<'a> {
    fn new(skip: &'a Skip, cancel: &'a AtomicBool) -> Self {
        Self { skip, cancel, gentle: false, hidden: true, far: false, reading: None }
    }
}

/// List `jobs` (folders in the list) and every new folder found in them, on
/// several threads. `kids` holds what was known to be in folders that are
/// listed again.
fn crawl(live: &Live, jobs: Vec<(u32, PathBuf)>, kids: HashMap<u32, Vec<u32>>, how: Crawl) {
    let Crawl { skip, cancel, gentle, hidden, far, reading } = how;
    let root = live.index.read().unwrap().root.clone();
    let root = &root;
    let (job_tx, job_rx) = unbounded::<(u32, PathBuf)>();
    let (tx, rx) = unbounded::<Listing>();
    std::thread::scope(|s| {
        for _ in 0..if far { NETWORK_THREADS } else { threads() } {
            let (job_rx, tx) = (job_rx.clone(), tx.clone());
            s.spawn(move || {
                if gentle {
                    lower_priority();
                }
                for (node, path) in job_rx {
                    if cancel.load(Ordering::Relaxed) || tx.send(list(node, path, far, root)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let mut waiting = jobs.len();
        let mut listed = 0;
        for j in jobs {
            let _ = job_tx.send(j);
        }
        while waiting > 0 && !cancel.load(Ordering::Relaxed) {
            let first = match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(l) => l,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            let mut last = None;
            let mut ix = live.index.write().unwrap();
            for l in std::iter::once(first).chain(rx.try_iter().take(255)) {
                waiting -= 1;
                listed += 1;
                let known = kids.get(&l.node).map_or(&[][..], |v| v);
                if reading.is_some() {
                    last = Some(l.path.clone());
                }
                apply(&mut ix, l, known, skip, hidden, |job| {
                    waiting += 1;
                    let _ = job_tx.send(job);
                });
            }
            live.names.store(ix.len(), Ordering::Relaxed);
            live.progress.fetch_max(how_far(ix.len(), live.expected.load(Ordering::Relaxed), listed, waiting), Ordering::Relaxed);
            drop(ix);
            if let (Some(r), Some(p)) = (reading, last) {
                r.set(|at| (at.done, at.total, at.folder) = (listed, listed + waiting, p));
            }
        }
        drop(job_tx);
    });
}

/// How far a list is, in thousandths: an estimate that stays below the end.
fn how_far(names: usize, expected: usize, listed: usize, waiting: usize) -> usize {
    let part = if expected > 0 {
        names * 1000 / expected
    } else {
        // Folders are read level by level, so for long about as many are
        // waiting as were read; only then does the pile shrink.
        listed.saturating_sub(waiting) * 1000 / (listed + waiting).max(1)
    };
    part.min(990)
}

/// Bring one folder in line with what was found on the disk.
fn apply(ix: &mut Index, l: Listing, known: &[u32], skip: &Skip, hidden: bool, mut job: impl FnMut((u32, PathBuf))) {
    let Some((pool, items)) = l.items else { return };
    let mut start = 0usize;
    let mut found: Vec<(&[u8], u8)> = Vec::with_capacity(items.len());
    for (end, flags) in items {
        found.push((&pool[start..end as usize], flags));
        start = end as usize;
    }
    if !known.is_empty() {
        let mut by_name: HashMap<&[u8], u8> = found.iter().copied().collect();
        for &kid in known {
            let i = kid as usize;
            let old = ix.flags[i];
            match by_name.get(ix.names.get(ix.name[i])) {
                // A folder that is no longer hidden may never have been read:
                // it counts as a new one.
                Some(&f) if (f ^ old) & (DIR | LINK) == 0 && !(f & DIR != 0 && old & !f & HIDDEN != 0) => {
                    ix.flags[i] = f | (old & SKIP);
                    by_name.remove(ix.names.get(ix.name[i]));
                }
                _ => ix.flags[i] |= GONE,
            }
        }
        found.retain(|(n, _)| by_name.contains_key(n));
    }
    for (name, mut flags) in found {
        let mut path = None;
        if enters(flags) {
            let p = l.path.join(os_string(name));
            if skip.has(&p) {
                flags |= SKIP;
            } else if hidden || flags & HIDDEN == 0 {
                path = Some(p);
            }
        }
        let Some(id) = ix.add(l.node, name, flags) else { return };
        if let Some(p) = path {
            job((id, p));
        }
    }
    ix.set_stamp(l.node, l.stamp);
}

/// Work in the background should not be felt in other programs.
fn lower_priority() {
    #[cfg(target_os = "linux")]
    unsafe {
        // On Linux this is per thread.
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// Goes through a list front to back and picks what a search wants. Called
/// again, it goes on where it stopped, so a growing list is read once.
pub struct Scan {
    pub live: Arc<Live>,
    at: usize,
    /// Per node: whether what is inside it is wanted.
    open: Vec<bool>,
    /// Per name: what the search thinks of it (0: no match).
    verdict: Vec<u8>,
    /// Folders in reach whose contents are not in the list.
    pub left_out: Vec<PathBuf>,
}

impl Scan {
    pub fn new(live: Arc<Live>, under: u32) -> Self {
        let mut open = vec![false; under as usize + 1];
        open[under as usize] = true;
        Self { live, at: open.len(), open, verdict: Vec::new(), left_out: Vec::new() }
    }

    pub fn position(&self) -> usize {
        self.at
    }

    /// The next nodes for which `wanted(verdict, is_dir)` holds, at most
    /// `max`. The flag is false when there was nothing left to look at.
    pub fn next(
        &mut self,
        ix: &Index,
        hidden: bool,
        max: usize,
        judge: &(impl Fn(&[u8]) -> u8 + Sync),
        wanted: impl Fn(u8, bool) -> bool,
    ) -> (Vec<u32>, bool) {
        self.judge_names(ix, judge);
        let more = self.at < ix.len();
        let mut hits = Vec::new();
        while self.at < ix.len() && hits.len() < max {
            let i = self.at;
            let f = ix.flags[i];
            let here = self.open[ix.parent[i] as usize] && f & GONE == 0 && (hidden || f & HIDDEN == 0);
            self.open.push(here && enters(f) && f & SKIP == 0);
            if here {
                if f & SKIP != 0 {
                    self.left_out.push(ix.path(i as u32));
                }
                if wanted(self.verdict[ix.name[i] as usize], f & DIR != 0) {
                    hits.push(i as u32);
                }
            }
            self.at += 1;
        }
        (hits, more)
    }

    fn judge_names(&mut self, ix: &Index, judge: &(impl Fn(&[u8]) -> u8 + Sync)) {
        let from = self.verdict.len();
        self.verdict.resize(ix.names_len(), 0);
        let new = &mut self.verdict[from..];
        if new.len() < 20_000 {
            for (k, v) in new.iter_mut().enumerate() {
                *v = judge(ix.names.get((from + k) as u32));
            }
            return;
        }
        let size = new.len().div_ceil(threads());
        std::thread::scope(|s| {
            for (c, part) in new.chunks_mut(size).enumerate() {
                s.spawn(move || {
                    for (k, v) in part.iter_mut().enumerate() {
                        *v = judge(ix.names.get((from + c * size + k) as u32));
                    }
                });
            }
        });
    }

    pub fn verdict(&self, ix: &Index, node: u32) -> u8 {
        self.verdict[ix.name[node as usize] as usize]
    }
}

/// The list of one drive (or, on Linux, of the whole tree).
pub struct Slot {
    pub root: PathBuf,
    file: PathBuf,
    current: Mutex<Option<Arc<Live>>>,
    /// A new list being made; `current`, if any, still answers meanwhile.
    next: Mutex<Option<Arc<Live>>>,
    /// Held while folders are checked and listed again.
    work: Mutex<()>,
    /// The last finished check: where, with hidden folders, and when.
    checked: Mutex<Option<(u32, bool, Instant)>>,
    dirty: AtomicBool,
    saved: Mutex<Instant>,
    /// Whether the drive was there when last looked.
    present: AtomicBool,
    /// Checks and saves going on now, and when a check last ended.
    checking: AtomicUsize,
    saving: AtomicUsize,
    last_check: Mutex<Option<SystemTime>>,
    /// On a network drive: only searches read it, never the background.
    far: bool,
    /// Every folder of it was read at least once.
    whole: AtomicBool,
}

/// Counts something as going on for as long as it lives.
struct Busy<'a>(&'a AtomicUsize);

impl<'a> Busy<'a> {
    fn new(n: &'a AtomicUsize) -> Self {
        n.fetch_add(1, Ordering::Relaxed);
        Self(n)
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What is going on with the list of one drive, for Settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Doing {
    /// About to be made.
    Waiting,
    /// Being made: how far (0 to 1).
    Making(f32),
    Checking,
    Saving,
    Ready,
    /// Not everything was read yet; searches do that (network drives).
    Partly,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub root: PathBuf,
    pub doing: Doing,
    pub names: usize,
    /// When the list was last compared with the disk.
    pub checked: Option<SystemTime>,
    /// On a network drive.
    pub far: bool,
}

/// The list can't be brought up to date; a new one is needed.
#[derive(Debug)]
pub struct Lost;

impl Slot {
    fn new(root: PathBuf, dir: &Path) -> Arc<Self> {
        let tag: String = root.to_string_lossy().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        Self::at(root, dir.join(format!("names{}{tag}.idx", if tag.is_empty() { "" } else { "-" })), false)
    }

    /// The list of a place on a network drive: empty, or the saved one.
    fn new_far(root: PathBuf, dir: &Path) -> Arc<Self> {
        let file = dir.join(format!("far-{:016x}.idx", hash(&os_bytes(root.as_os_str()))));
        let saved = Index::load(&file).filter(|ix| ix.root == root);
        let slot = Self::at(root, file, true);
        let whole = saved.as_ref().is_some_and(|ix| ix.unread(0, false).is_empty());
        slot.whole.store(whole, Ordering::Relaxed);
        let live = saved.map_or_else(|| Live::new(slot.root.clone()), Live::finished);
        *slot.current.lock().unwrap() = Some(live);
        slot
    }

    fn at(root: PathBuf, file: PathBuf, far: bool) -> Arc<Self> {
        Arc::new(Self {
            far,
            whole: AtomicBool::new(false),
            file,
            root,
            current: Mutex::new(None),
            next: Mutex::new(None),
            work: Mutex::new(()),
            checked: Mutex::new(None),
            dirty: AtomicBool::new(false),
            saved: Mutex::new(Instant::now()),
            present: AtomicBool::new(true),
            checking: AtomicUsize::new(0),
            saving: AtomicUsize::new(0),
            last_check: Mutex::new(None),
        })
    }

    pub fn status(&self) -> Status {
        let making = self.next.lock().unwrap().clone();
        let live = making.clone().or_else(|| self.current());
        let on = |n: &AtomicUsize| n.load(Ordering::Relaxed) > 0;
        let doing = match (&making, &live) {
            (Some(l), _) => Doing::Making(l.progress.load(Ordering::Relaxed) as f32 / 1000.0),
            (None, None) => Doing::Waiting,
            _ if on(&self.checking) => Doing::Checking,
            _ if on(&self.saving) => Doing::Saving,
            _ if self.far && !self.whole.load(Ordering::Relaxed) => Doing::Partly,
            _ => Doing::Ready,
        };
        Status {
            root: self.root.clone(),
            doing,
            // The first node is the drive itself.
            names: live.map_or(0, |l| l.names.load(Ordering::Relaxed).saturating_sub(1)),
            checked: *self.last_check.lock().unwrap(),
            far: self.far,
        }
    }

    pub fn current(&self) -> Option<Arc<Live>> {
        self.current.lock().unwrap().clone()
    }

    /// The new list being made, started if there is none.
    pub fn building(self: &Arc<Self>) -> Arc<Live> {
        let mut next = self.next.lock().unwrap();
        if let Some(l) = &*next {
            return l.clone();
        }
        let live = Live::new(self.root.clone());
        let before = self.current().map(|l| l.names.load(Ordering::Relaxed));
        #[cfg(windows)]
        let before = before.or_else(|| journal::file_count(&self.root));
        live.expected.store(before.unwrap_or(0), Ordering::Relaxed);
        #[cfg(windows)]
        {
            // From before the first folder is read, so nothing falls between.
            live.index.write().unwrap().journal = journal::position(&self.root);
        }
        *next = Some(live.clone());
        let (slot, l) = (self.clone(), live.clone());
        std::thread::spawn(move || {
            let jobs = vec![(0, slot.root.clone())];
            crawl(&l, jobs, HashMap::new(), Crawl { gentle: true, ..Crawl::new(&Skip::whole_disk(), &AtomicBool::new(false)) });
            *slot.current.lock().unwrap() = Some(l.clone());
            l.progress.store(1000, Ordering::Relaxed);
            *slot.last_check.lock().unwrap() = Some(SystemTime::now());
            *slot.next.lock().unwrap() = None;
            l.done.store(true, Ordering::Release);
            slot.save();
        });
        live
    }

    /// Whether a new list is being made.
    pub fn is_building(&self) -> bool {
        self.next.lock().unwrap().is_some()
    }

    /// Wait for a check by someone else to end. None: cancelled.
    fn claim(&self, cancel: &AtomicBool) -> Option<MutexGuard<'_, ()>> {
        loop {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            if let Ok(g) = self.work.try_lock() {
                return Some(g);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Find out what changed under the folder `under` since the list was made
    /// and bring it up to date.
    pub fn catch_up(&self, live: &Arc<Live>, under: &Path, hidden: bool, cancel: &AtomicBool, gentle: bool) -> Result<(), Lost> {
        let Some(_work) = self.claim(cancel) else { return Ok(()) };
        // Another list took its place meanwhile: the caller starts over on it.
        if self.current().is_none_or(|c| !Arc::ptr_eq(&c, live)) {
            return Ok(());
        }
        let Some(under) = live.index.read().unwrap().find(under) else { return Ok(()) };
        // While someone types, searches follow each other closely.
        let recent = |c: &(u32, bool, Instant)| c.0 == under && c.1 == hidden && c.2.elapsed() < Duration::from_millis(700);
        if self.checked.lock().unwrap().as_ref().is_some_and(recent) {
            return Ok(());
        }
        let _busy = Busy::new(&self.checking);
        #[cfg(windows)]
        let position = {
            let at = live.index.read().unwrap().journal.ok_or(Lost)?;
            let changes = journal::changes(&self.root, at, MAX_CHANGED)?;
            mark_changed(&mut live.index.write().unwrap(), &changes);
            changes.position
        };
        let stale = {
            let ix = live.index.read().unwrap();
            // The journal speaks for the whole drive, so all of it is done.
            if cfg!(windows) { stale_dirs(&ix, 0, true, cancel, gentle) } else { stale_dirs(&ix, under, hidden, cancel, gentle) }
        };
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        if !stale.is_empty() {
            let kids = kids_of(&live.index.read().unwrap(), &stale);
            let before = live.index.read().unwrap().len();
            crawl(live, stale, kids, Crawl { gentle, ..Crawl::new(&Skip::whole_disk(), cancel) });
            self.dirty.store(true, Ordering::Relaxed);
            let ix = live.index.read().unwrap();
            // Much of the list is about things that are gone: tidy up.
            if ix.len() > 50_000 && ix.len() / 4096 != before / 4096 {
                let alive = ix.alive().iter().filter(|a| **a).count();
                if alive < ix.len() / 4 * 3 {
                    let tidy = Live::finished(ix.compact());
                    #[cfg(windows)]
                    if !cancel.load(Ordering::Relaxed) {
                        tidy.index.write().unwrap().journal = Some(position);
                    }
                    *self.current.lock().unwrap() = Some(tidy);
                    return Ok(());
                }
            }
        }
        if !cancel.load(Ordering::Relaxed) {
            #[cfg(windows)]
            {
                live.index.write().unwrap().journal = Some(position);
            }
            *self.checked.lock().unwrap() = Some((under, hidden, Instant::now()));
            *self.last_check.lock().unwrap() = Some(SystemTime::now());
        }
        Ok(())
    }

    /// Read the folders under `under` again (network drives), those never read
    /// first. What was read after `started`, or shortly before, is current.
    pub fn reread(&self, live: &Arc<Live>, under: &Path, hidden: bool, started: SystemTime, cancel: &AtomicBool, reading: &Reading) {
        let Some(_work) = self.claim(cancel) else { return };
        let _busy = Busy::new(&self.checking);
        let (jobs, kids, sure) = {
            let ix = live.index.read().unwrap();
            let Some(under) = ix.find(under) else { return };
            let (from, now) = (nanos(started - FRESH), nanos(SystemTime::now()));
            let mut dirs = ix.reach(under, hidden);
            dirs.retain(|&(_, stamp)| !(from..=now).contains(&stamp));
            dirs.sort_by_key(|d| d.1);
            let sure = dirs.first().is_none_or(|d| d.1 != NEVER);
            let jobs: Vec<_> = dirs.iter().map(|&(d, _)| (d, ix.path(d))).collect();
            let kids = kids_of(&ix, &jobs);
            (jobs, kids, sure)
        };
        reading.set(|at| (at.total, at.sure, at.started) = (jobs.len(), sure, Instant::now()));
        if !jobs.is_empty() {
            let skip = Skip::whole_disk();
            crawl(live, jobs, kids, Crawl { hidden, far: true, reading: Some(reading), ..Crawl::new(&skip, cancel) });
            self.dirty.store(true, Ordering::Relaxed);
        }
        if cancel.load(Ordering::Relaxed) || under != self.root {
            return;
        }
        *self.last_check.lock().unwrap() = Some(SystemTime::now());
        // Folders that didn't answer are still to be read.
        if live.index.read().unwrap().unread(0, hidden).is_empty() && !self.whole.swap(true, Ordering::Relaxed) {
            self.save();
        }
    }

    fn save(&self) {
        let Some(live) = self.current() else { return };
        let _busy = Busy::new(&self.saving);
        self.dirty.store(false, Ordering::Relaxed);
        *self.saved.lock().unwrap() = Instant::now();
        let tidy = live.index.read().unwrap().compact();
        if let Err(e) = tidy.save(&self.file) {
            crate::crash::log(&format!("could not save the search list: {e}"));
        }
    }

    pub fn save_if_due(self: &Arc<Self>) {
        if self.dirty.load(Ordering::Relaxed) && self.saved.lock().unwrap().elapsed() > SAVE_EVERY {
            self.save();
        }
    }
}

/// What the journal said, noted in the list: those folders are listed again.
#[cfg(windows)]
fn mark_changed(ix: &mut Index, c: &journal::Changes) {
    if c.folders.is_empty() && c.moved.is_empty() {
        return;
    }
    let at: HashMap<(u32, u32), u32> = ix
        .dirs
        .iter()
        .filter(|&&d| d != 0 && ix.flags[d as usize] & (GONE | SKIP) == 0)
        .map(|&d| ((ix.parent[d as usize], ix.name[d as usize]), d))
        .collect();
    let find = |ix: &Index, p: &Path| {
        p.strip_prefix(&ix.root).ok()?.components().try_fold(0u32, |n, part| {
            at.get(&(n, ix.names.find(&os_bytes(part.as_os_str()))?)).copied()
        })
    };
    let moved: Vec<u32> = c.moved.iter().filter_map(|p| find(ix, p)).filter(|&n| n != 0).collect();
    let folders: Vec<u32> = c.folders.iter().filter_map(|p| find(ix, p)).collect();
    // A folder moved onto an old name brings other contents: read it anew.
    for n in moved {
        ix.flags[n as usize] |= GONE;
    }
    for n in folders {
        ix.set_stamp(n, NEVER);
    }
}

/// The folders under `under` that are not what they were when last listed.
fn stale_dirs(ix: &Index, under: u32, hidden: bool, cancel: &AtomicBool, gentle: bool) -> Vec<(u32, PathBuf)> {
    let mut open = vec![false; ix.len()];
    open[under as usize] = true;
    let mut dirs = Vec::new();
    for (&d, &stamp) in ix.dirs.iter().zip(&ix.stamps) {
        let i = d as usize;
        if d != under {
            let f = ix.flags[i];
            open[i] = d > under && open[ix.parent[i] as usize] && f & (GONE | SKIP) == 0 && (hidden || f & HIDDEN == 0);
        }
        // On Windows only the folders marked by the journal are of interest.
        if open[i] && (cfg!(unix) || stamp == NEVER) {
            dirs.push((d, stamp));
        }
    }
    let at = AtomicUsize::new(0);
    let out = Mutex::new(Vec::new());
    let work = || {
        let mut mine = Vec::new();
        while !cancel.load(Ordering::Relaxed) {
            let k = at.fetch_add(256, Ordering::Relaxed);
            let Some(part) = dirs.get(k..(k + 256).min(dirs.len())).filter(|p| !p.is_empty()) else { break };
            for &(d, stamp) in part {
                let p = ix.path(d);
                // A folder that is gone shows in its parent.
                if stamp == NEVER || stamp_of(&p).is_some_and(|now| now != stamp) {
                    mine.push((d, p));
                }
            }
        }
        out.lock().unwrap().extend(mine);
    };
    std::thread::scope(|s| {
        for _ in 0..threads().min(dirs.len() / 256 + 1) {
            s.spawn(|| {
                if gentle {
                    lower_priority();
                }
                work();
            });
        }
    });
    out.into_inner().unwrap()
}

fn kids_of(ix: &Index, dirs: &[(u32, PathBuf)]) -> HashMap<u32, Vec<u32>> {
    let mut mark = vec![false; ix.len()];
    for (d, _) in dirs {
        mark[*d as usize] = true;
    }
    let mut out: HashMap<u32, Vec<u32>> = HashMap::new();
    for i in 1..ix.len() {
        if mark[ix.parent[i] as usize] && ix.flags[i] & GONE == 0 {
            out.entry(ix.parent[i]).or_default().push(i as u32);
        }
    }
    out
}

/// The lists of places on network drives. There is one for each place that was
/// searched, filled by those searches alone: nothing else wakes the drive.
pub struct Far {
    dir: PathBuf,
    /// Last used last.
    slots: Mutex<Vec<Arc<Slot>>>,
    is_far: fn(&Path) -> bool,
}

impl Far {
    pub fn new(dir: PathBuf, is_far: fn(&Path) -> bool) -> Arc<Self> {
        Arc::new(Self { dir, slots: Mutex::default(), is_far })
    }

    fn load(&self) {
        let mut files: Vec<_> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("far-") && e.path().extension().is_some_and(|x| x == "idx"))
            .map(|e| (e.metadata().and_then(|m| m.modified()).ok(), e.path()))
            .collect();
        files.sort();
        let slots = files.into_iter().filter_map(|(_, f)| Index::load(&f)).map(|ix| Slot::new_far(ix.root, &self.dir));
        *self.slots.lock().unwrap() = slots.collect();
    }

    pub fn has(&self, p: &Path) -> bool {
        (self.is_far)(p)
    }

    /// The list that knows `root`, or a new one for it.
    pub fn slot(&self, root: &Path) -> Arc<Slot> {
        let mut slots = self.slots.lock().unwrap();
        let knows = |s: &Arc<Slot>| {
            root.starts_with(&s.root) && s.current().is_some_and(|l| l.index.read().unwrap().find(root).is_some())
        };
        let slot = match slots.iter().position(knows) {
            Some(k) => slots.remove(k),
            None => Slot::new_far(root.to_path_buf(), &self.dir),
        };
        slots.push(slot.clone());
        if slots.len() > MAX_FAR {
            let _ = std::fs::remove_file(&slots.remove(0).file);
        }
        slot
    }

    /// Lists of folders that the finished list `by` has as well are not needed.
    pub fn tidy(&self, by: &Slot) {
        if !by.whole.load(Ordering::Relaxed) {
            return;
        }
        let Some(live) = by.current() else { return };
        self.slots.lock().unwrap().retain(|s| {
            let twice = s.root != by.root && live.index.read().unwrap().find(&s.root).is_some();
            if twice {
                s.dirty.store(false, Ordering::Relaxed);
                let _ = std::fs::remove_file(&s.file);
            }
            !twice
        });
    }
}

/// Whether `p` is on a network drive.
fn is_far(p: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        match p.components().next() {
            Some(Component::Prefix(x)) if matches!(x.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)) => !fs::is_unc_server(p),
            _ => fs::remote_drives().iter().any(|d| p.starts_with(d)),
        }
    }
    #[cfg(not(windows))]
    {
        network_mounts().iter().any(|m| p.starts_with(m))
    }
}

/// The lists for network drives. They are only kept in memory when `start` was
/// not called.
pub fn far() -> Arc<Far> {
    static NONE: OnceLock<Arc<Far>> = OnceLock::new();
    match SERVICE.get() {
        Some(s) => s.far.clone(),
        None => NONE.get_or_init(|| Far::new(std::env::temp_dir().join("circleback-none"), is_far)).clone(),
    }
}

struct Service {
    far: Arc<Far>,
    dir: PathBuf,
    slots: Mutex<Vec<Arc<Slot>>>,
    /// The drives were looked for at least once.
    looked: AtomicBool,
}

static SERVICE: OnceLock<Service> = OnceLock::new();

/// The drives whose names can be kept.
fn roots() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        fs::fixed_drives().into_iter().filter(|p| journal::usable(p)).collect()
    }
    #[cfg(not(windows))]
    {
        vec![PathBuf::from("/")]
    }
}

/// The lists of the drives that are there now, in the order of their
/// letters. Empty when `start` was not called.
pub fn slots() -> Vec<Arc<Slot>> {
    let Some(s) = SERVICE.get() else { return Vec::new() };
    let roots = roots();
    let mut slots = s.slots.lock().unwrap();
    for slot in slots.iter() {
        slot.present.store(roots.contains(&slot.root), Ordering::Relaxed);
    }
    let found = roots
        .into_iter()
        .map(|r| {
            if let Some(slot) = slots.iter().find(|s| s.root == r) {
                return slot.clone();
            }
            let slot = Slot::new(r, &s.dir);
            if let Some(ix) = Index::load(&slot.file).filter(|ix| ix.root == slot.root) {
                *slot.current.lock().unwrap() = Some(Live::finished(ix));
            }
            slots.push(slot.clone());
            slot
        })
        .collect();
    s.looked.store(true, Ordering::Relaxed);
    found
}

/// What is going on with the lists. None while the saved ones are being read.
/// Never waits, so the window can ask at any time.
pub fn status() -> Option<Vec<Status>> {
    let s = SERVICE.get()?;
    let slots = s.slots.try_lock().ok().filter(|_| s.looked.load(Ordering::Relaxed))?;
    let far = s.far.slots.try_lock().ok()?;
    let near = slots.iter().filter(|s| s.present.load(Ordering::Relaxed));
    Some(near.chain(far.iter()).map(|s| s.status()).collect())
}

/// Read the saved lists, then bring them up to date in the background (or
/// make them, the first time). `dir` is where they are saved.
pub fn start(dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    if SERVICE.set(Service { far: Far::new(dir.clone(), is_far), dir, slots: Mutex::new(Vec::new()), looked: AtomicBool::new(false) }).is_err() {
        return;
    }
    std::thread::spawn(|| {
        far().load();
        let slots = slots();
        // Let the window come up first.
        std::thread::sleep(Duration::from_secs(2));
        for slot in slots {
            let done = slot.current().is_some_and(|live| {
                slot.catch_up(&live, &slot.root, true, &AtomicBool::new(false), true).is_ok()
            });
            if !done {
                slot.building();
            }
        }
    });
}

/// Where the lists are saved.
pub fn default_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("CircleBack").join("search"));
    }
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    Some(cache.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?.join("circleback"))
}

/// Save what changed. Called when the app closes.
pub fn stop() {
    let Some(s) = SERVICE.get() else { return };
    let Ok(slots) = s.slots.try_lock() else { return };
    let far = s.far.slots.try_lock().map(|v| v.clone()).unwrap_or_default();
    for slot in slots.iter().chain(&far).filter(|s| s.dirty.load(Ordering::Relaxed)) {
        slot.save();
    }
}

#[cfg(windows)]
mod journal {
    //! NTFS keeps a journal of what changes on a drive. Reading which folders
    //! changed needs no administrator rights on Windows 10 1709 and later.

    use std::collections::HashSet;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::*;
    use windows::core::PCWSTR;

    use super::Lost;

    pub struct Changes {
        /// Folders in which something appeared, went or was renamed.
        pub folders: Vec<PathBuf>,
        /// Folders that got their present name or place.
        pub moved: Vec<PathBuf>,
        pub position: (u64, i64),
    }

    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    const SHARE: FILE_SHARE_MODE = FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0);

    fn open(p: &Path) -> Option<Handle> {
        let w: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            CreateFileW(PCWSTR(w.as_ptr()), FILE_READ_ATTRIBUTES.0, SHARE, None, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, None)
        }
        .ok()
        .map(Handle)
    }

    fn query(h: &Handle) -> Option<USN_JOURNAL_DATA_V0> {
        let mut d = USN_JOURNAL_DATA_V0::default();
        let mut got = 0;
        unsafe {
            DeviceIoControl(
                h.0,
                FSCTL_QUERY_USN_JOURNAL,
                None,
                0,
                Some(&mut d as *mut _ as *mut _),
                size_of_val(&d) as u32,
                Some(&mut got),
                None,
            )
        }
        .ok()?;
        Some(d)
    }

    /// Where the journal stands now.
    pub fn position(root: &Path) -> Option<(u64, i64)> {
        let d = query(&open(root)?)?;
        Some((d.UsnJournalID, d.NextUsn))
    }

    /// About how many files an NTFS drive holds: the size of its file table.
    pub fn file_count(root: &Path) -> Option<usize> {
        let h = open(root)?;
        let mut d = NTFS_VOLUME_DATA_BUFFER::default();
        let mut got = 0;
        unsafe {
            DeviceIoControl(
                h.0,
                FSCTL_GET_NTFS_VOLUME_DATA,
                None,
                0,
                Some(&mut d as *mut _ as *mut _),
                size_of_val(&d) as u32,
                Some(&mut got),
                None,
            )
        }
        .ok()?;
        usize::try_from(d.MftValidDataLength / i64::from(d.BytesPerFileRecordSegment).max(1)).ok()
    }

    /// Whether this drive has a journal we may read, and is not another
    /// name for a folder elsewhere.
    pub fn usable(root: &Path) -> bool {
        let Some(at) = position(root) else { return false };
        open(root).and_then(|h| path_of(&h)).is_some_and(|p| p == root) && changes(root, at, 1000).is_ok()
    }

    fn path_of(h: &Handle) -> Option<PathBuf> {
        let mut buf = vec![0u16; 1024];
        let mut n = unsafe { GetFinalPathNameByHandleW(h.0, &mut buf, FILE_NAME_NORMALIZED) } as usize;
        if n >= buf.len() {
            buf.resize(n + 1, 0);
            n = unsafe { GetFinalPathNameByHandleW(h.0, &mut buf, FILE_NAME_NORMALIZED) } as usize;
        }
        if n == 0 || n >= buf.len() {
            return None;
        }
        let prefix: Vec<u16> = r"\\?\".encode_utf16().collect();
        let s = buf[..n].strip_prefix(prefix.as_slice()).unwrap_or(&buf[..n]);
        Some(PathBuf::from(std::ffi::OsString::from_wide(s)))
    }

    fn by_id(volume: &Handle, id: u64) -> Option<PathBuf> {
        let d = FILE_ID_DESCRIPTOR {
            dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
            Type: FileIdType,
            Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: id as i64 },
        };
        let h = unsafe { OpenFileById(volume.0, &d, FILE_READ_ATTRIBUTES.0, SHARE, None, FILE_FLAG_BACKUP_SEMANTICS) }.ok()?;
        path_of(&Handle(h))
    }

    /// What changed since `from`.
    pub fn changes(root: &Path, from: (u64, i64), max: usize) -> Result<Changes, Lost> {
        let h = open(root).ok_or(Lost)?;
        let now = query(&h).ok_or(Lost)?;
        if now.UsnJournalID != from.0 || from.1 < now.FirstUsn || from.1 > now.NextUsn {
            return Err(Lost);
        }
        let mut ask = READ_USN_JOURNAL_DATA_V1 {
            StartUsn: from.1,
            ReasonMask: USN_REASON_FILE_CREATE
                | USN_REASON_FILE_DELETE
                | USN_REASON_RENAME_OLD_NAME
                | USN_REASON_RENAME_NEW_NAME
                | USN_REASON_BASIC_INFO_CHANGE
                | USN_REASON_REPARSE_POINT_CHANGE,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 0,
            UsnJournalID: from.0,
            MinMajorVersion: 2,
            MaxMajorVersion: 2,
        };
        // Records hold 64-bit numbers, so the buffer is aligned for them.
        let mut buf = vec![0u64; 1 << 13];
        let (mut folders, mut moved) = (HashSet::new(), HashSet::new());
        // One read past the end too: it proves that reading is allowed.
        loop {
            let mut got = 0u32;
            unsafe {
                DeviceIoControl(
                    h.0,
                    FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
                    Some(&ask as *const _ as *const _),
                    size_of_val(&ask) as u32,
                    Some(buf.as_mut_ptr() as *mut _),
                    (buf.len() * 8) as u32,
                    Some(&mut got),
                    None,
                )
            }
            .map_err(|_| Lost)?;
            if got < 8 {
                break;
            }
            let next = buf[0] as i64;
            let mut at = 8usize;
            while at + size_of::<USN_RECORD_V2>() <= got as usize {
                let r = unsafe { std::ptr::read_unaligned((buf.as_ptr() as *const u8).add(at) as *const USN_RECORD_V2) };
                if r.RecordLength == 0 {
                    break;
                }
                if r.MajorVersion == 2 {
                    folders.insert(r.ParentFileReferenceNumber);
                    if r.Reason & USN_REASON_RENAME_NEW_NAME != 0 && r.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                        moved.insert(r.FileReferenceNumber);
                    }
                    if folders.len() > max {
                        return Err(Lost);
                    }
                }
                at += r.RecordLength as usize;
            }
            if next <= ask.StartUsn {
                break;
            }
            ask.StartUsn = next;
            if next >= now.NextUsn {
                break;
            }
        }
        let paths = |ids: HashSet<u64>| ids.into_iter().filter_map(|id| by_id(&h, id)).collect();
        Ok(Changes { folders: paths(folders), moved: paths(moved), position: (from.0, ask.StartUsn) })
    }
}

#[cfg(test)]
impl Slot {
    pub fn for_test(root: PathBuf, dir: &Path) -> Arc<Self> {
        Self::new(root, dir)
    }

    /// As if everything had been read an hour ago; saved.
    pub fn age(&self) {
        for s in &mut self.current().unwrap().index.write().unwrap().stamps {
            *s -= if *s == NEVER { 0 } else { 3_600_000_000_000 };
        }
        self.save();
    }

    pub fn wait_built(self: &Arc<Self>) -> Arc<Live> {
        let l = self.building();
        while !l.done.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.current().unwrap()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Microseconds each folder takes longer, for a slow drive.
    pub static DELAY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn all(live: &Live) -> Vec<String> {
        let ix = live.index.read().unwrap();
        let alive = ix.alive();
        let mut v: Vec<String> = (1..ix.len())
            .filter(|&i| alive[i])
            .map(|i| ix.path(i as u32).strip_prefix(&ix.root).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        v.sort();
        v
    }

    fn on_disk(root: &Path) -> Vec<String> {
        fn go(p: &Path, root: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(p).unwrap().flatten() {
                out.push(e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
                if e.file_type().unwrap().is_dir() {
                    go(&e.path(), root, out);
                }
            }
        }
        let mut v = Vec::new();
        go(root, root, &mut v);
        v.sort();
        v
    }

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cb-index-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // As the journal writes it (no short names).
        let d = d.canonicalize().unwrap();
        let s = d.to_string_lossy().into_owned();
        PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
    }

    #[test]
    fn follows_changes_and_survives_a_restart() {
        let base = temp("follow");
        let root = base.join("tree");
        for d in ["a/b/c", "x/y", "swap/in", "other/in"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["a/1.txt", "a/b/2.txt", "a/b/c/3.txt", "x/y/4.txt", "swap/in/old.txt", "other/in/new.txt"] {
            std::fs::write(root.join(f), b"x").unwrap();
        }
        let slot = Slot::for_test(root.clone(), &base);
        let live = slot.wait_built();
        assert_eq!(all(&live), on_disk(&root));
        let st = slot.status();
        assert_eq!(st.names, on_disk(&root).len());
        assert!(st.checked.is_some());
        assert_eq!(live.progress.load(Ordering::Relaxed), 1000);

        std::fs::write(root.join("a/b/c/new.txt"), b"x").unwrap();
        std::fs::remove_dir_all(root.join("x")).unwrap();
        std::fs::rename(root.join("a/1.txt"), root.join("a/one.txt")).unwrap();
        std::fs::create_dir_all(root.join("deep/er/est")).unwrap();
        std::fs::write(root.join("deep/er/est/z.txt"), b"x").unwrap();
        // A folder takes the place of another one with the same inner names.
        std::fs::remove_dir_all(root.join("swap")).unwrap();
        std::fs::rename(root.join("other"), root.join("swap")).unwrap();
        let go = AtomicBool::new(false);
        slot.catch_up(&live, &root, true, &go, false).unwrap();
        assert_eq!(all(&live), on_disk(&root));

        // Saved, loaded, and changed in between.
        slot.save();
        let loaded = Index::load(&slot.file).unwrap();
        std::fs::write(root.join("swap/in/later.txt"), b"x").unwrap();
        std::fs::remove_file(root.join("a/b/2.txt")).unwrap();
        let slot = Slot::for_test(root.clone(), &base);
        let live = Live::finished(loaded);
        *slot.current.lock().unwrap() = Some(live.clone());
        slot.catch_up(&live, &root, true, &go, false).unwrap();
        assert_eq!(all(&live), on_disk(&root));
        assert!(live.index.read().unwrap().find(&root.join("swap/in")).is_some());
        assert!(live.index.read().unwrap().find(&root.join("x")).is_none());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_estimate_stays_in_bounds() {
        assert_eq!(how_far(50, 100, 0, 0), 500);
        assert_eq!(how_far(500, 100, 0, 0), 990);
        assert_eq!(how_far(50, 0, 1, 40), 0);
        assert_eq!(how_far(50, 0, 30, 10), 500);
        assert_eq!(how_far(50, 0, 30, 0), 990);
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_tells_how_many_files_it_has() {
        let n = journal::file_count(Path::new(r"C:\")).unwrap();
        assert!((10_000..100_000_000).contains(&n), "{n}");
    }

    #[test]
    fn a_damaged_file_is_refused() {
        let base = temp("damage");
        std::fs::create_dir_all(base.join("tree/a/b")).unwrap();
        let slot = Slot::for_test(base.join("tree"), &base);
        slot.wait_built();
        // It is saved by itself once it is built: not over what is tried below.
        while !slot.file.exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
        slot.save();
        let good = std::fs::read(&slot.file).unwrap();
        assert!(Index::load(&slot.file).is_some());
        for cut in [0, 5, 20, good.len() / 2, good.len() - 1] {
            std::fs::write(&slot.file, &good[..cut]).unwrap();
            assert!(Index::load(&slot.file).is_none(), "cut at {cut}");
        }
        // Any single wrong byte: refused or harmless, never a crash.
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 0xff;
            std::fs::write(&slot.file, &bad).unwrap();
            if let Some(ix) = Index::load(&slot.file) {
                ix.compact();
            }
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn links_are_listed_but_not_entered() {
        let base = temp("links");
        std::fs::create_dir_all(base.join("tree/real")).unwrap();
        std::fs::write(base.join("tree/real/f"), b"x").unwrap();
        std::os::unix::fs::symlink(base.join("tree"), base.join("tree/real/loop")).unwrap();
        let live = Slot::for_test(base.join("tree"), &base).wait_built();
        assert_eq!(all(&live), ["real", "real/f", "real/loop"]);
        assert!(live.index.read().unwrap().find(&base.join("tree/real/loop")).is_none());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn network_mounts_are_recognised() {
        let m = parse_mounts(
            "36 35 98:0 / / rw,noatime shared:1 - btrfs /dev/sda rw\n\
             40 36 0:50 / /mnt/my\\040nas rw - cifs //nas/share rw\n\
             41 36 0:51 / /home/t/cloud rw - fuse.rclone r: rw\n\
             42 36 8:17 / /mnt/usb rw - fuseblk /dev/sdb1 rw\n",
        );
        let mut m: Vec<_> = m.into_iter().collect();
        m.sort();
        assert_eq!(m, [PathBuf::from("/home/t/cloud"), PathBuf::from("/mnt/my nas")]);
    }
}
