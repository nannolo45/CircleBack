//! What Ctrl+Z needs to know after a restart: each operation that can be
//! undone is a small file in the settings folder, written when the operation
//! ends and removed when it is undone, so several windows can share them.
//!
//! Files can have changed since then. Every step has a [`Mark`]: how the item
//! looked right after the operation. An undo only touches what still looks
//! like that, and never puts anything in the place of something else.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// One step that reverses part of an operation. Steps run last to first.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum UndoStep {
    /// Something was moved or renamed from `was` to `now`.
    MoveBack { now: PathBuf, was: PathBuf },
    /// Something was created here: send it to the Recycle Bin.
    Remove(PathBuf),
    /// Something at this path went to the Recycle Bin: bring it back.
    Restore(PathBuf),
    /// Something at `was` went to CircleBack's own bin: bring it back.
    FromBin { now: PathBuf, was: PathBuf },
    /// A folder was made to hold what was moved: remove it if it is empty
    /// again at the end.
    RemoveEmptyDir(PathBuf),
    /// A folder was removed because all it held was moved out: make it again,
    /// before anything goes back into it.
    MakeDir(PathBuf),
}

impl UndoStep {
    /// Where the undo brings something back to.
    pub fn back_to(&self) -> Option<&Path> {
        match self {
            UndoStep::MoveBack { was: p, .. } | UndoStep::FromBin { was: p, .. } | UndoStep::Restore(p) => Some(p),
            UndoStep::Remove(_) | UndoStep::RemoveEmptyDir(_) | UndoStep::MakeDir(_) => None,
        }
    }

    fn paths(&self) -> impl Iterator<Item = &Path> {
        let (a, b) = match self {
            UndoStep::MoveBack { now, was } | UndoStep::FromBin { now, was } => (now, Some(was)),
            UndoStep::Remove(p) | UndoStep::RemoveEmptyDir(p) | UndoStep::MakeDir(p) | UndoStep::Restore(p) => (p, None),
        };
        std::iter::once(a).chain(b).map(PathBuf::as_path)
    }
}

/// An operation that can be undone.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UndoEntry {
    pub label: String,
    pub steps: Vec<UndoStep>,
    /// How things looked afterwards, for each step. None: nobody could tell.
    marks: Vec<Option<Mark>>,
    /// The drives it needs, other than the system's own.
    drives: Vec<PathBuf>,
    /// When the operation ran, in seconds since 1970.
    pub started: i64,
    pub ended: i64,
    /// Done by the folder rules by themselves.
    pub auto: bool,
    /// From an earlier run, or from another window.
    #[serde(skip)]
    pub old: bool,
    #[serde(skip)]
    file: Option<PathBuf>,
}

pub fn now() -> i64 {
    secs(SystemTime::now())
}

