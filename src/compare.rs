//! Comparing two folders, subfolders included: what only one of them has, and
//! what is newer on one side. Nothing is changed here.
//!
//! Names, sizes and dates are read first, several folders at a time. Files of
//! the same size but another date are then read and compared, as many programs
//! don't keep the date when they copy. Same size and same date counts as the
//! same file.

use crate::fs::{self, Entry};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

/// Folders read at the same time: on a network most of it is waiting.
const READERS: usize = 6;
/// Memory cards and some network drives only keep every other second.
const SAME_TIME: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub fn other(self) -> Self {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Diff {
    /// The other side doesn't have it.
    Only(Side),
    /// Both have it, with other contents, and this side's is newer.
    Newer(Side),
    /// Other contents, and the dates don't say which is newer.
    Differs,
    /// A file here, a folder of that name there.
    Clash,
    /// Not known: not read yet, a link, or only in the cloud.
    Unsure,
    /// Could not be read.
    Unread,
}

/// How many differences there are in a folder.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Counts {
    /// Only on the left, only on the right. A missing folder counts once.
    pub only: [usize; 2],
    pub newer: [usize; 2],
    pub differs: usize,
    pub unsure: usize,
}

impl Counts {
    fn add(&mut self, d: Diff) {
        match d {
            Diff::Only(s) => self.only[s.index()] += 1,
            Diff::Newer(s) => self.newer[s.index()] += 1,
            Diff::Differs | Diff::Clash => self.differs += 1,
            Diff::Unsure | Diff::Unread => self.unsure += 1,
        }
    }
    pub fn none(&self) -> bool {
        *self == Self::default()
    }
}

/// What to show on a file or folder.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mark {
    Item(Diff),
    /// A folder that both have, with differences inside.
    Inside(Counts),
}

/// What to copy over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum What {
    Missing,
    Newer,
}

#[derive(Default)]
pub struct Found {
    /// The differences, by their path inside the folders.
    items: HashMap<PathBuf, Diff>,
    list: Vec<(PathBuf, Diff)>,
    /// Folders with differences somewhere inside.
    inside: HashMap<PathBuf, Counts>,
    pub total: Counts,
    /// Files that both sides have.
    pub files: u64,
    /// One of the two folders could not be read.
    pub error: Option<String>,
}

/// How a name is looked up. Windows doesn't tell A from a.
fn key(rel: &Path) -> PathBuf {
    if cfg!(windows) { PathBuf::from(rel.to_string_lossy().to_lowercase()) } else { rel.to_path_buf() }
}

fn join(root: &Path, rel: &Path) -> PathBuf {
    // Joining nothing would add a slash.
    if rel.as_os_str().is_empty() { root.to_path_buf() } else { root.join(rel) }
}

impl Found {
    fn new(mut list: Vec<(PathBuf, Diff)>, files: u64) -> Self {
        list.sort_by(|a, b| a.0.cmp(&b.0));
        let mut f = Found { files, ..Default::default() };
        for (rel, d) in &list {
            f.items.insert(key(rel), *d);
            f.total.add(*d);
            for a in rel.ancestors().skip(1).filter(|a| !a.as_os_str().is_empty()) {
                f.inside.entry(key(a)).or_default().add(*d);
            }
        }
        f.list = list;
        f
    }

    /// How many differences there are in all.
    pub fn list_len(&self) -> usize {
        self.list.len()
    }

    /// None: nothing is different about it.
    pub fn mark(&self, rel: &Path) -> Option<Mark> {
        let k = key(rel);
        if let Some(d) = self.items.get(&k) {
            return Some(Mark::Item(*d));
        }
        if let Some(c) = self.inside.get(&k) {
            return Some(Mark::Inside(*c));
        }
        // All of a missing folder is missing.
        k.ancestors().skip(1).find_map(|a| self.items.get(a)).filter(|d| matches!(d, Diff::Only(_))).map(|d| Mark::Item(*d))
    }

    /// What to copy from one side to the other, by the folder it goes to
    /// (paths inside the two folders). `within`: only these, and what is in
    /// them.
    pub fn plan(&self, from: Side, what: What, within: Option<&[PathBuf]>) -> Vec<(PathBuf, Vec<PathBuf>)> {
        let want = match what {
            What::Missing => Diff::Only(from),
            What::Newer => Diff::Newer(from),
        };
        let within: Option<Vec<PathBuf>> = within.map(|w| w.iter().map(|p| key(p)).collect());
        let mut out: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
        for (rel, _) in self.list.iter().filter(|(_, d)| *d == want) {
            if let Some(w) = &within {
                let k = key(rel);
                if !w.iter().any(|w| k.starts_with(w)) {
                    continue;
                }
            }
            out.entry(rel.parent().unwrap_or(Path::new("")).to_path_buf()).or_default().push(rel.clone());
        }
        out.into_iter().collect()
    }
}

