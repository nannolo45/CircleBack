//! Background directory loading with a cache and live file-system watching.
//!
//! The UI thread never touches the disk for listings: it asks the loader for a
//! directory, gets the cached listing (possibly stale) right away, and a fresh
//! one arrives on a later frame. File-system events re-trigger loads of the
//! affected directories, so open folders update by themselves.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender, unbounded};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use crate::fs::{self, Entry};

pub struct Listing {
    pub entries: Arc<Vec<Entry>>,
    pub error: Option<String>,
    /// Bumped every time a new listing for this path arrives.
    pub generation: u64,
    last_used: Instant,
}

struct LoadResult {
    path: PathBuf,
    result: Result<Vec<Entry>, String>,
}

const WORKERS: usize = 4;
const CACHE_LIMIT: usize = 96;

pub struct Loader {
    cache: HashMap<PathBuf, Listing>,
    pending: HashSet<PathBuf>,
    req_tx: Sender<PathBuf>,
    res_rx: Receiver<LoadResult>,
    dirty_rx: Receiver<PathBuf>,
    watcher: Option<RecommendedWatcher>,
    watched: HashSet<PathBuf>,
    generation: u64,
}

impl Loader {
    pub fn new(ctx: egui::Context) -> Self {
        let (req_tx, req_rx) = unbounded::<PathBuf>();
        let (res_tx, res_rx) = unbounded::<LoadResult>();
        for i in 0..WORKERS {
            let req_rx = req_rx.clone();
            let res_tx = res_tx.clone();
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name(format!("dir-loader-{i}"))
                .spawn(move || {
                    for path in req_rx {
                        let result = fs::list_dir(&path).map_err(|e| e.to_string());
                        if res_tx.send(LoadResult { path, result }).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                })
                .expect("spawn loader thread");
        }

        let (dirty_tx, dirty_rx) = unbounded::<PathBuf>();
        let wctx = ctx.clone();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                if matches!(ev.kind, notify::EventKind::Access(_)) {
                    return;
                }
                for p in ev.paths {
                    // The directory containing the changed item needs reloading.
                    if let Some(parent) = p.parent() {
                        let _ = dirty_tx.send(parent.to_path_buf());
                    }
                    let _ = dirty_tx.send(p);
                }
                wctx.request_repaint();
            }
        })
        .ok();

        Self {
            cache: HashMap::new(),
            pending: HashSet::new(),
            req_tx,
            res_rx,
            dirty_rx,
            watcher,
            watched: HashSet::new(),
            generation: 0,
        }
    }

    /// Returns the cached listing for `path` (if any) and makes sure a load is
    /// queued when there is none.
    pub fn get(&mut self, path: &Path) -> Option<&Listing> {
        if !self.cache.contains_key(path) {
            self.request(path);
            return None;
        }
        let l = self.cache.get_mut(path)?;
        l.last_used = Instant::now();
        Some(l)
    }

    /// The cached listing, without queueing a load.
    pub fn peek(&self, path: &Path) -> Option<&Listing> {
        self.cache.get(path)
    }

    /// Queue a (re)load. The old listing stays visible until the new one arrives.
    pub fn request(&mut self, path: &Path) {
        if self.pending.insert(path.to_path_buf()) {
            let _ = self.req_tx.send(path.to_path_buf());
        }
    }

    pub fn refresh_all(&mut self) {
        let paths: Vec<PathBuf> = self.cache.keys().cloned().collect();
        for p in paths {
            self.request(&p);
        }
    }

    /// Drain finished loads and file-system change events. Call once per frame.
    pub fn poll(&mut self) {
        while let Ok(r) = self.res_rx.try_recv() {
            self.pending.remove(&r.path);
            self.generation += 1;
            let (entries, error) = match r.result {
                Ok(v) => (v, None),
                Err(e) => (Vec::new(), Some(e)),
            };
            self.watch(&r.path);
            self.cache.insert(
                r.path,
                Listing {
                    entries: Arc::new(entries),
                    error,
                    generation: self.generation,
                    last_used: Instant::now(),
                },
            );
        }

        let mut dirty = HashSet::new();
        while let Ok(p) = self.dirty_rx.try_recv() {
            dirty.insert(p);
        }
        for p in dirty {
            if self.cache.contains_key(&p) {
                self.request(&p);
            }
        }

        self.evict();
    }

    fn watch(&mut self, path: &Path) {
        if fs::is_root(path) && cfg!(windows) {
            return;
        }
        if self.watched.contains(path) {
            return;
        }
        if let Some(w) = self.watcher.as_mut() {
            if w.watch(path, RecursiveMode::NonRecursive).is_ok() {
                self.watched.insert(path.to_path_buf());
            }
        }
    }

    fn evict(&mut self) {
        if self.cache.len() <= CACHE_LIMIT {
            return;
        }
        let mut by_age: Vec<(Instant, PathBuf)> = self
            .cache
            .iter()
            .map(|(p, l)| (l.last_used, p.clone()))
            .collect();
        by_age.sort();
        let excess = self.cache.len() - CACHE_LIMIT;
        for (_, p) in by_age.into_iter().take(excess) {
            self.cache.remove(&p);
            if self.watched.remove(&p) {
                if let Some(w) = self.watcher.as_mut() {
                    let _ = w.unwatch(&p);
                }
            }
        }
    }
}
