//! How much a deletion frees, done and in all, without making it wait: a
//! thread of its own adds up what is still to come, from the last item to the
//! first, while the job works from the first on.
//!
//! A folder that is being read can't be moved or removed on Windows. So the
//! thread leaves an item as soon as the job gets to it, and where folders are
//! moved as a whole it reads none.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::io::ErrorKind::NotFound;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// What the operations panel shows of a deletion.
#[derive(Clone, Copy, Debug)]
pub struct Freed {
    /// Bytes gone, and of how many. None: not known (yet).
    pub done: Option<u64>,
    pub total: Option<u64>,
    /// The same in files, only where they go one by one.
    pub files: u64,
    pub all_files: Option<u64>,
    /// How long removing those files took, without pauses.
    pub busy: Duration,
    /// Since when nothing has moved.
    pub last: Option<Instant>,
}

impl Freed {
    /// Seconds left, from the time per file so far: what a file takes hardly
    /// depends on its size.
    pub fn left(&self) -> Option<f64> {
        let (all, busy) = (self.all_files?, self.busy.as_secs_f64());
        (self.files >= 5 && busy > 3.0 && all > self.files).then(|| busy / self.files as f64 * (all - self.files) as f64)
    }
}

#[derive(Clone, Copy, Default)]
struct Size {
    bytes: Option<u64>,
    files: Option<u64>,
}

struct Sizes {
    of: Mutex<Vec<Size>>,
    /// The item the job is at, and the one the thread is at.
    job: AtomicIsize,
    at: AtomicIsize,
}

impl Sizes {
    fn lock(&self) -> MutexGuard<'_, Vec<Size>> {
        self.of.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn count(&self, paths: &[PathBuf], folders: bool) {
        for (k, p) in paths.iter().enumerate().rev() {
            let k = k as isize;
            self.at.store(k, SeqCst);
            let over = || self.job.load(SeqCst) >= k;
            if over() {
                break;
            }
            let now = self.lock()[k as usize];
            if now.bytes.is_none() || folders && now.files.is_none() {
                let n = match p.symlink_metadata() {
                    Ok(m) if m.is_dir() => if folders { measure(p, &over) } else { None },
                    Ok(m) => Some((m.len(), 1)),
                    Err(_) => None,
                };
                // Never over what the job found out itself.
                if let Some((bytes, files)) = n.filter(|_| !over()) {
                    self.lock()[k as usize] = Size { bytes: Some(bytes), files: Some(files) };
                }
            }
        }
        self.at.store(-1, SeqCst);
    }
}

pub struct Tally {
    sizes: Arc<Sizes>,
    index: HashMap<PathBuf, usize>,
    /// Of files that go one by one: what is gone, and of the item being
    /// removed.
    bytes: u64,
    files: u64,
    item: (u64, u64),
    busy: Duration,
    next: Option<Instant>,
    last: Option<Instant>,
    /// Something went whose size nobody knows.
    unsure: bool,
}

impl Tally {
    /// `known`: sizes that are known already, in the order of `paths`, or
    /// nothing. `folders`: folders are removed bit by bit, not moved.
    pub fn new(paths: &[PathBuf], known: &[Option<u64>], folders: bool) -> Self {
        let of = (0..paths.len()).map(|k| Size { bytes: known.get(k).copied().flatten(), files: None }).collect();
        let sizes = Arc::new(Sizes { of: Mutex::new(of), job: AtomicIsize::new(-1), at: AtomicIsize::new(-1) });
        let index = paths.iter().cloned().enumerate().map(|(k, p)| (p, k)).collect();
        let (s, all) = (sizes.clone(), paths.to_vec());
        let _ = std::thread::Builder::new().name("tally".into()).spawn(move || s.count(&all, folders));
        Self { sizes, index, bytes: 0, files: 0, item: (0, 0), busy: Duration::ZERO, next: None, last: None, unsure: false }
    }

    /// The job gets to item `k` and removes it and what is in it.
    pub fn begin(&mut self, k: usize) {
        self.sizes.job.store(k as isize, SeqCst);
        while self.sizes.at.load(SeqCst) == k as isize {
            std::thread::sleep(Duration::from_millis(2));
        }
        self.item = (0, 0);
        self.last = Some(Instant::now());
    }

    /// How the removal of item `k` goes on.
    pub fn step(&mut self, k: usize, s: &Step) {
        let now = Instant::now();
        self.last = Some(now);
        match *s {
            Step::Looking => {}
            // After a second try some of it is gone already.
            Step::Found { bytes, files } => {
                self.sizes.lock()[k] = Size { bytes: Some(self.item.0 + bytes), files: Some(self.item.1 + files) }
            }
            Step::Next(_) => self.next = Some(now),
            Step::Gone(n) => {
                self.busy += self.next.take().map_or(Duration::ZERO, |t| now - t);
                self.bytes += n;
                self.files += 1;
                self.item = (self.item.0 + n, self.item.1 + 1);
            }
        }
    }

