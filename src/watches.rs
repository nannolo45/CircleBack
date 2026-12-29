//! The folders on screen are watched for changes. On Windows a folder that is
//! watched (or has anything else open) can't be moved, renamed or recycled
//! together with a folder around it: "access is denied", with administrator
//! rights too. So a job lets go of the watches in its way while it runs.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

#[derive(Default)]
struct Inner {
    watcher: Option<RecommendedWatcher>,
    watched: HashSet<PathBuf>,
    /// What running jobs take away, as [`key`]s.
    held: Vec<(u64, HashSet<PathBuf>)>,
    next: u64,
    /// Not watched because of a job.
    waiting: HashSet<PathBuf>,
}

/// One spelling for every letter case.
pub fn key(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase())
}

fn inside(p: &Path, of: &HashSet<PathBuf>) -> bool {
    !of.is_empty() && key(p).ancestors().any(|a| of.contains(a))
}

impl Inner {
    fn is_held(&self, p: &Path) -> bool {
        self.held.iter().any(|h| inside(p, &h.1))
    }
}

#[derive(Clone, Default)]
pub struct Watches(Arc<Mutex<Inner>>);

impl Watches {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_watcher(&self, w: Option<RecommendedWatcher>) {
        self.lock().watcher = w;
    }

    pub fn watch(&self, path: &Path) {
        let mut g = self.lock();
        if g.watched.contains(path) {
            return;
        }
        if g.is_held(path) {
            g.waiting.insert(path.to_path_buf());
            return;
        }
        if g.watcher.as_mut().is_some_and(|w| w.watch(path, RecursiveMode::NonRecursive).is_ok()) {
            g.watched.insert(path.to_path_buf());
        }
    }

    pub fn unwatch(&self, path: &Path) {
        let mut g = self.lock();
        g.waiting.remove(path);
        if g.watched.remove(path)
            && let Some(w) = g.watcher.as_mut()
        {
            let _ = w.unwatch(path);
        }
    }

    /// Stop watching these ([`key`]s) and everything inside them, until the
    /// answer is dropped.
    pub fn let_go(&self, of: &HashSet<PathBuf>) -> LetGo {
        let mut g = self.lock();
        let id = g.next;
        g.next += 1;
        let gone: Vec<PathBuf> = g.watched.iter().filter(|p| inside(p, of)).cloned().collect();
        for p in gone {
            if let Some(w) = g.watcher.as_mut() {
                let _ = w.unwatch(&p);
            }
            g.watched.remove(&p);
            g.waiting.insert(p);
        }
        g.held.push((id, of.clone()));
        LetGo { watches: self.clone(), id }
    }

    /// Folders that may be watched again. They need reading too: changes in
    /// the meantime went unseen.
    pub fn take_free(&self) -> Vec<PathBuf> {
        let mut g = self.lock();
        if g.waiting.is_empty() {
            return Vec::new();
        }
        let free: Vec<PathBuf> = g.waiting.iter().filter(|p| !g.is_held(p)).cloned().collect();
        for p in &free {
            g.waiting.remove(p);
        }
        free
    }

    #[cfg(test)]
    pub fn is_watched(&self, path: &Path) -> bool {
        self.lock().watched.contains(path)
    }
}

pub struct LetGo {
    watches: Watches,
    id: u64,
}

impl Drop for LetGo {
    fn drop(&mut self) {
        self.watches.lock().held.retain(|h| h.0 != self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lets_go_of_what_is_inside_only() {
        let base = std::env::temp_dir().join(format!("cb-watches-{}", std::process::id()));
        let (sub, next) = (base.join("Shop/sub"), base.join("Shop 2"));
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&next).unwrap();
        let w = Watches::default();
        w.set_watcher(notify::recommended_watcher(|_| {}).ok());
        for p in [&base, &sub, &next] {
            w.watch(p);
            assert!(w.is_watched(p));
        }
        let held = w.let_go(&HashSet::from([key(&base.join("shop"))]));
        assert!(w.is_watched(&base) && w.is_watched(&next) && !w.is_watched(&sub));
        // Listed again meanwhile: still not watched.
        w.watch(&sub);
        assert!(!w.is_watched(&sub) && w.take_free().is_empty());
        drop(held);
        assert_eq!(w.take_free(), [sub.clone()]);
        w.watch(&sub);
        assert!(w.is_watched(&sub));
        std::fs::remove_dir_all(&base).unwrap();
    }
}
