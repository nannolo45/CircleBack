//! How much a deletion frees, done and in all, without making it wait: a
//! thread of its own adds up what is still to come, from the last item to the
//! first, while the job works from the first on.
//!
//! A folder that is being read can't be moved or removed on Windows. So the
//! thread leaves an item as soon as the job gets to it, and where folders are
//! moved as a whole it reads none.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// What the operations panel shows: bytes gone, and of how many if known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Freed {
    pub done: u64,
    pub total: Option<u64>,
}

struct Sizes {
    of: Mutex<Vec<Option<u64>>>,
    /// The item the job is at, and the one the thread is at.
    job: AtomicIsize,
    at: AtomicIsize,
}

impl Sizes {
    fn lock(&self) -> MutexGuard<'_, Vec<Option<u64>>> {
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
            if self.lock()[k as usize].is_none() {
                let n = match p.symlink_metadata() {
                    Ok(m) if m.is_dir() => if folders { folder_size(p, &over) } else { None },
                    Ok(m) => Some(m.len()),
                    Err(_) => None,
                };
                // Never over what the job found out itself.
                let mut of = self.lock();
                if of[k as usize].is_none() {
                    of[k as usize] = n;
                }
            }
        }
        self.at.store(-1, SeqCst);
    }
}

pub struct Tally {
    sizes: Arc<Sizes>,
    index: HashMap<PathBuf, usize>,
    done: u64,
    /// Something went whose size nobody knows.
    unsure: bool,
}

impl Tally {
    /// `known`: sizes that are known already, in the order of `paths`, or
    /// nothing. `folders`: folders are removed bit by bit, not moved.
    pub fn new(paths: &[PathBuf], known: &[Option<u64>], folders: bool) -> Self {
        let of = (0..paths.len()).map(|k| known.get(k).copied().flatten()).collect();
        let sizes = Arc::new(Sizes { of: Mutex::new(of), job: AtomicIsize::new(-1), at: AtomicIsize::new(-1) });
        let index = paths.iter().cloned().enumerate().map(|(k, p)| (p, k)).collect();
        let (s, all) = (sizes.clone(), paths.to_vec());
        let _ = std::thread::Builder::new().name("tally".into()).spawn(move || s.count(&all, folders));
        Self { sizes, index, done: 0, unsure: false }
    }

    /// The job gets to item `k` and removes it and what is in it.
    pub fn begin(&self, k: usize) {
        self.sizes.job.store(k as isize, SeqCst);
        while self.sizes.at.load(SeqCst) == k as isize {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Bytes gone, of an item that is being removed.
    pub fn add(&mut self, n: u64) {
        self.done += n;
    }

    /// Item `k` is through, and had `n` bytes.
    pub fn end(&self, k: usize, n: u64) {
        self.sizes.lock()[k] = Some(n);
    }

    /// Before `p` is moved as a whole: a file's size is asked if it isn't
    /// known yet.
    pub fn look(&self, p: &Path) {
        let Some(&k) = self.index.get(p) else { return };
        if self.sizes.lock()[k].is_none()
            && let Some(m) = p.symlink_metadata().ok().filter(|m| !m.is_dir())
        {
            self.sizes.lock()[k] = Some(m.len());
        }
    }

    /// `p` was moved as a whole, or stayed.
    pub fn moved(&mut self, p: &Path, ok: bool) {
        let Some(&k) = self.index.get(p) else { return };
        let mut of = self.sizes.lock();
        if !ok {
            of[k] = Some(0);
        } else if let Some(n) = of[k] {
            self.done += n;
        } else {
            self.unsure = true;
        }
    }

    pub fn freed(&self) -> Option<Freed> {
        let total = self.sizes.lock().iter().copied().sum::<Option<u64>>().map(|t| t.max(self.done));
        (!self.unsure).then_some(Freed { done: self.done, total })
    }
}

impl Drop for Tally {
    fn drop(&mut self) {
        self.sizes.job.store(isize::MAX, SeqCst);
    }
}

/// The size of a folder with all that is in it. None: `stop` said so.
pub fn folder_size(p: &Path, stop: &dyn Fn() -> bool) -> Option<u64> {
    let (mut sum, mut stack) = (0, vec![p.to_path_buf()]);
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            if stop() {
                return None;
            }
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(e.path()),
                Ok(m) if m.is_file() => sum += m.len(),
                _ => {}
            }
        }
    }
    (!stop()).then_some(sum)
}

/// Remove `p` with all that is in it, and tell the size of each file that is
/// gone. Links are removed, not followed. Ends at the first problem, or when
/// `each` says so.
pub fn remove(p: &Path, each: &mut dyn FnMut(u64) -> std::io::Result<()>) -> std::io::Result<()> {
    let m = p.symlink_metadata()?;
    if m.file_type().is_symlink() {
        return crate::copy::remove_link(p);
    }
    if !m.is_dir() {
        std::fs::remove_file(p)?;
        return each(m.len());
    }
    // Read to the end first: the folder must not be open when it goes.
    let inside: Vec<std::fs::DirEntry> = std::fs::read_dir(p)?.collect::<Result<_, _>>()?;
    for e in inside {
        let m = e.metadata()?;
        if m.is_file() {
            std::fs::remove_file(e.path())?;
            each(m.len())?;
        } else {
            remove(&e.path(), each)?;
        }
    }
    std::fs::remove_dir(p)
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

/// `folder_size` for showing it only. None: a job is running.
pub fn idle_size(p: &Path) -> Option<u64> {
    let _here = LOOKING.lock();
    LEAVE.store(false, SeqCst);
    folder_size(p, &|| HOLD.load(SeqCst) > 0 || LEAVE.load(SeqCst))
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

    fn settled(t: &Tally) -> Freed {
        for _ in 0..500 {
            if t.freed().is_some_and(|f| f.total.is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        t.freed().unwrap()
    }

    #[test]
    fn removes_and_counts() {
        let d = dir("remove");
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.join("f"), d.join("a/link")).unwrap();
        let paths = [d.join("f"), d.join("a")];
        let mut t = Tally::new(&paths, &[], true);
        assert_eq!(settled(&t), Freed { done: 0, total: Some(123) });
        let mut n = 0;
        t.begin(1);
        remove(&paths[1], &mut |b| { n += b; t.add(b); Ok(()) }).unwrap();
        t.end(1, n);
        assert_eq!(t.freed(), Some(Freed { done: 120, total: Some(123) }));
        assert!(!paths[1].exists() && d.join("f").exists());
        // Stopped halfway, the rest stays.
        let d2 = dir("stop");
        assert!(remove(&d2.join("a"), &mut |_| Err(std::io::ErrorKind::Interrupted.into())).is_err());
        assert!(d2.join("a").exists());
        std::fs::remove_dir_all(&d).unwrap();
        std::fs::remove_dir_all(&d2).unwrap();
    }

    #[test]
    fn folders_moved_as_a_whole_have_no_size() {
        let d = dir("moved");
        let mut t = Tally::new(&[d.join("f"), d.join("a")], &[], false);
        t.look(&d.join("f"));
        t.moved(&d.join("f"), true);
        assert_eq!(t.freed(), Some(Freed { done: 3, total: None }));
        t.moved(&d.join("a"), true);
        assert_eq!(t.freed(), None);
        // One that stays doesn't count.
        let mut t = Tally::new(&[d.join("f"), d.join("a")], &[Some(3), Some(120)], false);
        t.moved(&d.join("a"), false);
        t.moved(&d.join("f"), true);
        assert_eq!(t.freed(), Some(Freed { done: 3, total: Some(3) }));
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