    /// Item `k` is through. What stayed no longer counts.
    pub fn end(&mut self, k: usize) {
        self.sizes.lock()[k] = Size { bytes: Some(self.item.0), files: Some(self.item.1) };
    }

    /// Before `p` is moved as a whole: a file's size is asked if it isn't
    /// known yet.
    pub fn look(&self, p: &Path) {
        let Some(&k) = self.index.get(p) else { return };
        if self.sizes.lock()[k].bytes.is_none()
            && let Some(m) = p.symlink_metadata().ok().filter(|m| !m.is_dir())
        {
            self.sizes.lock()[k].bytes = Some(m.len());
        }
    }

    /// `p` was moved as a whole, or stayed.
    pub fn moved(&mut self, p: &Path, ok: bool) {
        let Some(&k) = self.index.get(p) else { return };
        let mut of = self.sizes.lock();
        if !ok {
            of[k].bytes = Some(0);
        } else if let Some(n) = of[k].bytes {
            self.bytes += n;
        } else {
            self.unsure = true;
        }
    }

    pub fn freed(&self) -> Freed {
        let of = self.sizes.lock();
        let total = of.iter().map(|s| s.bytes).sum::<Option<u64>>().filter(|_| !self.unsure);
        let all = of.iter().map(|s| s.files).sum::<Option<u64>>();
        Freed {
            done: (!self.unsure).then_some(self.bytes),
            total: total.map(|t| t.max(self.bytes)),
            files: self.files,
            all_files: all.map(|n| n.max(self.files)),
            busy: self.busy,
            last: self.last,
        }
    }
}

impl Drop for Tally {
    fn drop(&mut self) {
        self.sizes.job.store(isize::MAX, SeqCst);
    }
}

/// Bytes and files in a folder with all that is in it. None: `stop` said so.
fn measure(p: &Path, stop: &dyn Fn() -> bool) -> Option<(u64, u64)> {
    let (mut sum, mut files, mut stack) = (0, 0, vec![p.to_path_buf()]);
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            if stop() {
                return None;
            }
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(e.path()),
                Ok(m) => {
                    sum += if m.is_file() { m.len() } else { 0 };
                    files += 1;
                }
                _ => {}
            }
        }
    }
    (!stop()).then_some((sum, files))
}

/// What [`remove`] is doing. An error as the answer ends it there.
pub enum Step<'a> {
    /// Reading what is in a folder.
    Looking,
    /// All that will go.
    Found { bytes: u64, files: u64 },
    /// This file is next.
    Next(&'a Path),
    /// It is gone, and had so many bytes.
    Gone(u64),
}

pub type Each<'a> = dyn FnMut(Step) -> std::io::Result<()> + 'a;

/// Remove `p` with all that is in it. Links are removed, not followed. Ends at
/// the first problem. Every folder is read once, as any removal has to, but
/// all of them before the first file goes: so it is known how much there is.
pub fn remove(p: &Path, each: &mut Each) -> std::io::Result<()> {
    let m = p.symlink_metadata()?;
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    if m.is_dir() {
        dirs.push(p.to_path_buf());
        let mut k = 0;
        while k < dirs.len() {
            let inside = match std::fs::read_dir(&dirs[k]) {
                Err(e) if k > 0 && e.kind() == NotFound => {
                    k += 1;
                    continue;
                }
                r => r?,
            };
            for (n, e) in inside.enumerate() {
                if n % 256 == 0 {
                    each(Step::Looking)?;
                }
                let e = e?;
                let m = match e.metadata() {
                    Err(e) if e.kind() == NotFound => continue,
                    r => r?,
                };
                if m.is_dir() {
                    dirs.push(e.path());
                } else {
                    files.push((e.path(), if m.is_file() { m.len() } else { 0 }, m.file_type().is_symlink()));
                }
            }
            k += 1;
        }
    } else {
        files.push((p.to_path_buf(), if m.is_file() { m.len() } else { 0 }, m.file_type().is_symlink()));
    }
    each(Step::Found { bytes: files.iter().map(|f| f.1).sum(), files: files.len() as u64 })?;
    for (f, n, link) in &files {
        each(Step::Next(f))?;
        gone(if *link { crate::copy::remove_link(f) } else { std::fs::remove_file(f) })?;
        each(Step::Gone(*n))?;
    }
    // The innermost first.
    for d in dirs.iter().rev() {
        each(Step::Looking)?;
        gone(std::fs::remove_dir(d))?;
    }
    Ok(())
}

/// What something else took away meanwhile is gone too, and must not keep the
/// rest from going. If it is there after all, its folder can't be removed.
fn gone(r: std::io::Result<()>) -> std::io::Result<()> {
    r.or_else(|e| if e.kind() == NotFound { Ok(()) } else { Err(e) })
}

/// Threads that only look at sizes keep out of the way of jobs meanwhile.
static HOLD: AtomicIsize = AtomicIsize::new(0);
static LOOKING: Mutex<()> = Mutex::new(());
static LEAVE: AtomicBool = AtomicBool::new(false);