#[derive(Default)]
pub struct Progress {
    pub folders: AtomicU64,
    /// Bytes of the files that are read and compared.
    pub read: AtomicU64,
    pub to_read: AtomicU64,
    stop: AtomicBool,
}

impl Progress {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Two files that were read: their paths, size and dates.
type Read2 = (PathBuf, PathBuf, u64, Option<SystemTime>, Option<SystemTime>);
/// Whether files that were read are the same, so that comparing again only
/// reads what changed.
pub type Known = Arc<Mutex<HashMap<Read2, bool>>>;

/// Same size, other date: only reading them tells.
struct Check {
    rel: PathBuf,
    id: Read2,
}

#[derive(Default)]
struct Level {
    diffs: Vec<(PathBuf, Diff)>,
    checks: Vec<Check>,
    folders: Vec<PathBuf>,
    files: u64,
}

fn close(a: Option<SystemTime>, b: Option<SystemTime>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    a.duration_since(b).or_else(|_| b.duration_since(a)).is_ok_and(|d| d <= SAME_TIME)
}

/// Files with other contents.
fn by_date(a: Option<SystemTime>, b: Option<SystemTime>) -> Diff {
    match (a, b) {
        (Some(x), Some(y)) if !close(a, b) => Diff::Newer(if x > y { Side::Left } else { Side::Right }),
        _ => Diff::Differs,
    }
}

/// Compare what is directly in one folder.
fn level(rel: &Path, a: Vec<Entry>, b: Vec<Entry>, hidden: bool) -> Level {
    let mut out = Level::default();
    let name = |e: &Entry| e.path.file_name().map(|n| key(Path::new(n))).unwrap_or_default();
    let mut there: HashMap<PathBuf, Entry> = b.into_iter().map(|e| (name(&e), e)).collect();
    let at = |e: &Entry| rel.join(e.path.file_name().unwrap_or_default());
    for x in a {
        let Some(y) = there.remove(&name(&x)) else {
            if hidden || !x.hidden {
                out.diffs.push((at(&x), Diff::Only(Side::Left)));
            }
            continue;
        };
        if !hidden && x.hidden && y.hidden {
            continue;
        }
        match (x.is_dir, y.is_dir) {
            (true, true) => {
                // Links are not followed: they can lead in circles.
                let link = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_symlink()).then(|| std::fs::read_link(p).ok());
                match (link(&x.path), link(&y.path)) {
                    (None, None) => out.folders.push(at(&x)),
                    (Some(Some(p)), Some(Some(q))) if p == q => {}
                    _ => out.diffs.push((at(&x), Diff::Unsure)),
                }
            }
            (false, false) => {
                out.files += 1;
                if x.size != y.size {
                    out.diffs.push((at(&x), by_date(x.modified, y.modified)));
                } else if x.size > 0 && !close(x.modified, y.modified) {
                    out.checks.push(Check { rel: at(&x), id: (x.path, y.path, x.size, x.modified, y.modified) });
                }
            }
            _ => out.diffs.push((at(&x), Diff::Clash)),
        }
    }
    out.diffs.extend(there.into_values().filter(|e| hidden || !e.hidden).map(|e| (at(&e), Diff::Only(Side::Right))));
    out
}

