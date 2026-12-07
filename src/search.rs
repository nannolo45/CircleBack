//! Search through all subfolders, on a background thread.
//!
//! Results stream in while the walk runs, so the first matches show up right
//! away. Starting a new search (or closing it) cancels the old walk.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, unbounded};

use crate::filter::Filter;
use crate::fs::{self, Entry};

pub const MAX_RESULTS: usize = 20_000;

pub struct Search {
    pub root: PathBuf,
    pub query: String,
    pub results: Vec<Entry>,
    pub done: bool,
    pub started: Instant,
    pub elapsed: Duration,
    /// Cursor in `results`.
    pub sel: usize,
    pub scroll_to_sel: bool,
    pub last_offset: f32,
    pub last_view_h: f32,
    scanned: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Vec<Entry>>,
}

impl Search {
    /// Search under `root`.
    pub fn start(ctx: &egui::Context, root: PathBuf, query: String, show_hidden: bool) -> Self {
        Self::start_in(ctx, root.clone(), vec![root], query, show_hidden)
    }

    /// Search everywhere: home first (where most wanted files are), then every
    /// drive. `root` is only the label shown with the results.
    pub fn start_global(ctx: &egui::Context, home: Option<PathBuf>, query: String, show_hidden: bool) -> Self {
        let mut roots: Vec<PathBuf> = home.into_iter().collect();
        roots.extend(global_roots());
        Self::start_in(ctx, fs::root(), roots, query, show_hidden)
    }

    fn start_in(
        ctx: &egui::Context,
        root: PathBuf,
        roots: Vec<PathBuf>,
        query: String,
        show_hidden: bool,
    ) -> Self {
        let (tx, rx) = unbounded::<Vec<Entry>>();
        let cancel = Arc::new(AtomicBool::new(false));
        let scanned = Arc::new(AtomicUsize::new(0));
        let filter = Filter::parse(&query);
        {
            let (cancel, scanned, ctx) = (cancel.clone(), scanned.clone(), ctx.clone());
            std::thread::Builder::new()
                .name("search".to_owned())
                .spawn(move || walk(&roots, &filter, show_hidden, &cancel, &scanned, &tx, &ctx))
                .expect("spawn search thread");
        }
        Self {
            root,
            query,
            results: Vec::new(),
            done: false,
            started: Instant::now(),
            elapsed: Duration::ZERO,
            sel: 0,
            scroll_to_sel: true,
            last_offset: 0.0,
            last_view_h: 400.0,
            scanned,
            cancel,
            rx,
        }
    }

    /// Pull in new results. Call once per frame.
    pub fn poll(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(batch) => self.results.extend(batch),
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    if !self.done {
                        self.done = true;
                        self.elapsed = self.started.elapsed();
                    }
                    break;
                }
            }
        }
    }

    /// Whether this searches everywhere rather than one folder.
    pub fn is_global(&self) -> bool {
        fs::is_root(&self.root)
    }

    pub fn scanned(&self) -> usize {
        self.scanned.load(Ordering::Relaxed)
    }

    pub fn selected(&self) -> Option<&Entry> {
        self.results.get(self.sel)
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Every drive on Windows; `/` elsewhere.
fn global_roots() -> Vec<PathBuf> {
    if cfg!(windows) {
        fs::list_dir(&fs::root())
            .map(|v| v.into_iter().map(|e| e.path).collect())
            .unwrap_or_default()
    } else {
        vec![PathBuf::from("/")]
    }
}

/// Folders a whole-disk search never enters: virtual file systems and
/// places full of system files nobody searches for.
fn skip_dir(p: &Path) -> bool {
    if cfg!(windows) {
        let s = p.to_string_lossy().to_lowercase();
        s.ends_with(r":\$recycle.bin") || s.ends_with(r":\system volume information")
    } else {
        ["/proc", "/sys", "/dev", "/run", "/tmp", "/var/lib", "/snap"]
            .iter()
            .any(|x| p == Path::new(x))
    }
}

fn walk(
    roots: &[PathBuf],
    filter: &Filter,
    show_hidden: bool,
    cancel: &AtomicBool,
    scanned: &AtomicUsize,
    tx: &crossbeam_channel::Sender<Vec<Entry>>,
    ctx: &egui::Context,
) {
    let mut batch = Vec::new();
    let mut last_send = Instant::now();
    let mut found = 0usize;
    for (k, root) in roots.iter().enumerate() {
    // Roots searched earlier (home) are not walked again from a later one (C:\).
    let done = &roots[..k];
    let mut queue = VecDeque::from([root.to_path_buf()]);
    // Breadth first: nearby matches come before deeply nested ones.
    while let Some(dir) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(entries) = fs::list_dir(&dir) else {
            continue;
        };
        scanned.fetch_add(entries.len(), Ordering::Relaxed);
        for e in entries {
            if e.hidden && !show_hidden {
                continue;
            }
            if e.is_dir
                && !is_link(&e.path)
                && !(roots.len() > 1 && (skip_dir(&e.path) || done.contains(&e.path)))
            {
                queue.push_back(e.path.clone());
            }
            if filter.matches(&e) {
                batch.push(e);
                found += 1;
            }
        }
        if !batch.is_empty() && last_send.elapsed() > Duration::from_millis(60) {
            if tx.send(std::mem::take(&mut batch)).is_err() {
                return;
            }
            ctx.request_repaint();
            last_send = Instant::now();
        }
        if found >= MAX_RESULTS {
            break;
        }
    }
    if found >= MAX_RESULTS {
        break;
    }
    }
    if !batch.is_empty() {
        let _ = tx.send(batch);
    }
    ctx.request_repaint();
}

/// Don't follow symlinks / junctions (they can loop).
fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}