pub struct Quiet;

/// Until the answer is dropped, [`idle_size`] reads nothing.
pub fn quiet() -> Quiet {
    HOLD.fetch_add(1, SeqCst);
    LEAVE.store(true, SeqCst);
    drop(LOOKING.lock());
    Quiet
}

impl Drop for Quiet {
    fn drop(&mut self) {
        HOLD.fetch_sub(1, SeqCst);
    }
}

/// The size of a folder, only to show it. None: a job is running.
pub fn idle_size(p: &Path) -> Option<u64> {
    let _here = LOOKING.lock();
    LEAVE.store(false, SeqCst);
    measure(p, &|| HOLD.load(SeqCst) > 0 || LEAVE.load(SeqCst)).map(|n| n.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cb-tally-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        std::fs::write(d.join("a/x"), [0; 100]).unwrap();
        std::fs::write(d.join("a/b/y"), [0; 20]).unwrap();
        std::fs::write(d.join("f"), [0; 3]).unwrap();
        d
    }

    fn settled(t: &Tally) -> (Option<u64>, Option<u64>, u64, Option<u64>) {
        for _ in 0..500 {
            if t.freed().all_files.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        now(t)
    }

    fn now(t: &Tally) -> (Option<u64>, Option<u64>, u64, Option<u64>) {
        let f = t.freed();
        (f.done, f.total, f.files, f.all_files)
    }

    #[test]
    fn removes_and_counts() {
        let d = dir("remove");
        let paths = [d.join("f"), d.join("a")];
        let mut t = Tally::new(&paths, &[], true);
        assert_eq!(settled(&t), (Some(0), Some(123), 0, Some(3)));
        t.begin(1);
        let mut halfway = Vec::new();
        remove(&paths[1], &mut |s| {
            t.step(1, &s);
            if let Step::Gone(_) = s {
                halfway.push(now(&t));
            }
            Ok(())
        })
        .unwrap();
        t.end(1);
        // It moves within a folder.
        assert_eq!(halfway, [(Some(100), Some(123), 1, Some(3)), (Some(120), Some(123), 2, Some(3))]);
        assert!(!paths[1].exists() && d.join("f").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn stops_in_the_middle_and_follows_no_links() {
        let (d, other) = (dir("stop"), dir("other"));
        let mut gone = 0;
        let r = remove(&d.join("a"), &mut |s| match s {
            Step::Next(_) if gone == 1 => Err(std::io::ErrorKind::Interrupted.into()),
            Step::Gone(_) => {
                gone += 1;
                Ok(())
            }
            _ => Ok(()),
        });
        assert!(r.is_err() && gone == 1 && !d.join("a/x").exists() && d.join("a/b/y").exists());
        #[cfg(unix)]
        std::os::unix::fs::symlink(other.join("a"), d.join("a/link")).unwrap();
        remove(&d.join("a"), &mut |_| Ok(())).unwrap();
        assert!(!d.join("a").exists() && other.join("a/x").exists());
        std::fs::remove_dir_all(&d).unwrap();
        std::fs::remove_dir_all(&other).unwrap();
    }

    #[test]
    fn what_vanishes_meanwhile_keeps_nothing_behind() {
        let d = dir("vanish");
        let mut first = true;
        remove(&d.join("a"), &mut |s| {
            if let Step::Next(p) = s
                && std::mem::take(&mut first)
            {
                std::fs::remove_file(p)?;
            }
            Ok(())
        })
        .unwrap();
        assert!(!first && !d.join("a").exists());
        assert_eq!(remove(&d.join("a"), &mut |_| Ok(())).unwrap_err().kind(), NotFound);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn time_left_goes_by_files() {
        let f = Freed { done: None, total: None, files: 100, all_files: Some(400), busy: Duration::from_secs(10), last: None };
        assert_eq!(f.left(), Some(30.0));
        assert_eq!(Freed { all_files: None, ..f }.left(), None);
        assert_eq!(Freed { busy: Duration::from_secs(1), ..f }.left(), None);
    }

    #[test]
    fn folders_moved_as_a_whole_have_no_size() {
        let d = dir("moved");
        let mut t = Tally::new(&[d.join("f"), d.join("a")], &[], false);
        t.look(&d.join("f"));
        t.moved(&d.join("f"), true);
        assert_eq!((t.freed().done, t.freed().total), (Some(3), None));
        t.moved(&d.join("a"), true);
        assert_eq!((t.freed().done, t.freed().total), (None, None));
        // One that stays doesn't count.
        let mut t = Tally::new(&[d.join("f"), d.join("a")], &[Some(3), Some(120)], false);
        t.moved(&d.join("a"), false);
        t.moved(&d.join("f"), true);
        assert_eq!((t.freed().done, t.freed().total), (Some(3), Some(3)));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn looking_waits_for_jobs() {
        let d = dir("quiet");
        let q = quiet();
        assert_eq!(idle_size(&d), None);
        drop(q);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