/// Compare the folders `left` and `right`. `each` gets what is known so far,
/// and at the end the whole. Returns early when stopped.
pub fn compare(left: &Path, right: &Path, hidden: bool, known: &Known, progress: &Progress, mut each: impl FnMut(Found, bool)) {
    struct Queue {
        todo: Vec<PathBuf>,
        busy: usize,
        sum: Level,
        error: Option<String>,
    }
    let queue = Mutex::new(Queue { todo: vec![PathBuf::new()], busy: 0, sum: Level::default(), error: None });
    let wake = Condvar::new();
    let lock = || queue.lock().unwrap_or_else(|e| e.into_inner());
    let work = || {
        let mut q = lock();
        loop {
            if progress.stopped() || (q.todo.is_empty() && q.busy == 0) {
                wake.notify_all();
                return;
            }
            let Some(rel) = q.todo.pop() else {
                q = wake.wait(q).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            q.busy += 1;
            drop(q);
            let (a, b) = (fs::list_dir(&join(left, &rel)), fs::list_dir(&join(right, &rel)));
            let r = match (a, b) {
                (Ok(a), Ok(b)) => Ok(level(&rel, a, b, hidden)),
                (Err(e), _) => Err((left, e)),
                (_, Err(e)) => Err((right, e)),
            };
            progress.folders.fetch_add(1, Ordering::Relaxed);
            q = lock();
            q.busy -= 1;
            match r {
                Ok(l) => {
                    q.todo.extend(l.folders);
                    q.sum.diffs.extend(l.diffs);
                    q.sum.checks.extend(l.checks);
                    q.sum.files += l.files;
                }
                Err((root, e)) if rel.as_os_str().is_empty() => q.error = Some(format!("{}: {e}", fs::display_name(root))),
                Err(_) => q.sum.diffs.push((rel, Diff::Unread)),
            }
            wake.notify_all();
        }
    };
    std::thread::scope(|s| {
        for _ in 1..READERS {
            let _ = std::thread::Builder::new().name("compare".into()).spawn_scoped(s, work);
        }
        work();
    });
    if progress.stopped() {
        return;
    }
    let q = queue.into_inner().unwrap_or_else(|e| e.into_inner());
    if q.error.is_some() {
        each(Found { error: q.error, ..Default::default() }, true);
        return;
    }
    let Level { mut diffs, checks, files, .. } = q.sum;
    let verdict = |c: &Check, same: bool, diffs: &mut Vec<(PathBuf, Diff)>| {
        if !same {
            diffs.push((c.rel.clone(), by_date(c.id.3, c.id.4)));
        }
    };
    let mut open = Vec::new();
    {
        let known = known.lock().unwrap_or_else(|e| e.into_inner());
        for c in checks {
            match known.get(&c.id) {
                Some(same) => verdict(&c, *same, &mut diffs),
                None => open.push(c),
            }
        }
    }
    open.sort_by(|a, b| a.rel.cmp(&b.rel));
    progress.to_read.store(open.iter().map(|c| c.id.2).sum(), Ordering::Relaxed);
    let so_far = |diffs: &[(PathBuf, Diff)], open: &[Check]| {
        let mut all = diffs.to_vec();
        all.extend(open.iter().map(|c| (c.rel.clone(), Diff::Unsure)));
        Found::new(all, files)
    };
    if !open.is_empty() {
        each(so_far(&diffs, &open), false);
    }
    let mut next = 0;
    while next < open.len() && !progress.stopped() {
        let c = &open[next];
        let before = progress.read.load(Ordering::Relaxed);
        match same_contents(&c.id.0, &c.id.1, progress) {
            Ok(Some(same)) => {
                known.lock().unwrap_or_else(|e| e.into_inner()).insert(c.id.clone(), same);
                verdict(c, same, &mut diffs);
            }
            Ok(None) if progress.stopped() => break,
            Ok(None) => diffs.push((c.rel.clone(), Diff::Unsure)),
            Err(_) => diffs.push((c.rel.clone(), Diff::Unread)),
        }
        // A difference at the start spares the rest.
        progress.read.store(before + c.id.2, Ordering::Relaxed);
        next += 1;
    }
    each(so_far(&diffs, &open[next..]), true);
}

/// None: stopped, or better not read.
fn same_contents(a: &Path, b: &Path, progress: &Progress) -> std::io::Result<Option<bool>> {
    for p in [a, b] {
        let m = std::fs::metadata(p)?;
        // Opening a pipe would wait forever.
        if !m.is_file() || crate::cleanup::online_only(&m) {
            return Ok(None);
        }
    }
    let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    const BLOCK: u64 = 1 << 20;
    let (mut x, mut y) = (Vec::new(), Vec::new());
    loop {
        if progress.stopped() {
            return Ok(None);
        }
        x.clear();
        y.clear();
        (&mut a).take(BLOCK).read_to_end(&mut x)?;
        (&mut b).take(BLOCK).read_to_end(&mut y)?;
        if x != y {
            return Ok(Some(false));
        }
        if x.is_empty() {
            return Ok(Some(true));
        }
        progress.read.fetch_add(x.len() as u64, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, text: &str, age: u64) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 - age);
        std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
    }

    fn all(l: &Path, r: &Path, hidden: bool, known: &Known) -> Vec<Found> {
        let mut out = Vec::new();
        compare(l, r, hidden, known, &Progress::default(), |f, _| out.push(f));
        out
    }

    #[test]
    fn finds_what_is_missing_newer_or_different() {
        let dir = std::env::temp_dir().join(format!("cb-compare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (l, r) = (dir.join("l"), dir.join("r"));
        for (name, a, b) in [
            ("same", Some(("x", 0)), Some(("x", 1))),
            ("touched", Some(("same text", 0)), Some(("same text", 500))),
            ("newer", Some(("abc", 0)), Some(("abd", 500))),
            ("longer", Some(("abc", 500)), Some(("abcd", 0))),
            ("differs", Some(("abc", 0)), Some(("abcd", 0))),
            ("sub/deep/left", Some(("1", 0)), None),
            ("sub/right", None, Some(("1", 0))),
            ("gone/a", Some(("1", 0)), None),
            ("gone/b/c", Some(("1", 0)), None),
            ("clash", Some(("1", 0)), None),
            ("clash/in", None, None),
            ("fine/x", Some(("1", 0)), Some(("1", 0))),
            (".secret", Some(("1", 0)), None),
        ] {
            for (root, f) in [(&l, a), (&r, b)] {
                if let Some((text, age)) = f {
                    write(&root.join(name), text, age);
                }
            }
        }
        std::fs::create_dir_all(r.join("sub/deep")).unwrap();
        std::fs::create_dir_all(r.join("clash")).unwrap();
        let known = Known::default();
        let got = all(&l, &r, cfg!(windows), &known);
        // First without the files that have to be read, then all of it.
        assert_eq!(got.len(), 2);
        let m = |f: &Found, p: &str| f.mark(Path::new(p));
        assert_eq!(m(&got[0], "touched"), Some(Mark::Item(Diff::Unsure)));
        let f = &got[1];
        let item = |d| Some(Mark::Item(d));
        assert_eq!(m(f, "same"), None);
        assert_eq!(m(f, "touched"), None);
        assert_eq!(m(f, "fine"), None);
        assert_eq!(m(f, "newer"), item(Diff::Newer(Side::Left)));
        assert_eq!(m(f, "longer"), item(Diff::Newer(Side::Right)));
        assert_eq!(m(f, "differs"), item(Diff::Differs));
        assert_eq!(m(f, "clash"), item(Diff::Clash));
        assert_eq!(m(f, "gone"), item(Diff::Only(Side::Left)));
        assert_eq!(m(f, "gone/b/c"), item(Diff::Only(Side::Left)));
        let Some(Mark::Inside(c)) = m(f, "sub") else { panic!() };
        assert_eq!(c.only, [1, 1]);
        if !cfg!(windows) {
            assert_eq!(m(f, ".secret"), None);
            assert_eq!(f.total.only, [2, 1]);
            assert_eq!(all(&l, &r, true, &known)[0].total.only, [3, 1]);
        }
        // What was read is remembered: no list in between.
        assert_eq!(all(&l, &r, false, &known).len(), 1);

        let p = |s: &str| PathBuf::from(s);
        let missing = f.plan(Side::Left, What::Missing, Some(&[p("gone"), p("sub")]));
        assert_eq!(missing, vec![(p(""), vec![p("gone")]), (p("sub/deep"), vec![p("sub/deep/left")])]);
        assert_eq!(f.plan(Side::Right, What::Newer, None), vec![(p(""), vec![p("longer")])]);
        assert!(f.plan(Side::Left, What::Missing, Some(&[p("fine")])).is_empty());

        assert!(all(&l, &dir.join("nowhere"), false, &known)[0].error.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stops() {
        let p = Progress::default();
        p.stop();
        compare(Path::new("/"), Path::new("/"), true, &Known::default(), &p, |_, _| panic!());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed() {
        let dir = std::env::temp_dir().join(format!("cb-compare-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for s in ["l", "r"] {
            std::fs::create_dir_all(dir.join(s).join("real")).unwrap();
            std::os::unix::fs::symlink(".", dir.join(s).join("round")).unwrap();
            std::os::unix::fs::symlink(dir.join(s), dir.join(s).join("other")).unwrap();
        }
        let got = all(&dir.join("l"), &dir.join("r"), false, &Known::default());
        assert_eq!(got[0].mark(Path::new("round")), None);
        assert_eq!(got[0].mark(Path::new("other")), Some(Mark::Item(Diff::Unsure)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