fn secs(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

impl UndoEntry {
    /// Right after the operation that began at `started`. Looks at the disk.
    pub fn new(label: String, steps: Vec<UndoStep>, started: i64, auto: bool) -> Self {
        let marks = steps
            .iter()
            .map(|s| match s {
                UndoStep::MoveBack { now, .. } | UndoStep::FromBin { now, .. } => Mark::of(now, false).ok(),
                UndoStep::Remove(p) => Mark::of(p, true).ok(),
                UndoStep::Restore(_) | UndoStep::RemoveEmptyDir(_) | UndoStep::MakeDir(_) => None,
            })
            .collect();
        let mut drives: Vec<PathBuf> = Vec::new();
        // Thousands of files are often in a few folders.
        let mut folders: HashSet<&Path> = HashSet::new();
        for d in steps.iter().flat_map(UndoStep::paths).filter_map(Path::parent) {
            if folders.insert(d)
                && let Some(top) = drive_of(d)
                && !drives.contains(&top)
            {
                drives.push(top);
            }
        }
        Self { label, steps, marks, drives, started, ended: now(), auto, old: false, file: None }
    }

    /// A drive this needs that isn't connected.
    pub fn missing_drive(&self) -> Option<&Path> {
        self.drives.iter().map(PathBuf::as_path).find(|d| !is_connected(d))
    }

    /// Whether the item of step `k` is still what the operation left there.
    /// Err: it is gone, or can't be looked at.
    pub fn untouched(&self, k: usize) -> io::Result<bool> {
        let (p, whole) = match &self.steps[k] {
            UndoStep::MoveBack { now, .. } | UndoStep::FromBin { now, .. } => (now, false),
            UndoStep::Remove(p) => (p, true),
            UndoStep::Restore(_) | UndoStep::RemoveEmptyDir(_) | UndoStep::MakeDir(_) => return Ok(true),
        };
        // Gone matters first, a folder needn't be read for that.
        p.symlink_metadata()?;
        let Some(then) = self.marks.get(k).and_then(Option::as_ref) else { return Ok(false) };
        let now = Mark::of(p, whole)?;
        Ok(if whole { now.same_contents(then) } else { now.same_item(then) })
    }

    /// The names of what it is about, for a question.
    pub fn about(&self) -> Vec<&Path> {
        let mut seen = HashSet::new();
        self.steps
            .iter()
            .filter(|s| !matches!(s, UndoStep::RemoveEmptyDir(_) | UndoStep::MakeDir(_)))
            .filter_map(|s| s.paths().last())
            .filter(|p| seen.insert(*p))
            .collect()
    }

    pub fn same_as(&self, o: &Self) -> bool {
        self.file.is_some() && self.file == o.file
    }
}

// ----------------------------------------------------------------------
// How things looked

/// Time stamps of some drives (and of files that were just written over the
/// network) are off by this much.
const SLACK: i64 = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Mark {
    kind: Kind,
    size: u64,
    modified: Option<i64>,
    /// A file keeps this when it is renamed or edited; another one that took
    /// its name has its own.
    created: Option<i64>,
    /// What is in the folder, if that matters.
    tree: Option<Tree>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum Kind {
    File,
    Folder,
    Link,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Tree {
    /// Names and sizes of everything in it, in any order.
    names: u64,
    /// The same with the dates.
    dates: u64,
    newest: i64,
}

/// What the system puts into folders by itself when they are looked at.
fn is_clutter(name: &std::ffi::OsStr) -> bool {
    name == "Thumbs.db" || name == ".DS_Store"
}

impl Mark {
    /// `whole`: with everything that is in a folder.
    fn of(p: &Path, whole: bool) -> io::Result<Self> {
        let m = p.symlink_metadata()?;
        let kind = kind(&m);
        Ok(Mark {
            kind,
            size: if kind == Kind::Folder { 0 } else { m.len() },
            modified: m.modified().ok().map(secs),
            created: m.created().ok().map(secs),
            tree: if whole && kind == Kind::Folder { Some(Tree::of(p)?) } else { None },
        })
    }

    fn same_contents(&self, o: &Self) -> bool {
        self.kind == o.kind
            && match (&self.tree, &o.tree) {
                (Some(now), Some(then)) => now.names == then.names && (now.dates == then.dates || now.newest <= then.newest + SLACK),
                (None, None) => self.size == o.size && near(self.modified, o.modified),
                _ => false,
            }
    }

    /// The same file, edited or not. A folder only has to be a folder.
    fn same_item(&self, o: &Self) -> bool {
        self.kind == o.kind && (self.kind == Kind::Folder || near(self.created, o.created) || self.same_contents(o))
    }
}

fn near(a: Option<i64>, b: Option<i64>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if (a - b).abs() <= SLACK)
}

fn kind(m: &std::fs::Metadata) -> Kind {
    if m.file_type().is_symlink() {
        Kind::Link
    } else if m.is_dir() {
        Kind::Folder
    } else {
        Kind::File
    }
}

impl Tree {
    fn of(root: &Path) -> io::Result<Self> {
        let mut t = Tree { newest: i64::MIN, ..Tree::default() };
        let mut todo = vec![root.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(&d)? {
                let e = e?;
                if is_clutter(&e.file_name()) {
                    continue;
                }
                let (p, m) = (e.path(), e.metadata()?);
                let k = kind(&m);
                let mut h = Sha256::new();
                h.update(p.strip_prefix(root).unwrap_or(&p).as_os_str().as_encoded_bytes());
                h.update([0, k as u8]);
                let first = |h: &Sha256| u64::from_le_bytes(h.clone().finalize()[..8].try_into().unwrap_or_default());
                if k == Kind::Folder {
                    // Its date changes with what comes and goes, which counts
                    // by itself.
                    todo.push(p);
                } else {
                    h.update(m.len().to_le_bytes());
                }
                // Added up, so that the order doesn't matter.
                t.names = t.names.wrapping_add(first(&h));
                if let (false, Ok(at)) = (k == Kind::Folder, m.modified()) {
                    h.update(at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos()).to_le_bytes());
                    t.newest = t.newest.max(secs(at));
                }
                t.dates = t.dates.wrapping_add(first(&h));
            }
        }
        Ok(t)
    }
}

// ----------------------------------------------------------------------
// Drives

#[cfg(windows)]
fn drive_of(p: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let Some(Component::Prefix(x)) = p.components().next() else { return None };
    let mut root = PathBuf::from(x.as_os_str());
    root.push("\\");
    Some(root)
}

#[cfg(windows)]
fn is_connected(drive: &Path) -> bool {
    drive.metadata().is_ok()
}

#[cfg(unix)]
fn device(p: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    p.metadata().ok().map(|m| m.dev())
}

/// Where the drive is mounted.
#[cfg(unix)]
fn drive_of(p: &Path) -> Option<PathBuf> {
    let p = p.ancestors().find_map(|a| a.canonicalize().ok())?;
    let dev = device(&p)?;
    let top = p.ancestors().take_while(|a| device(a) == Some(dev)).last()?;
    (top != Path::new("/")).then(|| top.to_path_buf())
}

#[cfg(unix)]
fn is_connected(drive: &Path) -> bool {
    // The folder can outlive the drive that was mounted in it.
    device(drive).is_some_and(|d| drive.parent().and_then(device) != Some(d))
}

// ----------------------------------------------------------------------
// The files

const KEEP_DAYS: u64 = 30;
pub const MOST: usize = 100;

struct Store {
    dir: PathBuf,
    /// Tells this run's files from others.
    run: u64,
}

static STORE: OnceLock<Store> = OnceLock::new();

fn millis() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Keep what can be undone in `dir` from now on.
pub fn keep_in(dir: PathBuf) {
    let _ = STORE.set(Store { dir, run: millis() << 20 | u64::from(std::process::id()) & 0xf_ffff });
}

/// So that it can still be undone after a restart. Without that it can be
/// undone until CircleBack is closed.
pub fn save(u: &mut UndoEntry) {
    if let Some(s) = STORE.get()
        && let Err(e) = s.save(u)
    {
        crate::crash::log(&format!("could not save what can be undone: {e}"));
    }
}

/// What earlier runs and other windows left, oldest first.
pub fn load() -> Vec<UndoEntry> {
    STORE.get().map(Store::load).unwrap_or_default()
}

/// Before an undo. False: another window has undone it already.
pub fn take(u: &mut UndoEntry) -> bool {
    match u.file.take() {
        Some(f) => !matches!(std::fs::remove_file(f), Err(e) if e.kind() == io::ErrorKind::NotFound),
        None => true,
    }
}

/// Add to a list of what can be undone, and forget the oldest.
pub fn push(list: &mut Vec<UndoEntry>, u: UndoEntry) {
    list.push(u);
    while list.len() > MOST {
        take(&mut list.remove(0));
    }
}

impl Store {
    fn save(&self, u: &mut UndoEntry) -> io::Result<()> {
        static N: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(&self.dir)?;
        // The name has the time first, so names sort by age.
        let f = self.dir.join(format!("{:015}-{:x}-{}.json", millis(), self.run, N.fetch_add(1, Ordering::Relaxed)));
        let tmp = f.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec(u)?)?;
        std::fs::rename(&tmp, &f)?;
        u.file = Some(f);
        Ok(())
    }

    fn load(&self) -> Vec<UndoEntry> {
        let Ok(dir) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let too_old = millis().saturating_sub(KEEP_DAYS * 86_400_000);
        let ours = format!("-{:x}-", self.run);
        let mut files: Vec<(String, PathBuf)> = dir.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).collect();
        files.sort();
        files.reverse();
        let mut count: HashMap<bool, usize> = HashMap::new();
        let mut out = Vec::new();
        for (name, path) in files {
            let Some(at) = name.split('-').next().and_then(|t| t.parse::<u64>().ok()) else { continue };
            if at < too_old {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            // This run's own come by themselves.
            if name.contains(&ours) || !name.ends_with(".json") {
                continue;
            }
            let Some(mut u) = std::fs::read(&path).ok().and_then(|t| serde_json::from_slice::<UndoEntry>(&t).ok()) else { continue };
            let n = count.entry(u.auto).or_default();
            *n += 1;
            if *n > MOST {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            u.old = true;
            u.file = Some(path);
            out.push(u);
        }
        out.reverse();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cb-undolog-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn later(p: &Path, s: u64) {
        std::fs::File::options().write(true).open(p).unwrap().set_modified(SystemTime::now() + Duration::from_secs(s)).unwrap();
    }

    #[test]
    fn what_can_be_undone_outlives_the_program() {
        let d = dir("store");
        let f = d.join("Città фото.txt");
        std::fs::write(&f, "x").unwrap();
        let (first, second) = (Store { dir: d.join("undo"), run: 1 }, Store { dir: d.join("undo"), run: 2 });
        for k in 0..3 {
            let mut u = UndoEntry::new(format!("copy {k}"), vec![UndoStep::Remove(f.clone())], now(), k == 1);
            first.save(&mut u).unwrap();
            std::thread::sleep(Duration::from_millis(3));
        }
        assert!(first.load().is_empty(), "its own are in memory");
        // Not readable, half written, and too old.
        std::fs::write(d.join("undo").join(format!("{:015}-9-0.json", millis())), "{").unwrap();
        std::fs::write(d.join("undo").join(format!("{:015}-9-1.tmp", millis())), "{").unwrap();
        let ancient = d.join("undo").join(format!("{:015}-9-2.json", millis() - 31 * 86_400_000));
        std::fs::copy(std::fs::read_dir(d.join("undo")).unwrap().flatten().map(|e| e.path()).min().unwrap(), &ancient).unwrap();
        let mut all = second.load();
        assert_eq!(all.iter().map(|u| (u.label.as_str(), u.auto, u.old)).collect::<Vec<_>>(), [("copy 0", false, true), ("copy 1", true, true), ("copy 2", false, true)]);
        assert!(!ancient.exists());
        assert!(all[2].untouched(0).unwrap());
        // Two windows: only one gets it.
        let mut again = second.load().pop().unwrap();
        assert!(all[2].same_as(&again));
        assert!(take(&mut all[2]) && !take(&mut again));
        assert_eq!(second.load().len(), 2);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn changes_are_noticed() {
        let d = dir("marks");
        let t = d.join("t");
        std::fs::create_dir_all(t.join("in")).unwrap();
        std::fs::write(t.join("in/a"), "one").unwrap();
        std::fs::write(t.join("b"), "two").unwrap();
        let u = UndoEntry::new(String::new(), vec![UndoStep::Remove(t.clone()), UndoStep::Remove(t.join("b"))], now(), false);
        assert!(u.untouched(0).unwrap() && u.untouched(1).unwrap());
        // Something came and went, and the system's own files.
        std::fs::write(t.join("in/new"), "x").unwrap();
        assert!(!u.untouched(0).unwrap());
        std::fs::remove_file(t.join("in/new")).unwrap();
        std::fs::write(t.join("in/Thumbs.db"), "x").unwrap();
        assert!(u.untouched(0).unwrap());
        // An edit that keeps the size.
        std::fs::write(t.join("b"), "TWO").unwrap();
        later(&t.join("b"), 60);
        assert!(!u.untouched(0).unwrap() && !u.untouched(1).unwrap());
        std::fs::remove_file(t.join("b")).unwrap();
        assert_eq!(u.untouched(1).unwrap_err().kind(), io::ErrorKind::NotFound);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_drive_that_is_not_there() {
        let d = dir("drive");
        let mut u = UndoEntry::new(String::new(), vec![UndoStep::Remove(d.join("x"))], now(), false);
        assert_eq!(u.missing_drive(), None);
        u.drives.push(d.join("not-mounted"));
        assert!(u.missing_drive().is_some());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
