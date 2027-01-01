//! File operations (copy, move, delete...) on a background thread, with
//! progress, pause, cancel, conflict questions and undo.
//!
//! Jobs run side by side, each on its own thread. One that touches the same
//! files as an earlier one (see `claims`) waits for it, and only a few big
//! transfers run at once. Each job shares a `Progress` with the UI; when a name already exists at the destination, the worker
//! stops and waits for the user's answer (Replace / Keep both / Skip, with
//! "apply to all").

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};

use crate::claims::{Claims, Collect};
use crate::watches::Watches;
use crate::copy;
use crate::tally::{self, Freed, Step, Tally};
use crate::elevate::{self, Cmd};
use crate::fs;
use crate::zipper::{self, Item};

pub enum Op {
    Copy {
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
    },
    Move {
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
    },
    /// Copy what another folder lacks or has in an older version: items from
    /// several folders, each with the folder it goes to, all inside `to`.
    CopyAcross {
        items: Vec<(PathBuf, PathBuf)>,
        to: PathBuf,
    },
    Trash {
        paths: Vec<PathBuf>,
    },
    DeletePermanently {
        paths: Vec<PathBuf>,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    /// Several renames at once (batch rename); swaps and cycles are fine.
    RenameMany {
        pairs: Vec<(PathBuf, PathBuf)>,
    },
    NewFolder {
        path: PathBuf,
    },
    NewFile {
        path: PathBuf,
    },
    /// Zip `sources` into the archive `dest`.
    Compress {
        sources: Vec<PathBuf>,
        dest: PathBuf,
    },
    /// Unpack `archive` into the folder `parent`: its top-level items side by
    /// side (`here`), or inside a new folder named after the archive.
    Extract {
        archive: PathBuf,
        parent: PathBuf,
        here: bool,
    },
    /// Sort files as the folder rules say. `auto`: new files, by themselves.
    Organize {
        steps: Vec<crate::rules::Step>,
        auto: bool,
    },
    /// Put things in CircleBack's own bin back where they were.
    PutBack {
        items: Vec<crate::drivebin::Kept>,
    },
    /// Put edits (XMP) next to their photo.
    Reunite {
        items: Vec<Beside>,
    },
    /// Delete things in CircleBack's own bin for good.
    EmptyBin {
        paths: Vec<PathBuf>,
        /// Their sizes, as far as they are known (or nothing).
        sizes: Vec<Option<u64>>,
    },
    /// Make drives ready to be unplugged: one, and what leaves with it.
    Eject {
        roots: Vec<PathBuf>,
    },
    /// Reverse an earlier operation.
    Undo(UndoEntry),
}

/// Edits that go next to their photo.
#[derive(Clone, Debug)]
pub struct Beside {
    pub from: PathBuf,
    pub to: PathBuf,
    /// The user chose these over the ones that are there. Those go to the bin.
    pub over: bool,
}

impl Op {
    fn describe(&self) -> String {
        let n = count;
        match self {
            Op::Copy { sources, dest_dir } => {
                trf!("Copying {} to {}", n(sources.len()), fs::display_name(dest_dir))
            }
            Op::Move { sources, dest_dir } => {
                trf!("Moving {} to {}", n(sources.len()), fs::display_name(dest_dir))
            }
            Op::CopyAcross { items, to } => trf!("Copying {} to {}", n(items.len()), fs::display_name(to)),
            Op::Trash { paths } => trf!("Moving {} to the {TRASH_NAME}", n(paths.len())),
            Op::DeletePermanently { paths } => trf!("Deleting {}", n(paths.len())),
            Op::Rename { .. } => tr!("Renaming").to_owned(),
            Op::RenameMany { pairs } => trf!("Renaming {}", n(pairs.len())),
            Op::NewFolder { .. } => tr!("Creating folder").to_owned(),
            Op::NewFile { .. } => tr!("Creating file").to_owned(),
            Op::Compress { sources, .. } => trf!("Compressing {}", n(sources.len())),
            Op::Extract { archive, .. } => trf!("Extracting {}", crate::archive::whole_name(archive)),
            Op::Organize { steps, .. } => trf!("Sorting {}", n(steps.len())),
            Op::PutBack { items } => trf!("Putting back {}", n(items.len())),
            Op::Reunite { items } => trf!("Moving edits to their photos: {}", n(items.len())),
            Op::EmptyBin { paths, .. } if paths.first().is_some_and(|p| crate::drivebin::by_storage(p)) => trf!("Deleting {} from the network drive's recycle bin", n(paths.len())),
            Op::EmptyBin { paths, .. } => trf!("Deleting {} from the CircleBack bin", n(paths.len())),
            Op::Eject { roots } => trf!("Ejecting {}", drive_names(roots)),
            Op::Undo(u) => trf!("Undoing: {}", u.label),
        }
    }

    /// Moves a lot of data, so that many at once would only slow each other.
    fn heavy(&self) -> bool {
        matches!(self, Op::Copy { .. } | Op::CopyAcross { .. } | Op::Move { .. } | Op::Compress { .. } | Op::Extract { .. })
    }

    /// Everything this touches. Looks at the disk.
    fn claims(&self) -> Claims {
        let mut c = Collect::default();
        match self {
            Op::Copy { sources, dest_dir } | Op::Move { sources, dest_dir } => {
                for s in sources {
                    if matches!(self, Op::Move { .. }) {
                        c.takes(s);
                    }
                    c.reads(s);
                    if let Some(n) = s.file_name() {
                        c.makes(&dest_dir.join(n));
                    }
                }
            }
            Op::CopyAcross { items, .. } => {
                for (s, dir) in items {
                    c.reads(s);
                    if let Some(n) = s.file_name() {
                        c.makes(&dir.join(n));
                    }
                }
            }
            Op::Trash { paths } | Op::DeletePermanently { paths } | Op::EmptyBin { paths, .. } => paths.iter().for_each(|p| c.takes(p)),
            Op::Rename { from, to } => {
                c.takes(from);
                c.makes(to);
            }
            Op::RenameMany { pairs } => {
                for (from, to) in pairs {
                    c.takes(from);
                    c.makes(to);
                }
            }
            Op::NewFolder { path } | Op::NewFile { path } => c.makes(path),
            Op::Compress { sources, dest } => {
                sources.iter().for_each(|s| c.reads(s));
                c.makes(dest);
            }
            Op::Extract { archive, parent, here } => {
                c.reads(archive);
                crate::archive::parts(archive).iter().for_each(|p| c.reads(p));
                if *here {
                    c.fills(parent);
                } else {
                    let stem = crate::archive::stem(archive);
                    c.makes(&parent.join(if stem.is_empty() { tr!("Extracted").to_owned() } else { stem }));
                }
            }
            Op::Organize { steps, .. } => {
                for s in steps {
                    c.takes(&s.src);
                    if let (Some(to), Some(n)) = (&s.to, s.src.file_name()) {
                        c.makes(&to.join(n));
                    }
                }
            }
            Op::PutBack { items } => {
                for k in items {
                    c.takes(&k.path);
                    c.makes(&k.home());
                }
            }
            Op::Reunite { items } => {
                for i in items {
                    c.takes(&i.from);
                    c.makes(&i.to);
                    if i.over {
                        c.takes(&i.to);
                    }
                }
            }
            // Waits for the jobs that work on them, and gets our own watches
            // of their folders out of the way.
            Op::Eject { roots } => roots.iter().for_each(|r| c.takes(r)),
            Op::Undo(u) => {
                for s in &u.steps {
                    match s {
                        UndoStep::MoveBack { now, was } | UndoStep::FromBin { now, was } => {
                            c.takes(now);
                            c.makes(was);
                        }
                        UndoStep::Remove(p) | UndoStep::RemoveEmptyDir(p) => c.takes(p),
                        UndoStep::Restore(p) | UndoStep::MakeDir(p) => c.makes(p),
                    }
                }
            }
        }
        c.done()
    }
}

pub use crate::undo::{UndoEntry, UndoStep};

pub struct OpResult {
    pub message: String,
    pub is_error: bool,
    /// Path to select after the operation (e.g. a renamed or new item).
    pub select: Option<PathBuf>,
    /// How to reverse what was done (None when nothing can be undone).
    pub undo: Option<UndoEntry>,
    /// Items that could not go to the Trash (the drive has none, or it can't
    /// be created there). The app offers to delete them permanently.
    pub no_trash: Vec<PathBuf>,
    /// Done by the folder rules by themselves, not asked for just now.
    pub auto: bool,
}

/// What the Trash is called on this platform.
pub const TRASH_NAME: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

/// The answer to "this name already exists".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice {
    /// Send the existing item to the Recycle Bin and put the new one there.
    Replace,
    /// Give the new one another name ("name - Copy").
    KeepBoth,
    Skip,
    /// Only for two folders: put what the new one holds into the existing one.
    Merge,
}

#[derive(Clone, Debug)]
pub struct Conflict {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub src_size: u64,
    pub dst_size: u64,
    pub src_modified: Option<std::time::SystemTime>,
    pub dst_modified: Option<std::time::SystemTime>,
    pub dir: bool,
    /// Two folders, so `Choice::Merge` is possible.
    pub merge: bool,
    /// Two files that look identical: same size and date.
    pub same: bool,
}

/// What the UI can see of a job.
#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub total_items: u64,
    pub done_items: u64,
    /// The file being worked on.
    pub current: String,
    pub started: Option<Instant>,
    pub conflict: Option<Conflict>,
    /// Still counting what has to be done.
    pub scanning: bool,
    /// Comparing copies with their originals, before a move removes those.
    pub checking: bool,
    /// Of a deletion: how much is gone.
    pub freed: Option<Freed>,
}

struct Ctrl {
    paused: AtomicBool,
    cancel: AtomicBool,
    answer: Mutex<Option<(Choice, bool)>>,
    cv: Condvar,
    progress: Mutex<Progress>,
    last_repaint: AtomicU64,
}

pub struct Job {
    pub id: u64,
    pub title: String,
    ctrl: Arc<Ctrl>,
}

impl Job {
    pub fn progress(&self) -> Progress {
        self.ctrl.progress.lock().map(|p| p.clone()).unwrap_or_default()
    }
    pub fn paused(&self) -> bool {
        self.ctrl.paused.load(Ordering::Relaxed)
    }
}

/// How many big transfers run at once. One that is paused or waits for an
/// answer doesn't count.
const MOST_HEAVY: usize = 3;

/// A job that runs or waits.
struct Slot {
    id: u64,
    heavy: bool,
    ctrl: Arc<Ctrl>,
    /// None: still being found out.
    claims: Option<Arc<Claims>>,
    /// Waits only for its turn among the big ones.
    ready: bool,
    running: bool,
}

#[derive(Default)]
struct Queue {
    /// Oldest first.
    slots: Mutex<Vec<Slot>>,
    cv: Condvar,
}

impl Queue {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Slot>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wait until `done` is true of the jobs; false when `ctrl` was cancelled.
    /// Looks again now and then, as pausing and cancelling wake nobody here.
    fn wait(&self, ctrl: &Ctrl, mut done: impl FnMut(&mut Vec<Slot>) -> bool) -> bool {
        let mut slots = self.lock();
        loop {
            if ctrl.cancel.load(Ordering::Relaxed) {
                return false;
            }
            if done(&mut slots) {
                return true;
            }
            slots = self.cv.wait_timeout(slots, Duration::from_millis(100)).map(|r| r.0).unwrap_or_else(|e| e.into_inner().0);
        }
    }

    /// Wait until job `id` may start. It only ever waits for earlier jobs, so
    /// no two can wait for each other. None when it was cancelled.
    fn turn(&self, id: u64, op: &Op, ctrl: &Ctrl) -> Option<Arc<Claims>> {
        let mine = Arc::new(op.claims());
        if let Some(s) = self.lock().iter_mut().find(|s| s.id == id) {
            s.claims = Some(mine.clone());
        }
        self.cv.notify_all();
        let mut before: Vec<(u64, Arc<Claims>)> = Vec::new();
        let known = self.wait(ctrl, |slots| {
            let earlier = || slots.iter().take_while(|s| s.id != id);
            let all = earlier().all(|s| s.claims.is_some());
            if all {
                before = earlier().filter_map(|s| Some((s.id, s.claims.clone()?))).collect();
            }
            all
        });
        // Not under the lock: it can take a moment for very many files.
        before.retain(|(_, c)| c.conflict(&mine));
        let go = known
            && self.wait(ctrl, |slots| {
                if slots.iter().any(|s| before.iter().any(|b| b.0 == s.id)) {
                    return false;
                }
                let Some(k) = slots.iter().position(|s| s.id == id) else { return true };
                slots[k].ready = true;
                let idle = |c: &Ctrl| c.paused.load(Ordering::Relaxed) || c.progress.lock().is_ok_and(|p| p.conflict.is_some());
                let ahead = slots[..k].iter().filter(|s| s.heavy && s.ready && !s.running).count();
                let busy = slots.iter().filter(|s| s.heavy && s.running && !idle(&s.ctrl)).count();
                if slots[k].heavy && busy + ahead >= MOST_HEAVY {
                    return false;
                }
                slots[k].running = true;
                true
            });
        go.then_some(mine)
    }

    fn leave(&self, id: u64) {
        self.lock().retain(|s| s.id != id);
        self.cv.notify_all();
    }
}

/// Starts jobs, from any thread. The jobs show up in the operations panel at
/// the next [`Ops::poll`].
#[derive(Clone)]
pub struct Submitter {
    ctx: egui::Context,
    queue: Arc<Queue>,
    jobs: Sender<Job>,
    results: Sender<(u64, OpResult)>,
    next_id: Arc<AtomicU64>,
    watches: Watches,
}

impl Submitter {
    /// Returns the number of the job.
    pub fn submit(&self, op: Op) -> u64 {
        let ctrl = Arc::new(Ctrl {
            paused: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            answer: Mutex::new(None),
            cv: Condvar::new(),
            progress: Mutex::new(Progress::default()),
            last_repaint: AtomicU64::new(0),
        });
        let summary = op.describe();
        let id = {
            // Under the lock, so that the jobs stand in the order of their numbers.
            let mut slots = self.queue.lock();
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            slots.push(Slot { id, heavy: op.heavy(), ctrl: ctrl.clone(), claims: None, ready: false, running: false });
            let _ = self.jobs.send(Job { id, title: summary.clone(), ctrl: ctrl.clone() });
            id
        };
        let me = self.clone();
        let started = std::thread::Builder::new().name("file-ops".into()).spawn(move || {
            let res = if let Some(claims) = me.queue.turn(id, &op, &ctrl) {
                let _free = me.watches.let_go(&claims.gone);
                let mut w = Worker {
                    ctrl: &ctrl,
                    ctx: &me.ctx,
                    admin: Admin::NotAsked,
                    replaced_running: false,
                    tally: None,
                };
                if let Ok(mut p) = ctrl.progress.lock() {
                    p.started = Some(Instant::now());
                }
                me.ctx.request_repaint();
                let mut r = w.run(op);
                // Here, as the window may be closing.
                if let Some(u) = &mut r.undo {
                    crate::undo::save(u);
                }
                r
            } else {
                OpResult::plain(trf!("{}: cancelled", op.describe()), false)
            };
            me.finish(id, res);
        });
        if let Err(e) = started {
            self.finish(id, OpResult::plain(trf!("{summary} failed: {}", e), true));
        }
        id
    }

    fn finish(&self, id: u64, r: OpResult) {
        self.queue.leave(id);
        let _ = self.results.send((id, r));
        self.ctx.request_repaint();
    }
}

impl OpResult {
    fn plain(message: String, is_error: bool) -> Self {
        Self { message, is_error, select: None, undo: None, no_trash: Vec::new(), auto: false }
    }
}

pub struct Ops {
    submitter: Submitter,
    submitted: Receiver<Job>,
    rx: Receiver<(u64, OpResult)>,
    /// Running and waiting jobs, oldest first.
    pub jobs: Vec<Job>,
}

impl Ops {
    pub fn new(ctx: egui::Context) -> Self {
        let (results, rx) = unbounded();
        let (jobs, submitted) = unbounded();
        Self {
            submitter: Submitter { ctx, queue: Arc::default(), jobs, results, next_id: Arc::new(AtomicU64::new(1)), watches: Watches::default() },
            submitted,
            rx,
            jobs: Vec::new(),
        }
    }

    /// The folder watches that jobs let go of when they are in the way.
    pub fn watches(&self) -> Watches {
        self.submitter.watches.clone()
    }

    pub fn submitter(&self) -> Submitter {
        self.submitter.clone()
    }

    pub fn submit(&mut self, op: Op) -> u64 {
        let id = self.submitter.submit(op);
        self.take_submitted();
        id
    }

    /// Whether this job runs or waits.
    pub fn active(&self, id: u64) -> bool {
        self.jobs.iter().any(|j| j.id == id)
    }

    fn take_submitted(&mut self) {
        self.jobs.extend(self.submitted.try_iter());
    }

    /// The jobs that ended, by number.
    pub fn poll(&mut self) -> Vec<(u64, OpResult)> {
        let mut out = Vec::new();
        while let Ok((id, r)) = self.rx.try_recv() {
            // A job is announced before it starts, so it is in the list by now.
            self.take_submitted();
            self.jobs.retain(|j| j.id != id);
            out.push((id, r));
        }
        self.take_submitted();
        out
    }

    fn ctrl(&self, id: u64) -> Option<&Arc<Ctrl>> {
        self.jobs.iter().find(|j| j.id == id).map(|j| &j.ctrl)
    }

    pub fn set_paused(&self, id: u64, paused: bool) {
        if let Some(c) = self.ctrl(id) {
            c.paused.store(paused, Ordering::Relaxed);
            c.cv.notify_all();
        }
    }

    pub fn cancel(&self, id: u64) {
        if let Some(c) = self.ctrl(id) {
            c.cancel.store(true, Ordering::Relaxed);
            c.paused.store(false, Ordering::Relaxed);
            c.cv.notify_all();
        }
    }

    pub fn cancel_all(&self) {
        for j in &self.jobs {
            self.cancel(j.id);
        }
    }

    /// Answer the job's pending conflict.
    pub fn answer(&self, id: u64, choice: Choice, all: bool) {
        if let Some(c) = self.ctrl(id) {
            if let Ok(mut a) = c.answer.lock() {
                *a = Some((choice, all));
            }
            c.cv.notify_all();
        }
    }

    /// The questions of all jobs that wait for an answer.
    pub fn conflicts(&self) -> impl Iterator<Item = (u64, Conflict)> + '_ {
        self.jobs.iter().filter_map(|j| j.progress().conflict.map(|c| (j.id, c)))
    }
}

fn drive_names(roots: &[PathBuf]) -> String {
    roots.iter().map(|r| fs::display_name(r)).collect::<Vec<_>>().join(", ")
}

/// A number for the names of work files, as several jobs can be in one folder.
fn serial() -> u64 {
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

const CANCELLED: &str = "cancelled";

/// The answers that hold for the rest of a job.
#[derive(Default)]
struct Remembered {
    folders: Option<Choice>,
    /// For files that differ.
    files: Option<Choice>,
    /// For files that look identical.
    same: Option<Choice>,
}

/// Something to copy or move, and the folder it goes into.
struct Bring {
    src: PathBuf,
    into: PathBuf,
    /// It comes out of a folder that is being merged.
    inside: bool,
}

/// Whether what is in the folder `src` can go into the folder `dst`. Links
/// stay out of it: behind one could be the very folder that is merged.
fn can_merge(src: &Path, dst: &Path) -> bool {
    let real = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
    real(src)
        && real(dst)
        && match (src.canonicalize(), dst.canonicalize()) {
            (Ok(a), Ok(b)) => !a.starts_with(&b) && !b.starts_with(&a),
            _ => false,
        }
}

/// Two files of one name, with the same size and date.
fn looks_same(a: &Path, b: &Path) -> bool {
    let (Ok(a), Ok(b)) = (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b)) else { return false };
    let (Ok(x), Ok(y)) = (a.modified(), b.modified()) else { return false };
    // FAT keeps times to two seconds.
    let apart = x.duration_since(y).or_else(|_| y.duration_since(x)).unwrap_or(Duration::MAX);
    a.is_file() && b.is_file() && a.len() == b.len() && apart <= Duration::from_secs(2)
}

struct Worker<'a> {
    ctrl: &'a Ctrl,
    ctx: &'a egui::Context,
    /// Administrator rights for this job, asked for at the first refusal.
    admin: Admin,
    /// CircleBack's own running exe was replaced (it was moved aside).
    replaced_running: bool,
    /// How much a deletion frees.
    tally: Option<Tally>,
}

enum Admin {
    NotAsked,
    Granted(elevate::Helper),
    /// Said No at the UAC prompt, or the helper could not start (why).
    Refused(Option<String>),
}

/// Whether `p` is the exe of this running CircleBack.
fn is_own_exe(p: &Path) -> bool {
    std::env::current_exe().is_ok_and(|me| same_ignoring_case(&me, p) || same_place(&me, p))
}

fn is_sharing(e: &std::io::Error) -> bool {
    // ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
    cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33))
}

/// "Open in Notepad, Word": a program holds the file, so neither retrying
/// nor administrator rights will help until it is closed there.
fn in_use_error(apps: &[String]) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::ResourceBusy,
        trf!("it is open in {}. Close it there, then try again", apps.join(", ")),
    )
}

/// The same error, saying which program holds `p` when one does.
fn explain_in_use(p: &Path, e: std::io::Error) -> std::io::Error {
    if is_sharing(&e) || elevate::is_denied(&e) {
        let apps = elevate::in_use_by(p);
        if !apps.is_empty() {
            return in_use_error(&apps);
        }
    }
    e
}

#[cfg(test)]
thread_local! {
    /// Tests: a copy of this name arrives damaged.
    static DAMAGE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    /// Tests: pretend that Windows refuses changes under this folder.
    static DENY_UNDER: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Tests: the refusal `DENY_UNDER` stands for, when `cmd` writes there.
fn test_refusal(cmd: &Cmd) -> Option<std::io::Error> {
    #[cfg(test)]
    {
        let written: Vec<&Path> = match *cmd {
            Cmd::Copy(_, b) | Cmd::Rename(_, b) => vec![b],
            Cmd::MakeDir(a) | Cmd::MakeFile(a) | Cmd::Remove(a) | Cmd::Trash(a) | Cmd::DeleteAtReboot(a) => vec![a],
        };
        let mut written = written;
        if let Cmd::Rename(a, _) = *cmd {
            written.push(a);
        }
        let denied = DENY_UNDER.with(|d| d.borrow().as_ref().is_some_and(|root| written.iter().any(|w| w.starts_with(root))));
        if denied {
            return Some(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        }
    }
    let _ = cmd;
    None
}

/// The way to the UI, for every thread of a job.
#[derive(Clone, Copy)]
struct Report<'a> {
    ctrl: &'a Ctrl,
    ctx: &'a egui::Context,
}

impl Report<'_> {
    fn update(&self, f: impl FnOnce(&mut Progress)) {
        if let Ok(mut p) = self.ctrl.progress.lock() {
            f(&mut p);
        }
        // Repaint at most every 100 ms for progress.
        let now = Instant::now()
            .duration_since(*START.get_or_init(Instant::now))
            .as_millis() as u64;
        let last = self.ctrl.last_repaint.load(Ordering::Relaxed);
        if now.saturating_sub(last) >= 100 {
            self.ctrl.last_repaint.store(now, Ordering::Relaxed);
            self.ctx.request_repaint();
        }
    }

    /// Wait while paused; Err when cancelled.
    fn checkpoint(&self) -> std::io::Result<()> {
        loop {
            if self.ctrl.cancel.load(Ordering::Relaxed) {
                return Err(std::io::Error::other(CANCELLED));
            }
            if !self.ctrl.paused.load(Ordering::Relaxed) {
                return Ok(());
            }
            let g = self.ctrl.answer.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self.ctrl.cv.wait_timeout(g, Duration::from_millis(200));
        }
    }

    fn cancelled(&self) -> bool {
        self.ctrl.cancel.load(Ordering::Relaxed)
    }

    /// Copy `f`, counting it in the progress; `stop` ends it early.
    fn copy_file(&self, route: &copy::Route, huge: usize, f: &copy::File, stop: &AtomicBool) -> std::io::Result<()> {
        self.update(|p| p.current = fs::display_name(&f.src));
        let sent = std::cell::Cell::new(0u64);
        let r = copy::copy_on(route, huge, f, &|n| {
            self.checkpoint()?;
            if stop.load(Ordering::Relaxed) {
                return Err(std::io::Error::other("stopped"));
            }
            // Never more than was counted before the start, even if the file
            // grows or has more to it (Windows counts what is attached).
            let n = n.min(f.size - sent.get());
            sent.set(sent.get() + n);
            // A small file is counted once, when it is done.
            if sent.get() < f.size {
                self.update(|p| p.done_bytes += n);
            } else {
                sent.set(sent.get() - n);
            }
            Ok(())
        });
        self.update(|p| {
            p.done_bytes += f.size - sent.get();
            p.done_items += 1;
        });
        r
    }
}

impl Report<'_> {
    /// Compare `f` with its copy, counting it in the progress.
    fn compare_file(&self, f: &copy::File) -> std::io::Result<copy::Alike> {
        self.update(|p| p.current = fs::display_name(&f.src));
        #[cfg(test)]
        DAMAGE.with(|d| {
            if d.borrow().as_ref().is_some_and(|n| f.dst.ends_with(n)) {
                std::fs::write(&f.dst, vec![b'!'; f.size as usize]).unwrap();
            }
        });
        let sent = std::cell::Cell::new(0u64);
        let r = copy::compare(&f.src, &f.dst, &|n| {
            self.checkpoint()?;
            let n = n.min(f.size - sent.get());
            sent.set(sent.get() + n);
            self.update(|p| p.done_bytes += n);
            Ok(())
        });
        self.update(|p| p.done_bytes += f.size - sent.get());
        r
    }
}

impl<'a> Worker<'a> {
    fn report(&self) -> Report<'a> {
        Report { ctrl: self.ctrl, ctx: self.ctx }
    }

    fn update(&self, f: impl FnOnce(&mut Progress)) {
        self.report().update(f);
    }

    /// Wait while paused; Err when cancelled.
    fn checkpoint(&self) -> std::io::Result<()> {
        self.report().checkpoint()
    }

    /// Do `local`. When Windows refuses it for lack of rights (Program
    /// Files, other users' folders...), do `cmd` as administrator instead.
    fn guarded(&mut self, cmd: Cmd, local: impl FnOnce() -> std::io::Result<()>) -> std::io::Result<()> {
        let r = match test_refusal(&cmd) {
            Some(e) => Err(e),
            None => local(),
        };
        match r {
            Err(e) if elevate::is_denied(&e) || is_sharing(&e) => self.elevated(cmd, e),
            r => r,
        }
    }

    /// `cmd` was refused with `e`: say which program holds the file, or
    /// ask for administrator rights (once per job, like Explorer's
    /// "You'll need to provide administrator permission") and do it so.
    fn elevated(&mut self, cmd: Cmd, e: std::io::Error) -> std::io::Result<()> {
        let held = match cmd {
            Cmd::Copy(a, _) | Cmd::Rename(a, _) | Cmd::Remove(a) | Cmd::Trash(a) => Some(a),
            Cmd::MakeDir(_) | Cmd::MakeFile(_) | Cmd::DeleteAtReboot(_) => None,
        };
        if let Some(p) = held.filter(|p| !is_own_exe(p)) {
            let apps = elevate::in_use_by(p);
            if !apps.is_empty() {
                return Err(in_use_error(&apps));
            }
        }
        if is_sharing(&e) || !(cfg!(windows) || cfg!(test)) {
            return Err(e);
        }
        if let Admin::NotAsked = self.admin {
            let before = self.ctrl.progress.lock().map(|p| p.current.clone()).unwrap_or_default();
            self.update(|p| p.current = tr!("Waiting for administrator permission\u{2026}").into());
            self.ctx.request_repaint();
            // One question at a time, also when several jobs are refused.
            static ASKING: Mutex<()> = Mutex::new(());
            let _one = ASKING.lock();
            self.admin = match elevate::Helper::start() {
                Ok(h) => Admin::Granted(h),
                Err(err) if elevate::is_declined(&err) => Admin::Refused(None),
                Err(err) => Admin::Refused(Some(err.to_string())),
            };
            self.update(|p| p.current = before);
        }
        match &mut self.admin {
            Admin::Granted(h) => h.call(cmd).map_err(|err| match held {
                Some(p) => elevate::refused_for_good(Some(p), explain_in_use(p, err)),
                None => elevate::refused_for_good(None, err),
            }),
            Admin::Refused(None) => Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                tr!("access is denied (it needs administrator permission, which was not given)"),
            )),
            Admin::Refused(Some(why)) => Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                trf!("access is denied, and asking for administrator permission failed: {why}"),
            )),
            Admin::NotAsked => Err(e),
        }
    }

    /// Unpack into a hidden work folder next to the result, then move the
    /// contents into place, so a failed or cancelled job leaves nothing
    /// half-written behind. Returns what was created.
    fn extract(&self, archive: &Path, parent: &Path, here: bool) -> std::io::Result<Vec<PathBuf>> {
        let total = crate::archive::source_len(archive);
        self.update(|p| {
            p.total_bytes = total;
            p.current = fs::display_name(archive);
        });
        std::fs::create_dir_all(parent)?;
        let work = fs::unique_dest(parent, &format!(".circleback-extract-{}-{}", std::process::id(), serial()));
        std::fs::create_dir(&work)?;
        let mut last = Instant::now();
        let r = crate::archive::extract(archive, &work, &mut |name, done| {
            self.checkpoint()?;
            if last.elapsed() >= Duration::from_millis(50) {
                last = Instant::now();
                let name = name.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(name).to_owned();
                self.update(|p| {
                    p.done_bytes = done.min(total);
                    p.current = name;
                });
            }
            Ok(())
        });
        if let Err(e) = r {
            let _ = std::fs::remove_dir_all(&work);
            return Err(e);
        }
        self.update(|p| p.done_bytes = total);
        let tops: Vec<PathBuf> = std::fs::read_dir(&work)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        let stem = crate::archive::stem(archive);
        let stem = if stem.is_empty() { tr!("Extracted").to_owned() } else { stem };
        let mut made = Vec::new();
        let result = (|| {
            if here {
                for t in &tops {
                    let name = t.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let dst = fs::unique_dest(parent, &name);
                    std::fs::rename(t, &dst)?;
                    made.push(dst);
                }
            } else if let [only] = tops.as_slice()
                && only.is_dir()
                && only.file_name().is_some_and(|n| n.to_string_lossy() == stem)
            {
                // The archive already holds one folder named like it: no
                // need to put it inside another folder of the same name.
                let dst = fs::unique_dest(parent, &stem);
                std::fs::rename(only, &dst)?;
                made.push(dst);
            } else {
                let dst = fs::unique_dest(parent, &stem);
                std::fs::rename(&work, &dst)?;
                made.push(dst);
            }
            Ok::<_, std::io::Error>(())
        })();
        let _ = std::fs::remove_dir_all(&work);
        result.map(|()| made)
    }

    fn cancelled(&self) -> bool {
        self.ctrl.cancel.load(Ordering::Relaxed)
    }

    /// Ask the UI what to do about `dst` existing; blocks until answered.
    fn ask(&self, src: &Path, dst: &Path, remembered: &mut Remembered) -> Option<Choice> {
        let meta = |p: &Path| std::fs::metadata(p).ok();
        let (sm, dm) = (meta(src), meta(dst));
        let folder = [&sm, &dm].into_iter().flatten().any(|m| m.is_dir());
        let merge = folder && can_merge(src, dst);
        let same = looks_same(src, dst);
        let known = match (folder, same) {
            (true, _) => remembered.folders,
            (_, true) => remembered.same,
            _ => remembered.files,
        };
        if let Some(c) = known.filter(|c| *c != Choice::Merge || merge) {
            return Some(c);
        }
        let conflict = Conflict {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
            src_size: sm.as_ref().map(|m| m.len()).unwrap_or(0),
            dst_size: dm.as_ref().map(|m| m.len()).unwrap_or(0),
            src_modified: sm.as_ref().and_then(|m| m.modified().ok()),
            dst_modified: dm.as_ref().and_then(|m| m.modified().ok()),
            dir: sm.map(|m| m.is_dir()).unwrap_or(false),
            merge,
            same,
        };
        if let Ok(mut a) = self.ctrl.answer.lock() {
            *a = None;
        }
        self.update(|p| p.conflict = Some(conflict));
        self.ctx.request_repaint();
        let mut g = self.ctrl.answer.lock().unwrap_or_else(|e| e.into_inner());
        let ans = loop {
            if self.cancelled() {
                break None;
            }
            if let Some(a) = g.take() {
                break Some(a);
            }
            g = self
                .ctrl
                .cv
                .wait_timeout(g, Duration::from_millis(200))
                .map(|r| r.0)
                .unwrap_or_else(|e| e.into_inner().0);
        };
        drop(g);
        self.update(|p| p.conflict = None);
        let (choice, all) = ans?;
        if all {
            // What was said of a file never decides over a whole folder.
            if folder {
                remembered.folders = Some(choice);
            }
            if choice != Choice::Merge {
                // An earlier answer for the identical ones still holds.
                if same || remembered.same.is_none() {
                    remembered.same = Some(choice);
                }
                // Nor does what was said of identical files decide over
                // those that differ: there, something could get lost.
                if !same {
                    remembered.files = Some(choice);
                }
            }
        }
        Some(choice)
    }

    /// The names are found out first: afterwards nobody knows them.
    fn eject(&self, roots: &[PathBuf]) -> OpResult {
        let names = drive_names(roots);
        self.update(|p| p.current = names.clone());
        match crate::eject::eject(roots, &|| self.checkpoint()) {
            Ok(()) => OpResult::plain(trf!("Ejected {names}. It is safe to unplug now"), false),
            Err(e) if e.to_string() == CANCELLED => OpResult::plain(trf!("{}: cancelled", trf!("Ejecting {names}")), false),
            Err(e) => OpResult::plain(trf!("Could not eject {names}: {e}"), true),
        }
    }

    fn run(&mut self, op: Op) -> OpResult {
        if let Op::Eject { roots } = &op {
            return self.eject(roots);
        }
        let started = crate::undo::now();
        let summary = op.describe();
        let mut errors: Vec<String> = Vec::new();
        let mut select = None;
        let mut steps: Vec<UndoStep> = Vec::new();
        let mut undo_label = summary.clone();
        let mut undoable = true;
        let mut no_trash: Vec<PathBuf> = Vec::new();
        // How many of the deleted went to CircleBack's own bin.
        let mut in_bin = 0;
        // And to the bin of the network storage.
        let mut in_storage = 0;
        // The network drive where files were deleted for good: it may keep them.
        let mut kept_on: Option<PathBuf> = None;
        let from_ours = matches!(op, Op::EmptyBin { .. });
        // Files that were not brought into a merged folder, as it has them.
        // In a move, they stay where they were.
        let mut there = 0;
        let mut stays = false;
        // What is missing in a new zip, and why.
        let mut left_out: Vec<String> = Vec::new();
        match op {
            Op::Copy { sources, dest_dir } | Op::Move { sources, dest_dir }
                if sources.is_empty() || dest_dir.as_os_str().is_empty() =>
            {
                let _ = (sources, dest_dir);
            }
            Op::Copy { sources, dest_dir } => {
                undo_label = trf!("copy of {}", count(sources.len()));
                there = self.transfer(&sources, &dest_dir, false, &mut steps, &mut select, &mut errors);
            }
            Op::Move { sources, dest_dir } => {
                undo_label = trf!("move of {}", count(sources.len()));
                there = self.transfer(&sources, &dest_dir, true, &mut steps, &mut select, &mut errors);
                stays = true;
            }
            Op::CopyAcross { items, to } => {
                undo_label = trf!("copy of {}", count(items.len()));
                self.copy_across(&items, &to, &mut steps, &mut errors);
            }
            Op::Trash { paths } => {
                undo_label = trf!("delete of {}", count(paths.len()));
                let total = paths.len();
                self.update(|p| p.total_items = total as u64);
                self.tally = Some(Tally::new(&paths, &[], false));
                let mut stayed: Vec<(String, std::io::Error)> = Vec::new();
                let mut parts = crate::recycle::Parts::new(paths);
                while let Some(chunk) = parts.next() {
                    if self.checkpoint().is_err() {
                        errors.push(CANCELLED.into());
                        break;
                    }
                    self.update(|p| p.current = fs::display_name(&chunk[0]));
                    let (here, missing): (Vec<PathBuf>, Vec<PathBuf>) = chunk.iter().cloned().partition(|p| p.symlink_metadata().is_ok());
                    let gone = || std::io::Error::from(std::io::ErrorKind::NotFound);
                    stayed.extend(missing.iter().map(|p| (fs::display_name(p), gone())));
                    self.look_at(&here);
                    let mut refused: Vec<PathBuf> = Vec::new();
                    for (p, r) in here.iter().zip(crate::recycle::recycle(&here)) {
                        match r.or_else(|e| self.guarded(Cmd::Trash(p), || Err(e))) {
                            Ok(()) => {
                                self.moved(p, true);
                                steps.push(UndoStep::Restore(p.clone()))
                            }
                            Err(e) if crate::recycle::can_only_delete(&e) && !is_sharing(&e) && p.symlink_metadata().is_ok() => {
                                refused.push(p.clone())
                            }
                            Err(e) => {
                                self.moved(p, false);
                                stayed.push((fs::display_name(p), e))
                            }
                        }
                    }
                    self.update(|p| p.done_items += (chunk.len() - refused.len()) as u64);
                    if !here.is_empty() && refused.len() == here.len() {
                        // No use in trying the rest one by one.
                        refused.extend(parts.none_taken(here.len()));
                    }
                    let before = steps.len();
                    let r = self.to_bin(refused, &mut steps, &mut stayed, &mut no_trash);
                    let ours = |s: &&UndoStep| matches!(s, UndoStep::FromBin { now, .. } if crate::drivebin::is_ours(now));
                    in_bin += steps[before..].iter().filter(ours).count();
                    in_storage += steps[before..].iter().filter(|s| !ours(s)).count();
                    if r.is_err() {
                        errors.push(CANCELLED.into());
                        break;
                    }
                }
                if let [(name, e)] = &stayed[..]
                    && total == 1
                {
                    errors.push(format!("{name}: {e}"));
                } else if !stayed.is_empty() {
                    errors.push(trf!("{} of {total} moved. Not moved: {}", steps.len(), by_reason(&stayed)));
                }
            }
            Op::DeletePermanently { paths } => {
                undoable = false;
                kept_on = paths.iter().find_map(|p| crate::drivebin::may_be_kept(p));
                self.update(|p| p.total_items = paths.len() as u64);
                self.tally = Some(Tally::new(&paths, &[], true));
                for (k, p) in paths.into_iter().enumerate() {
                    if self.checkpoint().is_err() {
                        errors.push(CANCELLED.into());
                        break;
                    }
                    self.update(|pr| pr.current = fs::display_name(&p));
                    let mut r = self.removing(k, &p, |each| tally::remove(&p, each));
                    if r.as_ref().is_err_and(|e| e.to_string() != CANCELLED) {
                        // The system's own way may know more.
                        r = self.guarded(Cmd::Remove(&p), || if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) });
                    }
                    if let Err(e) = r {
                        if e.to_string() == CANCELLED {
                            errors.push(CANCELLED.into());
                            break;
                        }
                        errors.push(format!("{}: {e}", p.display()));
                    }
                    self.update(|pr| pr.done_items += 1);
                }
            }
            Op::EmptyBin { paths, sizes } => {
                undoable = false;
                let _quiet = tally::quiet();
                self.tally = Some(Tally::new(&paths, &sizes, true));
                self.update(|p| p.total_items = paths.len() as u64);
                kept_on = paths.first().and_then(|p| crate::drivebin::may_be_kept(p));
                let mut stayed = Vec::new();
                for (k, p) in paths.iter().enumerate() {
                    if self.checkpoint().is_err() {
                        errors.push(CANCELLED.into());
                        break;
                    }
                    self.update(|pr| pr.current = fs::display_name(p));
                    let r = self.removing(k, p, |each| crate::drivebin::purge(p, each));
                    if let Err(e) = r {
                        if e.to_string() == CANCELLED {
                            errors.push(CANCELLED.into());
                            break;
                        }
                        stayed.push((fs::display_name(p), explain_in_use(p, e)));
                    }
                    self.update(|pr| pr.done_items += 1);
                }
                if !stayed.is_empty() {
                    errors.push(by_reason(&stayed));
                }
            }
            // Done above.
            Op::Eject { .. } => {}
            Op::PutBack { items } => {
                undoable = false;
                let _quiet = tally::quiet();
                self.update(|p| p.total_items = items.len() as u64);
                let mut stayed = Vec::new();
                for k in &items {
                    if self.checkpoint().is_err() {
                        errors.push(CANCELLED.into());
                        break;
                    }
                    self.update(|p| p.current = k.name.clone());
                    // Never in the place of something that is there now.
                    let home = k.home();
                    let to = match (home.parent(), home.file_name()) {
                        (Some(d), Some(n)) => fs::unique_dest(d, &n.to_string_lossy()),
                        _ => home,
                    };
                    match crate::drivebin::take_out(&k.path, &to) {
                        Ok(()) => select = Some(to),
                        Err(e) => stayed.push((k.name.clone(), explain_in_use(&k.path, e))),
                    }
                    self.update(|p| p.done_items += 1);
                }
                if !stayed.is_empty() {
                    errors.push(by_reason(&stayed));
                }
            }
            Op::Reunite { items } => {
                undo_label = trf!("edits moved to their photos: {}", count(items.len()));
                self.update(|p| p.total_items = items.len() as u64);
                let mut stayed = Vec::new();
                for i in &items {
                    if self.checkpoint().is_err() {
                        errors.push(CANCELLED.into());
                        break;
                    }
                    let name = fs::display_name(&i.from);
                    self.update(|p| p.current = name.clone());
                    if let Err(e) = self.reunite(i, &mut steps) {
                        stayed.push((name, explain_in_use(&i.from, e)));
                    }
                    self.update(|p| p.done_items += 1);
                }
                if !stayed.is_empty() {
                    errors.push(by_reason(&stayed));
                }
            }
            Op::Rename { from, to } => {
                undo_label = trf!("rename to {}", fs::display_name(&to));
                if !is_free(&to) && !same_item(&from, &to) {
                    errors.push(trf!("{} already exists", to.display()));
                } else {
                    // A photo's edits (XMP) find it by its name: both or neither.
                    match crate::renames::along(&from, &to) {
                        Ok(along) => {
                            for (a, b) in std::iter::once((from, to.clone())).chain(along) {
                                let done = if same_item(&a, &b) || is_free(&b) {
                                    self.guarded(Cmd::Rename(&a, &b), || rename_or_respell(&a, &b)).map_err(|e| e.to_string())
                                } else {
                                    Err(trf!("{} already exists", b.display()))
                                };
                                match done {
                                    Ok(()) => steps.push(UndoStep::MoveBack { now: b, was: a }),
                                    Err(e) => {
                                        errors.push(e);
                                        break;
                                    }
                                }
                            }
                            if errors.is_empty() {
                                select = Some(to);
                            } else {
                                // What can't go back stays in the steps, for undo.
                                while let Some(UndoStep::MoveBack { now, was }) = steps.last() {
                                    if let Err(e) = self.guarded(Cmd::Rename(now, was), || rename_or_respell(now, was)) {
                                        errors.push(format!("{}: {e}", now.display()));
                                        break;
                                    }
                                    steps.pop();
                                }
                            }
                        }
                        Err(e) => errors.push(e),
                    }
                }
            }
            Op::RenameMany { pairs } => {
                undo_label = trf!("rename of {}", count(pairs.len()));
                match rename_many(&pairs) {
                    Ok(()) => {
                        for (from, to) in &pairs {
                            steps.push(UndoStep::MoveBack { now: to.clone(), was: from.clone() });
                        }
                        select = pairs.first().map(|p| p.1.clone());
                    }
                    Err(e) => errors.push(e),
                }
            }
            Op::NewFolder { path } => {
                undo_label = trf!("new folder {}", fs::display_name(&path));
                match self.guarded(Cmd::MakeDir(&path), || std::fs::create_dir(&path)) {
                    Ok(()) => {
                        steps.push(UndoStep::Remove(path.clone()));
                        select = Some(path);
                    }
                    Err(e) => errors.push(e.to_string()),
                }
            }
            Op::NewFile { path } => {
                undo_label = trf!("new file {}", fs::display_name(&path));
                let made = self.guarded(Cmd::MakeFile(&path), || {
                    std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map(drop)
                });
                match made {
                    Ok(()) => {
                        steps.push(UndoStep::Remove(path.clone()));
                        select = Some(path);
                    }
                    Err(e) => errors.push(e.to_string()),
                }
            }
            Op::Compress { sources, dest } => {
                undo_label = trf!("compress to {}", fs::display_name(&dest));
                match self.compress(&sources, &dest) {
                    Ok((made, skipped)) => {
                        undo_label = trf!("compress to {}", fs::display_name(&made));
                        steps.push(UndoStep::Remove(made.clone()));
                        select = Some(made);
                        left_out = skipped;
                    }
                    Err(e) => errors.push(e.to_string()),
                }
            }
            Op::Extract { archive, parent, here } => {
                undo_label = trf!("extract of {}", fs::display_name(&archive));
                match self.extract(&archive, &parent, here) {
                    Ok(made) => {
                        select = made.first().cloned();
                        steps.extend(made.into_iter().map(UndoStep::Remove));
                    }
                    Err(e) => errors.push(e.to_string()),
                }
            }
            Op::Organize { steps, auto } => return self.organize(steps, auto),
            Op::Undo(entry) => {
                undoable = false;
                if let Some(d) = entry.missing_drive() {
                    // Kept for when the drive is back.
                    let message = trf!("Nothing was undone: {} isn't connected. Undo again once it is", d.display());
                    let auto = entry.auto;
                    return OpResult { undo: Some(entry), auto, ..OpResult::plain(message, true) };
                }
                self.update(|p| p.total_items = entry.steps.len() as u64);
                let (done, stayed) = self.undo(&entry);
                if !stayed.is_empty() {
                    let why = by_reason(&stayed);
                    return OpResult::plain(if done == 0 { trf!("{summary}: nothing was undone. {why}") } else { trf!("{summary}: only partly undone. {why}") }, true);
                }
            }
        }
        self.tally = None;
        let moved = steps.len();
        let undo = (undoable && !steps.is_empty()).then(|| self.can_undo(undo_label, steps, started, false));
        let cancelled = errors.iter().any(|e| e.contains(CANCELLED));
        if !no_trash.is_empty() {
            let what = if no_trash.len() == 1 {
                format!("\u{201c}{}\u{201d}", fs::display_name(&no_trash[0]))
            } else {
                count(no_trash.len())
            };
            let mut message = trf!("{what} can't go to the {TRASH_NAME} on this drive");
            if errors.is_empty() && moved > 0 {
                message = trf!("{} moved. {message}", count(moved));
            }
            if !errors.is_empty() {
                message.push_str(&trf!("; also: {}", list_errors(&errors)));
            }
            return OpResult {
                message,
                is_error: !errors.is_empty(),
                select,
                undo,
                no_trash,
                auto: false,
            };
        }
        if errors.is_empty() && !left_out.is_empty() {
            let n = left_out.len();
            OpResult {
                message: trf!("{summary}: the ZIP is incomplete, {n} could not be read: {}", list_errors(&left_out)),
                is_error: true,
                select,
                undo,
                no_trash,
                auto: false,
            }
        } else if errors.is_empty() {
            OpResult {
                message: if self.replaced_running {
                    trf!("{summary}: done. Restart CircleBack to use the new version")
                } else if there > 0 && stays {
                    trf!("{summary}: done. {} stayed where they were: files with the same size and date are already there", count(there))
                } else if there > 0 {
                    trf!("{summary}: done. {} skipped: files with the same size and date are already there", count(there))
                } else if in_bin > 0 && in_bin == moved {
                    trf!("Moved to the CircleBack bin: {}", count(in_bin))
                } else if in_storage > 0 && in_storage == moved {
                    trf!("Moved to the network drive's own recycle bin: {}", count(in_storage))
                } else if let Some(root) = &kept_on {
                    let bin = crate::drivebin::storage_folder(root);
                    let seen = bin.as_ref().and_then(|b| crate::drivebin::ours_in(b).filter(|_| from_ours).or_else(|| crate::drivebin::seen_in(b)));
                    match seen.map(|s| (true, s)).or(bin.map(|b| (false, b))) {
                        Some((true, d)) => {
                            trf!("{summary}: done. The network drive may keep them in its own recycle bin ({}): the space is free once that is emptied too", d.display())
                        }
                        Some((false, d)) => trf!("{summary}: done. The network drive may still keep them in {}, even if that looks empty from here: empty the recycle bin on the drive's own web page", d.display()),
                        None => trf!("{summary}: done. If the space isn't free, look for a recycle bin on the network drive's own web page"),
                    }
                } else if in_bin > 0 {
                    trf!("{summary}: done. In the CircleBack bin: {}", count(in_bin))
                } else {
                    trf!("{summary}: done")
                },
                is_error: false,
                select,
                undo,
                no_trash,
                auto: false,
            }
        } else if cancelled && errors.len() == 1 {
            OpResult {
                message: if undo.is_some() {
                    trf!("{summary}: cancelled (what was done can be undone)")
                } else {
                    trf!("{summary}: cancelled, nothing was changed")
                },
                is_error: false,
                select,
                undo,
                no_trash,
                auto: false,
            }
        } else {
            OpResult {
                message: trf!("{summary} failed: {}", list_errors(&errors)),
                is_error: true,
                select,
                undo,
                no_trash,
                auto: false,
            }
        }
    }

    /// Notes how everything looks now, which can take a moment in big folders.
    fn can_undo(&self, label: String, steps: Vec<UndoStep>, started: i64, auto: bool) -> UndoEntry {
        self.update(|p| p.scanning = true);
        let u = UndoEntry::new(label, steps, started, auto);
        self.update(|p| p.scanning = false);
        u
    }

    fn show_freed(&self) {
        if let Some(t) = &self.tally {
            let f = t.freed();
            self.update(|p| p.freed = Some(f));
        }
    }

    /// Before these are moved to a bin.
    fn look_at(&self, paths: &[PathBuf]) {
        if let Some(t) = &self.tally {
            paths.iter().for_each(|p| t.look(p));
        }
    }

    /// `p` went to a bin as a whole, or stayed.
    fn moved(&mut self, p: &Path, ok: bool) {
        if let Some(t) = &mut self.tally {
            t.moved(p, ok);
        }
        self.show_freed();
    }

    /// Remove item `k`, `path`, file by file with `f`, showing how it goes on.
    fn removing(&mut self, k: usize, path: &Path, f: impl FnOnce(&mut tally::Each) -> std::io::Result<()>) -> std::io::Result<()> {
        let Some(mut t) = self.tally.take() else { return f(&mut |_| Ok(())) };
        t.begin(k);
        let report = self.report();
        let r = f(&mut |s| {
            if let Step::Next(_) = s {
                report.checkpoint()?;
            }
            t.step(k, &s);
            let freed = t.freed();
            report.update(|p| {
                p.freed = Some(freed);
                p.scanning = matches!(s, Step::Looking) && freed.files == 0;
                if let Step::Next(f) = s
                    && let Ok(inside) = f.strip_prefix(path)
                    && !inside.as_os_str().is_empty()
                {
                    p.current = format!("{}{}{}", fs::display_name(path), std::path::MAIN_SEPARATOR, inside.display());
                }
            });
            // The time a file takes is running now, a pause is not part of it.
            if let Step::Next(_) = s { Ok(()) } else { report.checkpoint() }
        });
        t.end(k);
        self.tally = Some(t);
        self.update(|p| p.scanning = false);
        self.show_freed();
        r
    }

    /// What the Recycle Bin refused goes to CircleBack's own bin, if the drive
    /// can have one; the rest to `no_trash`. Err: cancelled.
    fn to_bin(
        &mut self,
        paths: Vec<PathBuf>,
        steps: &mut Vec<UndoStep>,
        stayed: &mut Vec<(String, std::io::Error)>,
        no_trash: &mut Vec<PathBuf>,
    ) -> std::io::Result<()> {
        const PART: usize = 50;
        let mut drives: Vec<(Option<PathBuf>, Vec<PathBuf>)> = Vec::new();
        for p in paths {
            let root = crate::drivebin::root_for(&p);
            match drives.iter_mut().find(|d| d.0 == root) {
                Some(d) => d.1.push(p),
                None => drives.push((root, vec![p])),
            }
        }
        for (root, items) in drives {
            let Some(root) = root else {
                no_trash.extend(items);
                continue;
            };
            let mut parts = items.chunks(PART);
            while let Some(part) = parts.next() {
                self.checkpoint()?;
                self.update(|p| p.current = fs::display_name(&part[0]));
                self.look_at(part);
                let refused = no_trash.len();
                for (p, r) in part.iter().zip(crate::drivebin::put(&root, part)) {
                    self.moved(p, r.is_ok());
                    match r {
                        Ok(now) => steps.push(UndoStep::FromBin { now, was: p.clone() }),
                        Err(e) if crate::recycle::can_only_delete(&e) && !is_sharing(&e) && p.symlink_metadata().is_ok() => no_trash.push(p.clone()),
                        Err(e) => stayed.push((fs::display_name(p), explain_in_use(p, e))),
                    }
                }
                self.update(|p| p.done_items += part.len() as u64);
                if no_trash.len() - refused == PART {
                    // No bin can be made here: ask about the rest now.
                    no_trash.extend(parts.by_ref().flatten().cloned());
                }
            }
        }
        Ok(())
    }

    /// Carry out what the folder rules decided. Never asks, never replaces a
    /// file, never deletes for good; files that changed since are left alone.
    fn organize(&mut self, steps: Vec<crate::rules::Step>, auto: bool) -> OpResult {
        // A rule must not bring up an administrator prompt out of nowhere.
        self.admin = Admin::Refused(None);
        let started = crate::undo::now();
        self.update(|p| {
            p.total_items = steps.len() as u64;
            p.total_bytes = steps.iter().filter(|s| s.to.is_some()).map(|s| s.size).sum();
        });
        let (mut undo, mut errors) = (Vec::new(), Vec::new());
        let (mut sorted, mut left, mut cancelled) = (0usize, 0usize, false);
        for s in &steps {
            if self.checkpoint().is_err() {
                cancelled = true;
                break;
            }
            self.update(|p| p.current = fs::display_name(&s.src));
            // Gone, still being written, or open: not now.
            if !s.unchanged() || crate::rules::in_use(&s.src) {
                left += 1;
                self.update(|p| p.done_items += 1);
                continue;
            }
            let r = match &s.to {
                None => crate::recycle::one_or_kept(&s.src).map(|kept| {
                    undo.push(deleted(s.src.clone(), kept));
                    self.update(|p| p.done_items += 1);
                }),
                Some(dir) => self.organize_move(s, dir, &mut undo),
            };
            match r {
                Ok(()) => sorted += 1,
                Err(e) if e.to_string() == CANCELLED => {
                    cancelled = true;
                    break;
                }
                Err(e) => errors.push(format!("{}: {e}", fs::display_name(&s.src))),
            }
        }
        let files = |n: usize| match (auto, n) {
            (true, 1) => tr!("1 new file").to_owned(),
            (true, n) => trf!("{n} new files"),
            (false, n) => crate::i18n::files(n as u64),
        };
        let mut message = trf!("Sorted {}", files(sorted));
        if cancelled {
            message.push_str(tr!(", then cancelled"));
        }
        if left > 0 {
            message.push_str(&trf!("; {left} in use or changed, left alone"));
        }
        if !errors.is_empty() {
            message.push_str(&trf!("; {} failed: {}", errors.len(), list_errors(&errors)));
        }
        OpResult {
            message,
            is_error: !errors.is_empty(),
            select: None,
            undo: (sorted > 0).then(|| self.can_undo(trf!("sorting of {}", files(sorted)), undo, started, auto)),
            no_trash: Vec::new(),
            auto,
        }
    }

    fn organize_move(&mut self, s: &crate::rules::Step, dir: &Path, undo: &mut Vec<UndoStep>) -> std::io::Result<()> {
        let missing: Vec<PathBuf> = dir.ancestors().take_while(|d| !d.exists()).map(Path::to_path_buf).collect();
        std::fs::create_dir_all(dir)?;
        let name = s.src.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let dst = crate::rules::free_name(dir, &name);
        let r = self.move_one(&s.src, &dst);
        if r.is_err() && s.src.exists() {
            // Another drive, and the copy didn't work out: the name was
            // free, so what is there now is our unfinished copy.
            let _ = std::fs::remove_file(&dst);
        }
        // Outermost first: undo runs backwards.
        undo.extend(missing.into_iter().rev().map(UndoStep::RemoveEmptyDir));
        self.update(|p| p.done_items += 1);
        r?;
        undo.push(UndoStep::MoveBack { now: dst, was: s.src.clone() });
        Ok(())
    }

    /// Copy or move `sources` into `dest_dir`, asking about name clashes.
    /// Returns how many files were skipped that a merged folder has already.
    fn transfer(
        &mut self,
        sources: &[PathBuf],
        dest_dir: &Path,
        mv: bool,
        steps: &mut Vec<UndoStep>,
        select: &mut Option<PathBuf>,
        errors: &mut Vec<String>,
    ) -> usize {
        let mut merged = Merged::default();
        self.bring(sources, dest_dir, mv, &mut merged, steps, select, errors);
        if mv {
            // Folders that are empty now that all they held has moved. Those
            // inside come after the ones around them.
            for d in merged.emptied.iter().rev() {
                let empty = || std::fs::read_dir(d).is_ok_and(|mut rd| rd.next().is_none());
                if !empty() {
                    continue;
                }
                let r = match remove_original(d, true) {
                    Err(e) if elevate::is_denied(&e) => self.elevated(Cmd::Remove(d), e),
                    r => r,
                };
                match r {
                    Ok(()) => steps.push(UndoStep::MakeDir(d.clone())),
                    Err(e) => errors.push(trf!("{}: everything in it was moved, but the empty folder could not be removed: {e}", fs::display_name(d))),
                }
            }
        }
        if merged.top.is_some() {
            *select = merged.top;
        }
        merged.there
    }

    #[allow(clippy::too_many_arguments)]
    fn bring(
        &mut self,
        sources: &[PathBuf],
        dest_dir: &Path,
        mv: bool,
        merged: &mut Merged,
        steps: &mut Vec<UndoStep>,
        select: &mut Option<PathBuf>,
        errors: &mut Vec<String>,
    ) {
        self.update(|p| p.total_items = sources.len() as u64);
        // Names are settled first, questions included; then everything is
        // copied together. Moves within a drive are done on the way.
        let mut batch = Batch::default();
        let mut remembered = Remembered::default();
        // Last one first: what is in a merged folder comes right after it.
        let mut todo: Vec<Bring> = sources.iter().rev().map(|s| Bring { src: s.clone(), into: dest_dir.to_path_buf(), inside: false }).collect();
        while let Some(Bring { src: s, into, inside }) = todo.pop() {
            let (s, into) = (s.as_path(), into.as_path());
            if self.checkpoint().is_err() {
                errors.push(CANCELLED.into());
                return;
            }
            let name = s
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let same_dir = s.parent() == Some(into);
            if mv && same_dir {
                self.update(|p| p.done_items += 1);
                continue; // moving into the same folder does nothing
            }
            if into.starts_with(s) {
                errors.push(trf!("{name}: cannot put a folder inside itself"));
                continue;
            }
            let mut dst = into.join(s.file_name().unwrap_or_default());
            // Another source of the same name is waiting: it goes first, and
            // then this one is a clash like any other.
            if batch.has(&dst) && !self.copy_batch(std::mem::take(&mut batch), dest_dir, mv, steps, select, errors) {
                return;
            }
            let mut replace = false;
            if dst.exists() || std::fs::symlink_metadata(&dst).is_ok() {
                // Copying into the same folder always makes "name - Copy".
                let choice = if same_dir {
                    Some(Choice::KeepBoth)
                } else if inside && can_merge(s, &dst) {
                    Some(Choice::Merge)
                } else {
                    self.ask(s, &dst, &mut remembered)
                };
                match choice {
                    None => {
                        errors.push(CANCELLED.into());
                        return;
                    }
                    Some(Choice::Skip) => {
                        if inside && looks_same(s, &dst) {
                            merged.there += 1;
                        }
                        self.update(|p| p.done_items += 1);
                        continue;
                    }
                    Some(Choice::KeepBoth) => {
                        dst = fs::unique_dest(into, &name);
                        if batch.has(&dst) {
                            if !self.copy_batch(std::mem::take(&mut batch), dest_dir, mv, steps, select, errors) {
                                return;
                            }
                            dst = fs::unique_dest(into, &name);
                        }
                    }
                    Some(Choice::Replace) => replace = true,
                    Some(Choice::Merge) => {
                        if !inside {
                            merged.top = Some(dst.clone());
                        }
                        let (mut inner, mut failed) = (Vec::new(), None);
                        match std::fs::read_dir(s) {
                            Ok(rd) => rd.for_each(|e| match e {
                                Ok(e) => inner.push(e.path()),
                                Err(e) => failed = Some(e),
                            }),
                            Err(e) => failed = Some(e),
                        }
                        if let Some(e) = failed {
                            errors.push(format!("{name}: {e}"));
                        }
                        inner.sort();
                        self.update(|p| {
                            p.total_items += inner.len() as u64;
                            p.done_items += 1;
                        });
                        merged.emptied.push(s.to_path_buf());
                        todo.extend(inner.into_iter().rev().map(|src| Bring { src, into: dst.clone(), inside: true }));
                        continue;
                    }
                }
            }
            // What replaces something arrives under another name, so the old
            // item stays until the new one is all there.
            let target = if replace { work_name(into) } else { dst.clone() };
            let item = Pending { src: s.to_path_buf(), dst, target, replace };
            if !mv {
                batch.add(item);
                continue;
            }
            match self.rename_item(s, &item.target) {
                Ok(true) => {
                    self.update(|p| p.done_items += 1);
                    if self.put_in_place(&item, steps, errors) {
                        steps.push(UndoStep::MoveBack { now: item.dst.clone(), was: s.to_path_buf() });
                        *select = Some(item.dst);
                    } else if let Err(e) = self.rename_item(&item.target, s) {
                        errors.push(trf!("{name}: it is now called {}: {e}", item.target.display()));
                    }
                }
                Ok(false) => batch.add(item),
                Err(e) => errors.push(format!("{name}: {e}")),
            }
        }
        self.copy_batch(batch, dest_dir, mv, steps, select, errors);
    }

    /// Copy each item to a folder of its own. What is there already is asked
    /// about, and an answer for all counts for the whole job.
    fn copy_across(&mut self, items: &[(PathBuf, PathBuf)], to: &Path, steps: &mut Vec<UndoStep>, errors: &mut Vec<String>) {
        self.update(|p| p.total_items = items.len() as u64);
        let mut batch = Batch::default();
        let mut remembered = Remembered::default();
        for (src, dir) in items {
            if self.checkpoint().is_err() {
                errors.push(CANCELLED.into());
                return;
            }
            let Some(name) = src.file_name() else { continue };
            let mut dst = dir.join(name);
            let mut replace = false;
            if src.is_dir() && dst.is_dir() {
                // Made since the folders were compared. What is in it may
                // not be lost, and only comparing again tells what it lacks.
                errors.push(trf!("{}: this folder exists on the other side now. Compare again", fs::display_name(src)));
                continue;
            }
            if std::fs::symlink_metadata(&dst).is_ok() {
                match self.ask(src, &dst, &mut remembered) {
                    None => {
                        errors.push(CANCELLED.into());
                        return;
                    }
                    Some(Choice::Skip | Choice::Merge) => {
                        self.update(|p| p.done_items += 1);
                        continue;
                    }
                    Some(Choice::KeepBoth) => dst = fs::unique_dest(dir, &name.to_string_lossy()),
                    Some(Choice::Replace) => replace = true,
                }
            }
            // A free name may be that of an item which is still to come.
            if batch.has(&dst) {
                errors.push(trf!("{}: another item of that name is copied too", fs::display_name(src)));
                continue;
            }
            let target = if replace { work_name(dir) } else { dst.clone() };
            batch.add(Pending { src: src.clone(), dst, target, replace });
        }
        self.copy_batch(batch, to, false, steps, &mut None, errors);
    }

    /// Nothing is ever written over, and what is replaced has to be in a bin
    /// first: these small files can be hours of work.
    fn reunite(&mut self, i: &Beside, steps: &mut Vec<UndoStep>) -> std::io::Result<()> {
        i.from.symlink_metadata()?;
        let taken = |p: &Path| match p.symlink_metadata() {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        };
        if taken(&i.to)? {
            // One with nothing of its own makes room, others only if the user said so.
            if !i.over && crate::sidecars::there(&i.from, &i.to)? != crate::sidecars::There::Less {
                return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, tr!("other edits are already next to the photo")));
            }
            let mut now = None;
            self.guarded(Cmd::Trash(&i.to), || crate::recycle::one_or_kept(&i.to).map(|k| now = k))?;
            steps.push(deleted(i.to.clone(), now));
            if taken(&i.to)? {
                return Err(std::io::ErrorKind::AlreadyExists.into());
            }
        }
        if self.rename_item(&i.from, &i.to)? {
            steps.push(UndoStep::MoveBack { now: i.to.clone(), was: i.from.clone() });
            if let Err(e) = crate::sidecars::date_now(&i.to) {
                crate::crash::log(&format!("date of {}: {e}", i.to.display()));
            }
            // darktable's masks for these edits.
            let [from, to] = [&i.from, &i.to].map(|p| p.with_extension("dtdata"));
            if taken(&from)? && !taken(&to)? && self.rename_item(&from, &to)? {
                steps.push(UndoStep::MoveBack { now: to, was: from });
            }
            return Ok(());
        }
        // On another drive: a copy there, and the first one stays where it is.
        crate::sidecars::copy_new(&i.from, &i.to)?;
        steps.push(UndoStep::Remove(i.to.clone()));
        Ok(())
    }

    /// Move by renaming. Ok(false): not possible, it is on another drive.
    fn rename_item(&mut self, src: &Path, dst: &Path) -> std::io::Result<bool> {
        self.update(|p| p.current = fs::display_name(src));
        match self.guarded(Cmd::Rename(src, dst), || fs::rename_new(src, dst)) {
            Ok(()) => Ok(true),
            // Refused, even as administrator, held open by a program, or
            // something else has just taken the name.
            Err(e) if matches!(e.kind(), std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ResourceBusy) => Err(e),
            Err(_) => Ok(false),
        }
    }

    /// An item that replaces another has arrived: the old one goes to the
    /// Recycle Bin and the new one takes its name.
    fn put_in_place(&mut self, item: &Pending, steps: &mut Vec<UndoStep>, errors: &mut Vec<String>) -> bool {
        if !item.replace {
            return true;
        }
        let dst = &item.dst;
        let name = fs::display_name(dst);
        if is_own_exe(dst) {
            // This very CircleBack is running from it, so Windows won't
            // delete it; it can be renamed though. Set it aside and remove it
            // later (at the next start, or when Windows restarts if that
            // needs administrator).
            let aside = elevate::aside_name(dst);
            if let Err(e) = self.guarded(Cmd::Rename(dst, &aside), || std::fs::rename(dst, &aside)) {
                errors.push(trf!("{name}: could not replace the running CircleBack: {e}"));
                return false;
            }
            if let Admin::Granted(h) = &mut self.admin {
                let _ = h.call(Cmd::DeleteAtReboot(&aside));
            }
            steps.push(UndoStep::MoveBack { now: aside, was: dst.clone() });
            self.replaced_running = true;
        } else {
            let mut now = None;
            let mut r = self.guarded(Cmd::Trash(dst), || crate::recycle::one_or_kept(dst).map(|k| now = k));
            let mut kept = true;
            // No bin of any kind on this drive. The new one is all there, and
            // the user said Replace.
            if cfg!(windows) && r.as_ref().is_err_and(crate::recycle::can_only_delete) {
                kept = false;
                r = self.guarded(Cmd::Remove(dst), || remove_any(dst));
            }
            if let Err(e) = r {
                errors.push(trf!("{name}: could not replace: {e}"));
                return false;
            }
            if kept {
                steps.push(deleted(dst.clone(), now));
            }
        }
        let r = self.guarded(Cmd::Rename(&item.target, dst), || std::fs::rename(&item.target, dst));
        if let Err(e) = r {
            errors.push(trf!("{name}: could not replace: {e}"));
            return false;
        }
        true
    }

    /// Move one item to a free name, across drives if need be. The caller
    /// has counted it in the progress, and counts it as done.
    fn move_one(&mut self, src: &Path, dst: &Path) -> std::io::Result<()> {
        if self.rename_item(src, dst)? {
            if let Ok(m) = std::fs::symlink_metadata(dst).map(|m| if m.is_file() { m.len() } else { 0 }) {
                self.update(|p| p.done_bytes += m);
            }
            return Ok(());
        }
        let items = self.ctrl.progress.lock().map_or(0, |p| p.done_items);
        let mut batch = Batch { counted: true, ..Batch::default() };
        batch.add(Pending { src: src.into(), dst: dst.into(), target: dst.into(), replace: false });
        let mut errors = Vec::new();
        self.copy_batch(batch, dst.parent().unwrap_or(dst), true, &mut Vec::new(), &mut None, &mut errors);
        self.update(|p| p.done_items = items);
        if errors.is_empty() { Ok(()) } else { Err(std::io::Error::other(errors.join("; "))) }
    }

    /// Copy everything in `batch`, several files at once where the disks
    /// allow it. For a move, each original is removed once all of it has
    /// arrived. False when cancelled.
    fn copy_batch(
        &mut self,
        batch: Batch,
        dest_dir: &Path,
        mv: bool,
        steps: &mut Vec<UndoStep>,
        select: &mut Option<PathBuf>,
        errors: &mut Vec<String>,
    ) -> bool {
        if batch.items.is_empty() {
            return true;
        }
        let report = self.report();
        // Before originals go, their copies are read back and compared.
        let check = mv && copy::CHECK_MOVES.load(Ordering::Relaxed);
        // What there is to do, for the progress bar too.
        self.update(|p| p.scanning = true);
        let mut parts: Vec<Part> = Vec::with_capacity(batch.items.len());
        for item in batch.items {
            match copy::plan(&item.src, &item.target, &|| report.checkpoint()) {
                Ok(tree) => parts.push(Part { item, tree, made: false, failed: Vec::new() }),
                Err(_) => {
                    self.update(|p| p.scanning = false);
                    errors.push(CANCELLED.into());
                    return false;
                }
            }
        }
        self.update(|p| {
            p.scanning = false;
            for part in &parts {
                if !batch.counted {
                    p.total_items += part.tree.items().saturating_sub(1);
                    p.total_bytes += part.tree.bytes();
                }
                if check {
                    p.total_bytes += part.tree.bytes();
                }
            }
        });

        // Folders first. What belongs in one that can't be made is left out.
        let mut missing: std::collections::HashSet<PathBuf> = Default::default();
        'dirs: for part in &mut parts {
            part.failed.append(&mut part.tree.problems);
            for d in &part.tree.dirs {
                if self.checkpoint().is_err() {
                    break 'dirs;
                }
                if d.dst.parent().is_some_and(|p| missing.contains(p)) {
                    missing.insert(d.dst.clone());
                    continue;
                }
                match self.guarded(Cmd::MakeDir(&d.dst), || std::fs::create_dir(&d.dst)) {
                    Ok(()) => part.made = true,
                    Err(e) => {
                        missing.insert(d.dst.clone());
                        part.failed.push((d.src.clone(), e));
                    }
                }
                self.update(|p| p.done_items += 1);
            }
        }

        // Then the files.
        let all: Vec<(usize, &copy::File)> = parts
            .iter()
            .enumerate()
            .flat_map(|(i, p)| p.tree.files.iter().map(move |f| (i, f)))
            .filter(|(_, f)| !f.dst.parent().is_some_and(|p| missing.contains(p)))
            .collect();
        let mut done = vec![false; all.len()];
        let mut failed: Vec<(usize, std::io::Error)> = Vec::new();
        let mut todo = Vec::with_capacity(all.len());
        for i in copy::order(&all.iter().map(|(_, f)| (f.size, f.dst.as_path())).collect::<Vec<_>>()) {
            match test_refusal(&Cmd::Copy(&all[i].1.src, &all[i].1.dst)) {
                Some(e) => failed.push((i, e)),
                None => todo.push(i),
            }
        }
        let route = copy::route(parts.iter().map(|p| p.item.src.as_path()), dest_dir);
        let threads = route.threads.min(todo.len());
        let huge = todo.iter().filter(|&&i| all[i].1.size >= copy::HUGE).count();
        if route.in_order() && todo.len() > 1 {
            copy::by_position(&mut todo, |i| all[i].1.src.as_path());
        }
        let full = AtomicBool::new(false);
        let next = AtomicUsize::new(0);
        let results: Mutex<Vec<(usize, std::io::Result<()>)>> = Mutex::new(Vec::with_capacity(todo.len()));
        let work = || {
            while !full.load(Ordering::Relaxed) && report.checkpoint().is_ok() {
                let Some(&i) = todo.get(next.fetch_add(1, Ordering::Relaxed)) else { return };
                let r = report.copy_file(&route, huge, all[i].1, &full);
                if let Err(e) = &r {
                    if e.kind() == std::io::ErrorKind::StorageFull {
                        full.store(true, Ordering::Relaxed);
                    } else if full.load(Ordering::Relaxed) || report.cancelled() {
                        return; // stopped halfway, not a failure of its own
                    }
                }
                results.lock().unwrap_or_else(|e| e.into_inner()).push((i, r));
            }
        };
        std::thread::scope(|s| {
            for _ in 1..threads {
                // Without another thread, those there are do the work.
                let _ = std::thread::Builder::new().name("file-copy".into()).spawn_scoped(s, &work);
            }
            work();
        });
        for (i, r) in results.into_inner().unwrap_or_else(|e| e.into_inner()) {
            match r {
                Ok(()) => done[i] = true,
                Err(e) => failed.push((i, e)),
            }
        }
        let full = full.into_inner();

        // Files that were refused: as administrator, one by one.
        failed.sort_by_key(|f| f.0);
        let mut troubles: Vec<(usize, PathBuf, std::io::Error)> = Vec::new();
        for (i, e) in failed {
            let (part, f) = (all[i].0, all[i].1);
            let refused = elevate::is_denied(&e) || is_sharing(&e);
            let r = if !refused || full || self.checkpoint().is_err() || matches!(self.admin, Admin::Refused(_)) {
                Err(e)
            } else if let Err(e) = std::fs::File::open(&f.src) {
                Err(explain_in_use(&f.src, e))
            } else {
                self.elevated(Cmd::Copy(&f.src, &f.dst), e)
            };
            match r {
                Ok(()) => done[i] = true,
                Err(e) => troubles.push((part, f.src.clone(), e)),
            }
        }
        let mut complete = vec![true; parts.len()];
        let mut arrived = vec![false; parts.len()];
        for (i, (part, _)) in all.iter().enumerate() {
            complete[*part] &= done[i];
            arrived[*part] |= done[i];
        }
        if check {
            let sizes: u64 = all.iter().zip(&done).filter(|((part, _), _)| !complete[*part]).map(|((_, f), _)| f.size).sum();
            self.update(|p| p.done_bytes += sizes);
            // In the order they were copied, which is how they lie on the disk.
            let mut in_turn = todo.clone();
            let copied: std::collections::HashSet<usize> = todo.iter().copied().collect();
            in_turn.extend((0..all.len()).filter(|i| !copied.contains(i)));
            let pairs: Vec<(usize, &copy::File)> = in_turn.iter().map(|&i| all[i]).filter(|(part, _)| complete[*part]).collect();
            for (part, f, e) in self.compare(&pairs, threads, dest_dir, &mut complete) {
                troubles.push((part, f.src.clone(), e));
            }
        }
        drop(all);
        for (part, src, e) in troubles {
            parts[part].failed.push((src, e));
        }

        // Links and folder dates last, and each item is settled.
        let cancelled = self.cancelled();
        for (k, mut part) in parts.into_iter().enumerate() {
            part.made |= arrived[k];
            if !cancelled && !full {
                for l in &part.tree.links {
                    let Some(dst) = l.dst.as_ref().filter(|d| !d.parent().is_some_and(|p| missing.contains(p))) else { continue };
                    match copy::copy_link(&l.src, dst) {
                        Ok(()) => part.made = true,
                        Err(e) => part.failed.push((l.src.clone(), e)),
                    }
                    self.update(|p| p.done_items += 1);
                }
                for d in part.tree.dirs.iter().rev().filter(|d| !missing.contains(&d.dst)) {
                    copy::finish_dir(&d.src, &d.dst);
                }
            }
            let ok = part.failed.is_empty() && complete[k] && (part.made || !(cancelled || full));
            let Part { item, tree, made, failed } = part;
            let name = fs::display_name(&item.src);
            if !ok {
                if let Some((p, e)) = failed.first() {
                    let what = if *p == item.src {
                        format!("{name}: {e}")
                    } else {
                        trf!("{name}: {} not copied: {}: {e}", count(failed.len()), fs::display_name(p))
                    };
                    errors.push(what);
                }
                if !made {
                    continue;
                }
                // Half of an item is of no use when the job stopped, and
                // can't replace a whole one.
                if cancelled || full || item.replace {
                    let _ = self.guarded(Cmd::Remove(&item.target), || remove_any(&item.target));
                } else {
                    steps.push(UndoStep::Remove(item.dst.clone()));
                    *select = Some(item.dst);
                }
                continue;
            }
            if !self.put_in_place(&item, steps, errors) {
                let _ = self.guarded(Cmd::Remove(&item.target), || remove_any(&item.target));
                continue;
            }
            if !mv {
                steps.push(UndoStep::Remove(item.dst.clone()));
            } else {
                match self.remove_originals(&tree) {
                    Ok(()) => steps.push(UndoStep::MoveBack { now: item.dst.clone(), was: item.src }),
                    Err(e) => errors.push(trf!("{name}: copied, but the original could not be removed: {e}")),
                }
            }
            *select = Some(item.dst);
        }
        if full {
            errors.push(trf!("there is not enough space in {}", fs::display_name(dest_dir)));
        }
        if cancelled {
            errors.push(CANCELLED.into());
        }
        !cancelled && !full
    }

    /// Compare copies with their originals, before these are removed. An item
    /// is no longer `complete` when one of its files differs, can't be read,
    /// or wasn't compared because the job was cancelled.
    fn compare<'f>(
        &mut self,
        files: &[(usize, &'f copy::File)],
        threads: usize,
        dest_dir: &Path,
        complete: &mut [bool],
    ) -> Vec<(usize, &'f copy::File, std::io::Error)> {
        if files.is_empty() {
            return Vec::new();
        }
        let report = self.report();
        self.update(|p| {
            p.checking = true;
            p.current = tr!("Writing everything to the drive").into();
        });
        copy::settle(dest_dir);
        let next = AtomicUsize::new(0);
        let results: Mutex<Vec<(usize, std::io::Result<copy::Alike>)>> = Mutex::new(Vec::with_capacity(files.len()));
        let work = || {
            while report.checkpoint().is_ok() {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some((_, f)) = files.get(i) else { return };
                let r = report.compare_file(f);
                if r.is_err() && report.cancelled() {
                    return;
                }
                results.lock().unwrap_or_else(|e| e.into_inner()).push((i, r));
            }
        };
        std::thread::scope(|s| {
            for _ in 1..threads.clamp(1, files.len()) {
                let _ = std::thread::Builder::new().name("file-check".into()).spawn_scoped(s, &work);
            }
            work();
        });
        let mut good = vec![false; files.len()];
        let mut bad = Vec::new();
        for (i, r) in results.into_inner().unwrap_or_else(|e| e.into_inner()) {
            let (part, f) = files[i];
            let why = match r {
                Ok(copy::Alike::Yes) => {
                    good[i] = true;
                    continue;
                }
                // The original changed since: both stay, which is said when
                // it would be removed.
                Ok(copy::Alike::No) if !is_unchanged(f) => {
                    good[i] = true;
                    continue;
                }
                Ok(copy::Alike::No) => {
                    // Ours, and damaged. The original is all there.
                    let _ = self.guarded(Cmd::Remove(&f.dst), || std::fs::remove_file(&f.dst));
                    std::io::Error::other(tr!("the copy differs from the original, so the original was kept"))
                }
                Err(e) => std::io::Error::new(e.kind(), trf!("the copy could not be checked, so the original was kept: {e}")),
            };
            bad.push((part, f, why));
        }
        // Everything has to be on the disk itself before the first one goes.
        if bad.is_empty()
            && !report.cancelled()
            && let Err(e) = copy::confirm(files.iter().map(|(_, f)| f.dst.as_path()))
        {
            good.fill(false);
            bad.push((files[0].0, files[0].1, std::io::Error::new(e.kind(), trf!("the copy could not be checked, so the original was kept: {e}"))));
        }
        for ((part, _), ok) in files.iter().zip(good) {
            complete[*part] &= ok;
        }
        self.update(|p| p.checking = false);
        bad
    }

    /// Remove what was copied from `tree`, and nothing else: files that came
    /// or changed since then stay. Returns the first thing that went wrong.
    fn remove_originals(&mut self, tree: &copy::Tree) -> std::io::Result<()> {
        let mut first = Ok(());
        let mut note = |p: &Path, r: std::io::Result<()>| {
            if let (Err(e), true) = (r, first.is_ok()) {
                first = Err(std::io::Error::new(e.kind(), format!("{}: {e}", fs::display_name(p))));
            }
        };
        for f in tree.files.iter().filter(|f| !f.linked) {
            let r = if is_unchanged(f) {
                self.guarded(Cmd::Remove(&f.src), || remove_original(&f.src, false))
            } else {
                Err(std::io::Error::other(tr!("it changed during the move, so it was kept")))
            };
            note(&f.src, r);
        }
        for l in &tree.links {
            note(&l.src, copy::remove_link(&l.src));
        }
        for d in tree.dirs.iter().rev().filter(|d| !d.linked) {
            let r = remove_original(&d.src, true);
            let empty = || std::fs::read_dir(&d.src).is_ok_and(|mut rd| rd.next().is_none());
            let r = match r {
                Err(e) if elevate::is_denied(&e) && empty() => self.elevated(Cmd::Remove(&d.src), e),
                r => r,
            };
            note(&d.src, r);
        }
        first
    }
}

/// The original is as it was when the job started.
fn is_unchanged(f: &copy::File) -> bool {
    let meta = if f.linked { std::fs::metadata(&f.src) } else { std::fs::symlink_metadata(&f.src) };
    meta.is_ok_and(|m| m.len() == f.size && m.modified().ok() == f.modified)
}

/// What became of the folders that were merged in a job.
#[derive(Default)]
struct Merged {
    /// The last one the user asked to merge: the existing folder.
    top: Option<PathBuf>,
    /// The folders that were brought, each before those inside it.
    emptied: Vec<PathBuf>,
    /// Files the user skipped that are at the destination already.
    there: usize,
}

/// One thing the user copies or moves, with its name settled.
struct Pending {
    src: PathBuf,
    dst: PathBuf,
    /// Where it is written: `dst`, or a work name when it replaces something.
    target: PathBuf,
    replace: bool,
}

#[derive(Default)]
struct Batch {
    items: Vec<Pending>,
    names: std::collections::HashSet<String>,
    /// The progress knows of these already.
    counted: bool,
}

impl Batch {
    fn key(p: &Path) -> String {
        p.to_string_lossy().to_lowercase()
    }
    fn has(&self, dst: &Path) -> bool {
        self.names.contains(&Self::key(dst))
    }
    fn add(&mut self, item: Pending) {
        self.names.insert(Self::key(&item.dst));
        self.items.push(item);
    }
}

/// A `Pending` on its way.
struct Part {
    item: Pending,
    tree: copy::Tree,
    /// Something of it is at the target, put there by this job.
    made: bool,
    failed: Vec<(PathBuf, std::io::Error)>,
}

/// A name in `dir` for something that isn't complete yet.
fn work_name(dir: &Path) -> PathBuf {
    loop {
        let p = dir.join(format!(".cb-copy-{}-{}.part", std::process::id(), serial()));
        if std::fs::symlink_metadata(&p).is_err() {
            return p;
        }
    }
}

/// Remove a file or an empty folder, also when it is marked read-only
/// (which stops Windows, but not a move in File Explorer).
fn remove_original(p: &Path, dir: bool) -> std::io::Result<()> {
    let remove = || if dir { std::fs::remove_dir(p) } else { std::fs::remove_file(p) };
    let r = remove();
    #[cfg(windows)]
    if let Err(e) = &r
        && elevate::is_denied(e)
        && let Ok(m) = std::fs::symlink_metadata(p)
        && m.permissions().readonly()
    {
        let old = m.permissions();
        let mut open = m.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        open.set_readonly(false);
        if std::fs::set_permissions(p, open).is_ok() {
            let again = remove();
            if again.is_err() {
                let _ = std::fs::set_permissions(p, old);
            }
            return again;
        }
    }
    r
}

/// The errors of a job in one line, the first few of many.
/// "Access denied: a.txt, b.txt and 9 more; ..."
fn by_reason(failed: &[(String, std::io::Error)]) -> String {
    const NAMES: usize = 3;
    let mut groups: Vec<(String, Vec<&str>)> = Vec::new();
    for (name, e) in failed {
        let why = match e.kind() {
            std::io::ErrorKind::NotFound => tr!("no longer there").to_owned(),
            _ => e.to_string(),
        };
        match groups.iter_mut().find(|g| g.0 == why) {
            Some(g) => g.1.push(name),
            None => groups.push((why, vec![name])),
        }
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.1.len()));
    let all: Vec<String> = groups
        .iter()
        .map(|(why, names)| {
            let mut s = format!("{} ({why}): {}", count(names.len()), names[..names.len().min(NAMES)].join(", "));
            if names.len() > NAMES {
                s.push_str(", …");
            }
            s
        })
        .collect();
    list_errors(&all)
}

fn list_errors(errors: &[String]) -> String {
    const MOST: usize = 5;
    let mut s = errors[..errors.len().min(MOST)].join("; ").replace(CANCELLED, tr!("cancelled"));
    if errors.len() > MOST {
        s.push_str(&trf!("; and {} more", errors.len() - MOST));
    }
    s
}

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn count(n: usize) -> String {
    crate::i18n::items(n)
}

/// How to bring back what was at `p`: `kept` is its place in CircleBack's own
/// bin, None if it is in the Recycle Bin.
fn deleted(p: PathBuf, kept: Option<PathBuf>) -> UndoStep {
    match kept {
        Some(now) => UndoStep::FromBin { now, was: p },
        None => UndoStep::Restore(p),
    }
}

pub fn remove_any(p: &Path) -> std::io::Result<()> {
    let m = std::fs::symlink_metadata(p)?;
    if m.file_type().is_symlink() {
        copy::remove_link(p)
    } else if m.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    }
}

/// Renames that may swap names: those in each other's way first get a temporary
/// name. All or nothing, as a photo and its edits must not end up with
/// different names.
fn rename_many(pairs: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let low = |p: &Path| p.to_string_lossy().to_lowercase();
    let sources: std::collections::HashSet<String> = pairs.iter().map(|p| low(&p.0)).collect();
    let taken = |to: &Path| trf!("{} already exists", to.display());
    let pairs: Vec<_> = pairs.iter().filter(|(from, to)| from != to).collect();
    if let Some((_, to)) = pairs.iter().find(|(_, to)| !sources.contains(&low(to)) && !is_free(to)) {
        return Err(taken(to));
    }
    let stamp = format!("{}-{}", std::process::id(), serial());
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut go = || -> Result<(), String> {
        let mut step = |from: &Path, to: &Path| {
            fs::rename_new(from, to).map_err(|e| format!("{}: {e}", from.display()))?;
            done.push((from.to_path_buf(), to.to_path_buf()));
            Ok::<_, String>(())
        };
        let mut from_now = Vec::new();
        for (k, (from, to)) in pairs.iter().enumerate() {
            let aside = sources.contains(&low(to)).then(|| from.with_file_name(format!(".cb-rename-{stamp}-{k}")));
            if let Some(aside) = &aside {
                step(from, aside)?;
            }
            from_now.push(aside.unwrap_or_else(|| from.clone()));
        }
        // Those without a temporary name make room for the others.
        let (aside, direct): (Vec<_>, Vec<_>) = from_now.iter().zip(&pairs).partition(|(now, (from, _))| *now != from);
        for (now, (_, to)) in direct.into_iter().chain(aside) {
            if !is_free(to) {
                return Err(taken(to));
            }
            step(now, to)?;
        }
        Ok(())
    };
    let Err(e) = go() else { return Ok(()) };
    let mut errors = vec![e];
    for (was, now) in done.iter().rev() {
        if let Err(e) = fs::rename_new(now, was) {
            errors.push(format!("{}: {e}", now.display()));
        }
    }
    Err(errors.join("; "))
}

impl Worker<'_> {
    /// Reverse an operation, last step first. It can be weeks old: only what
    /// is still as the operation left it is touched, and nothing is put in
    /// the place of something else. Returns how much was done, and what was
    /// left alone.
    fn undo(&mut self, u: &UndoEntry) -> (usize, Vec<(String, std::io::Error)>) {
        use std::io::{Error, ErrorKind};
        let tick = |w: &Self, p: &Path| {
            w.update(|x| {
                x.current = fs::display_name(p);
                x.done_items += 1;
            })
        };
        let changed = || Error::other(tr!("changed since then, so it was left alone"));
        let taken = || Error::new(ErrorKind::AlreadyExists, tr!("something else has that name now"));
        let mut done = 0;
        let mut stayed: Vec<(String, Error)> = Vec::new();

        // First find out what can be done at all.
        self.update(|p| p.scanning = true);
        let mut in_trash = find_in_trash(u);
        // Places that stay as they are, already mentioned in `stayed`.
        let mut held: HashSet<&Path> = HashSet::new();
        // What can't come back to its place.
        let mut lost: HashSet<&Path> = HashSet::new();
        let mut go = vec![false; u.steps.len()];
        for (k, s) in u.steps.iter().enumerate().rev() {
            let r = match s {
                UndoStep::Restore(p) => match in_trash.as_ref() {
                    Ok(found) if found.contains_key(p) => Ok(true),
                    Ok(_) => Err(Error::other(trf!("not in the {TRASH_NAME} any more"))),
                    Err(e) => Err(Error::other(e.clone())),
                },
                UndoStep::FromBin { .. } => match u.untouched(k) {
                    Err(e) if e.kind() == ErrorKind::NotFound => Err(Error::other(tr!("it is no longer in the bin"))),
                    r => r,
                },
                _ => u.untouched(k),
            };
            match (s, r) {
                (_, Ok(true)) => go[k] = true,
                // Gone already, which is just as well.
                (UndoStep::Remove(_), Err(e)) if e.kind() == ErrorKind::NotFound => {}
                (UndoStep::Remove(p), r) => {
                    held.insert(p);
                    stayed.push((fs::display_name(p), r.err().unwrap_or_else(changed)));
                }
                (_, r) => {
                    let p = s.back_to().unwrap_or(Path::new(""));
                    lost.insert(p);
                    if let (UndoStep::MoveBack { now, .. }, Ok(_)) = (s, &r) {
                        held.insert(now);
                    }
                    stayed.push((fs::display_name(p), r.err().unwrap_or_else(changed)));
                }
            }
        }
        self.update(|p| p.scanning = false);

        // What replaced something goes only if that can come back.
        for (k, s) in u.steps.iter().enumerate().rev() {
            let UndoStep::Remove(p) = s else { continue };
            if !go[k] {
                continue;
            }
            tick(self, p);
            if lost.contains(p.as_path()) {
                held.insert(p);
                continue;
            }
            if p.symlink_metadata().is_err() {
                continue;
            }
            match self.guarded(Cmd::Trash(p), || crate::recycle::one_or_kept(p).map(drop)) {
                Ok(()) => done += 1,
                // An empty folder needs no Recycle Bin.
                Err(_) if std::fs::remove_dir(p).is_ok() => done += 1,
                Err(e) => {
                    held.insert(p);
                    stayed.push((fs::display_name(p), e));
                }
            }
        }

        // Names can have been swapped, so a place counts as free if what is
        // there is about to leave. What can't leave keeps its place, too.
        let mut moves: Vec<(PathBuf, PathBuf)> = u
            .steps
            .iter()
            .zip(&go)
            .rev()
            .filter_map(|(s, go)| match s {
                UndoStep::MoveBack { now, was } if *go => Some((now.clone(), was.clone())),
                _ => None,
            })
            .collect();
        // Folders that a merge left empty, and that are needed again. Parents first.
        if !moves.is_empty() {
            for s in u.steps.iter().rev() {
                if let UndoStep::MakeDir(p) = s
                    && !p.is_dir()
                    && let Err(e) = self.guarded(Cmd::MakeDir(p), || std::fs::create_dir(p))
                {
                    stayed.push((fs::display_name(p), e));
                }
            }
        }
        // A photo and its edits (XMP) go back together or not at all, as the
        // edits find it by its name. Those that came since go along.
        let shots = crate::renames::Shots::new(u.steps.iter().filter_map(|s| match s { UndoStep::MoveBack { now, .. } => Some(now.as_path()), _ => None }));
        let mut blocked: HashSet<(PathBuf, String)> = held.iter().filter_map(|p| shots.of(p)).collect();
        for r in crate::renames::along_back(&moves) {
            match r {
                Ok(m) => moves.push(m),
                Err((now, why)) => {
                    blocked.extend(shots.of(&now));
                    stayed.push((fs::display_name(&now), Error::other(why)));
                    moves.retain(|m| m.0 != now);
                }
            }
        }
        loop {
            let leaving: HashSet<PathBuf> = moves.iter().map(|m| m.0.clone()).collect();
            let before = moves.len();
            moves.retain(|(now, was)| {
                let shot = shots.of(now);
                if shot.as_ref().is_some_and(|s| blocked.contains(s)) {
                    stayed.push((fs::display_name(was), Error::other(tr!("it stays with its photo or edits, which can't go back"))));
                    return false;
                }
                let free = leaving.contains(was) || same_item(now, was) || is_free(was);
                if !free {
                    blocked.extend(shot);
                    stayed.push((fs::display_name(was), taken()));
                }
                free
            });
            if moves.len() == before {
                let swapped = moves.iter().any(|(now, was)| now != was && leaving.contains(was));
                if swapped && rename_many(&moves).is_ok() {
                    done += moves.len();
                    moves.iter().for_each(|m| tick(self, &m.1));
                    moves.clear();
                }
                break;
            }
        }
        let mut together: Vec<(Option<(PathBuf, String)>, Vec<(PathBuf, PathBuf)>)> = Vec::new();
        let mut at: HashMap<(PathBuf, String), usize> = HashMap::new();
        for m in moves {
            let shot = shots.of(&m.0);
            match shot.as_ref().and_then(|s| at.get(s)) {
                Some(&k) => together[k].1.push(m),
                None => {
                    if let Some(s) = &shot {
                        at.insert(s.clone(), together.len());
                    }
                    together.push((shot, vec![m]));
                }
            }
        }
        for (_, group) in &together {
            for (k, (now, was)) in group.iter().enumerate() {
                tick(self, was);
                let r = if same_item(now, was) {
                    self.guarded(Cmd::Rename(now, was), || std::fs::rename(now, was))
                } else if !is_free(was) {
                    Err(taken())
                } else {
                    // The folder it was in may be gone by now.
                    if let Some(d) = was.parent() {
                        let _ = std::fs::create_dir_all(d);
                    }
                    self.move_one(now, was)
                };
                match r {
                    Ok(()) => done += 1,
                    Err(e) => {
                        stayed.push((fs::display_name(was), e));
                        for (now, was) in group[..k].iter().rev() {
                            done -= 1;
                            if let Err(e) = self.move_one(was, now) {
                                stayed.push((fs::display_name(was), e));
                            }
                        }
                        break;
                    }
                }
            }
        }

        for (k, s) in u.steps.iter().enumerate().rev() {
            let UndoStep::FromBin { now, was } = s else { continue };
            if !go[k] || held.contains(was.as_path()) {
                continue;
            }
            tick(self, was);
            match if is_free(was) { crate::drivebin::take_out(now, was) } else { Err(taken()) } {
                Ok(()) => done += 1,
                Err(e) => stayed.push((fs::display_name(was), explain_in_use(now, e))),
            }
        }

        if let Ok(found) = &mut in_trash {
            let mut back = Vec::new();
            for (k, s) in u.steps.iter().enumerate().rev() {
                let UndoStep::Restore(p) = s else { continue };
                if !go[k] || held.contains(p.as_path()) {
                    continue;
                }
                // Not twice, if the operation put it there twice.
                let Some(item) = found.remove(p) else { continue };
                tick(self, p);
                if !is_free(p) {
                    stayed.push((fs::display_name(p), taken()));
                    continue;
                }
                if let Some(d) = p.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                back.push((p, item));
            }
            let r = restore(back.iter().map(|b| b.1.clone()).collect());
            for (p, _) in back {
                match &r {
                    Err(e) if is_free(p) => stayed.push((fs::display_name(p), Error::other(e.clone()))),
                    _ => done += 1,
                }
            }
        }

        for s in u.steps.iter().rev() {
            if let UndoStep::RemoveEmptyDir(d) = s
                && d.symlink_metadata().is_ok_and(|m| m.is_dir())
            {
                // Fails when there is something in it, as it should.
                let _ = std::fs::remove_dir(d);
            }
        }
        (done, stayed)
    }
}

/// Never replaces anything; `b` can be another spelling of `a`.
fn rename_or_respell(a: &Path, b: &Path) -> std::io::Result<()> {
    if same_item(a, b) { std::fs::rename(a, b) } else { fs::rename_new(a, b) }
}

/// Nothing is at `p`, not even a link that leads nowhere.
fn is_free(p: &Path) -> bool {
    p.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// Whether both names are of the same item, spelled in other letter case.
fn same_item(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if !same_ignoring_case(a, b) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // On most Linux drives "a" and "A" are two files.
        matches!((a.symlink_metadata(), b.symlink_metadata()), (Ok(x), Ok(y)) if (x.dev(), x.ino()) == (y.dev(), y.ino()) && (x.nlink() == 1 || x.is_dir()))
    }
    #[cfg(not(unix))]
    true
}

/// Whether two paths name the same place, even when one is spelled
/// differently (Windows short 8.3 names such as RUNNER~1, letter case).
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
fn same_place(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let name_eq = match (a.file_name(), b.file_name()) {
        (Some(x), Some(y)) if cfg!(windows) => x.to_string_lossy().to_lowercase() == y.to_string_lossy().to_lowercase(),
        (Some(x), Some(y)) => x == y,
        _ => false,
    };
    if !name_eq {
        return false;
    }
    match (a.parent().and_then(|p| p.canonicalize().ok()), b.parent().and_then(|p| p.canonicalize().ok())) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
type Trashed = trash::TrashItem;
#[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
type Trashed = ();

/// What the operation put in the Recycle Bin / Trash, by its old path. Not
/// what was deleted from the same place at another time.
fn find_in_trash(u: &UndoEntry) -> Result<HashMap<PathBuf, Trashed>, String> {
    let paths: HashSet<&PathBuf> = u.steps.iter().filter_map(|s| match s { UndoStep::Restore(p) => Some(p), _ => None }).collect();
    if paths.is_empty() {
        return Ok(HashMap::new());
    }
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    {
        // The bin has whole seconds. Not any earlier: the undo of a copy puts
        // that copy in the bin under the same path, just before a second try.
        let then = u.started..=u.ended + 1;
        let mut items = trash::os_limited::list().map_err(|e| e.to_string())?;
        items.retain(|i| then.contains(&i.time_deleted));
        items.sort_by_key(|i| std::cmp::Reverse(i.time_deleted));
        Ok(paths.into_iter().filter_map(|p| Some((p.clone(), items.iter().find(|i| same_place(&i.original_path(), p))?.clone()))).collect())
    }
    #[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
    Err(tr!("restoring from the trash is not supported here").into())
}

/// Bring these back to where they were. Their places are free.
fn restore(items: Vec<Trashed>) -> Result<(), String> {
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    if !items.is_empty() {
        return trash::os_limited::restore_all(items).map_err(|e| e.to_string());
    }
    let _ = items;
    Ok(())
}

fn same_ignoring_case(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Everything below `sources`, parents before their contents, each folder's
/// entries sorted by name. Symbolic links are kept as links on Linux and left
/// out on Windows (Explorer would follow them, possibly in a loop). What can't
/// be looked at goes to `skipped`.
fn zip_items(
    sources: &[PathBuf],
    skipped: &mut Vec<String>,
    mut check: impl FnMut(usize, u64) -> std::io::Result<()>,
) -> std::io::Result<Vec<Item>> {
    let mut out = Vec::new();
    let mut bytes = 0u64;
    // Items picked in search results can come from different folders and have
    // the same name; a zip can't hold that twice.
    let mut taken = std::collections::HashSet::new();
    let mut stack: Vec<(PathBuf, String)> = sources
        .iter()
        .map(|s| {
            let name = s.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let (stem, ext) = match name.rfind('.') {
                Some(i) if i > 0 => name.split_at(i),
                _ => (name.as_str(), ""),
            };
            let free = std::iter::once(name.clone())
                .chain((2..).map(|n| format!("{stem} ({n}){ext}")))
                .find(|n| taken.insert(if cfg!(windows) { n.to_lowercase() } else { n.clone() }))
                .unwrap_or_default();
            (s.clone(), free)
        })
        .collect();
    stack.reverse();
    while let Some((path, name)) = stack.pop() {
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                skipped.push(format!("{name}: {e}"));
                continue;
            }
        };
        if meta.file_type().is_symlink() && cfg!(windows) {
            continue;
        }
        if meta.is_dir() {
            let listed: std::io::Result<Vec<_>> = std::fs::read_dir(&path).and_then(|d| d.collect());
            match listed {
                Ok(kids) => {
                    let mut kids: Vec<(PathBuf, String)> = kids
                        .into_iter()
                        .map(|e| (e.path(), format!("{name}/{}", e.file_name().to_string_lossy())))
                        .collect();
                    kids.sort_by(|a, b| b.1.to_lowercase().cmp(&a.1.to_lowercase()));
                    stack.extend(kids);
                }
                Err(e) => skipped.push(format!("{name}: {e}")),
            }
        } else if meta.is_file() {
            bytes += meta.len();
        } else if !meta.file_type().is_symlink() {
            continue; // sockets, devices, pipes
        }
        out.push(Item { path, name, meta });
        if out.len() % 256 == 0 {
            check(out.len(), bytes)?;
        }
    }
    Ok(out)
}

impl Worker<'_> {
    /// Zip `sources` (each at the top level, folders with all they hold)
    /// into a hidden file next to `dest`, then give it its name, so a failed
    /// or cancelled job leaves nothing behind. Never replaces an existing
    /// file: if `dest` was taken meanwhile, the zip gets a free name. Files
    /// that can't be read are left out and returned, with the reason; if
    /// nothing is left, there is no zip.
    fn compress(&self, sources: &[PathBuf], dest: &Path) -> std::io::Result<(PathBuf, Vec<String>)> {
        let parent = dest.parent().ok_or_else(|| std::io::Error::other(tr!("no folder for the zip")))?;
        let name = fs::display_name(dest);
        self.update(|p| {
            p.scanning = true;
            p.current = name.clone();
        });
        let mut skipped = Vec::new();
        let items = zip_items(sources, &mut skipped, |n, bytes| {
            self.update(|p| {
                p.total_items = n as u64;
                p.total_bytes = bytes;
            });
            self.checkpoint()
        })?;
        let total: u64 = items.iter().filter(|i| i.meta.is_file()).map(|i| i.meta.len()).sum();
        self.update(|p| {
            p.scanning = false;
            p.total_items = items.len() as u64;
            p.total_bytes = total;
        });
        let part = fs::unique_dest(parent, &format!(".circleback-zip-{}-{}.part", std::process::id(), serial()));
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&part)?;
        let report = self.report();
        // The item that is being written, and the bytes of those before it.
        let (mut at, mut before) = (0, 0u64);
        let mut last = None::<Instant>;
        let size = |i: usize| if items[i].meta.is_file() { items[i].meta.len() } else { 0 };
        let r = zipper::write(&mut file, &items, zipper::threads(), &|| report.checkpoint(), &mut |i, done| {
            before += (at..i).map(size).sum::<u64>();
            at = i;
            if last.is_none_or(|t| t.elapsed() >= Duration::from_millis(50)) {
                last = Some(Instant::now());
                report.update(|p| {
                    p.done_bytes = before + done.min(size(i));
                    p.done_items = i as u64;
                    p.current = items[i].name.rsplit('/').next().unwrap_or_default().to_owned();
                });
            }
        });
        drop(file);
        let r = r.and_then(|left_out| {
            self.update(|p| {
                p.done_bytes = total;
                p.done_items = items.len() as u64;
            });
            let read = items.iter().filter(|i| !i.meta.is_dir()).count() - left_out.len();
            for (n, (i, e)) in left_out.into_iter().enumerate() {
                // Asking which program has a file takes a moment, and only the
                // first few are shown.
                let e = if n < 5 { explain_in_use(&items[i].path, e) } else { e };
                skipped.push(format!("{}: {e}", items[i].name));
            }
            if read == 0 && !skipped.is_empty() {
                return Err(std::io::Error::other(list_errors(&skipped)));
            }
            Ok(())
        });
        if let Err(e) = r {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        let dest = fs::unique_dest(parent, &name);
        if let Err(e) = std::fs::rename(&part, &dest) {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        Ok((dest, skipped))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run a job that asks, and answer its first question for all.
    fn answered(choice: Choice, op: Op) -> OpResult {
        let ctrl = Arc::new(Ctrl {
            paused: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            answer: Mutex::new(None),
            cv: Condvar::new(),
            progress: Mutex::new(Progress::default()),
            last_repaint: AtomicU64::new(0),
        });
        let c = ctrl.clone();
        let t = std::thread::spawn(move || {
            for _ in 0..1000 {
                if c.progress.lock().unwrap().conflict.is_some() {
                    *c.answer.lock().unwrap() = Some((choice, true));
                    c.cv.notify_all();
                    return true;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            false
        });
        let ctx = egui::Context::default();
        let r = Worker { ctrl: &ctrl, ctx: &ctx, admin: Admin::NotAsked, replaced_running: false, tally: None }.run(op);
        assert!(t.join().unwrap(), "asked");
        let p = ctrl.progress.lock().unwrap().clone();
        assert_eq!(p.done_bytes, p.total_bytes);
        r
    }

    pub(super) fn run(op: Op) -> OpResult {
        let ctrl = Ctrl {
            paused: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            answer: Mutex::new(None),
            cv: Condvar::new(),
            progress: Mutex::new(Progress::default()),
            last_repaint: AtomicU64::new(0),
        };
        let ctx = egui::Context::default();
        Worker { ctrl: &ctrl, ctx: &ctx, admin: Admin::NotAsked, replaced_running: false, tally: None }.run(op)
    }

    /// Links stay links, a pipe is reported instead of waited for, and the
    /// rest of the folder still arrives.
    #[cfg(unix)]
    #[test]
    fn copies_links_dates_modes_and_the_rest_after_a_failure() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = std::env::temp_dir().join(format!("cb-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/real/deep")).unwrap();
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("a/real/f.sh"), "x").unwrap();
        std::fs::set_permissions(dir.join("a/real/f.sh"), std::fs::Permissions::from_mode(0o750)).unwrap();
        symlink("real", dir.join("a/link")).unwrap();
        symlink("real/f.sh", dir.join("a/flink")).unwrap();
        symlink("nowhere", dir.join("a/broken")).unwrap();
        symlink("..", dir.join("a/loop")).unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        std::fs::File::options().write(true).open(dir.join("a/real/f.sh")).unwrap().set_modified(old).unwrap();
        std::fs::File::open(dir.join("a/real")).unwrap().set_modified(old).unwrap();
        std::fs::set_permissions(dir.join("a/real/deep"), std::fs::Permissions::from_mode(0o500)).unwrap();
        let r = run(Op::Copy { sources: vec![dir.join("a")], dest_dir: dir.join("out") });
        assert!(!r.is_error, "{}", r.message);
        let out = dir.join("out/a");
        for (l, to) in [("link", "real"), ("flink", "real/f.sh"), ("broken", "nowhere"), ("loop", "..")] {
            assert_eq!(std::fs::read_link(out.join(l)).unwrap(), Path::new(to));
        }
        let m = std::fs::metadata(out.join("real/f.sh")).unwrap();
        assert_eq!((m.modified().unwrap(), m.permissions().mode() & 0o777), (old, 0o750));
        assert_eq!(std::fs::metadata(out.join("real")).unwrap().modified().unwrap(), old);
        assert_eq!(std::fs::metadata(out.join("real/deep")).unwrap().permissions().mode() & 0o777, 0o500);
        // One thing that can't be copied: said by name, the rest is there,
        // and it can be undone.
        assert!(std::process::Command::new("mkfifo").arg(dir.join("a/pipe")).status().unwrap().success());
        let r = run(Op::Copy { sources: vec![dir.join("a")], dest_dir: dir.join("a/real/../../out2") });
        assert!(r.is_error, "no such folder");
        std::fs::create_dir(dir.join("out2")).unwrap();
        let r = run(Op::Copy { sources: vec![dir.join("a")], dest_dir: dir.join("out2") });
        assert!(r.is_error && r.message.contains("pipe"), "{}", r.message);
        assert!(dir.join("out2/a/real/f.sh").exists() && r.undo.is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Two sources of one name in one job, and a replaced folder that can't
    /// be copied whole: nothing is lost.
    #[cfg(unix)]
    #[test]
    fn same_names_and_failed_replace_lose_nothing() {
        let dir = std::env::temp_dir().join(format!("cb-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["x/n", "y", "out/n"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::write(dir.join("x/a.txt"), "x").unwrap();
        std::fs::write(dir.join("y/a.txt"), "y").unwrap();
        std::fs::write(dir.join("out/n/keep"), "old").unwrap();
        let r = answered(
            Choice::KeepBoth,
            Op::Copy { sources: vec![dir.join("x/a.txt"), dir.join("y/a.txt")], dest_dir: dir.join("out") },
        );
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(std::fs::read_to_string(dir.join("out/a.txt")).unwrap(), "x");
        assert_eq!(std::fs::read_to_string(dir.join("out/a - Copy.txt")).unwrap(), "y");
        assert!(std::process::Command::new("mkfifo").arg(dir.join("x/n/pipe")).status().unwrap().success());
        std::fs::write(dir.join("x/n/new"), "new").unwrap();
        let r = answered(Choice::Replace, Op::Copy { sources: vec![dir.join("x/n")], dest_dir: dir.join("out") });
        assert!(r.is_error, "{}", r.message);
        assert_eq!(std::fs::read_to_string(dir.join("out/n/keep")).unwrap(), "old");
        assert!(!dir.join("out/n/new").exists());
        // A move within a drive replaces too.
        std::fs::remove_file(dir.join("x/n/pipe")).unwrap();
        let r = answered(Choice::Replace, Op::Move { sources: vec![dir.join("x/n")], dest_dir: dir.join("out") });
        assert!(!r.is_error, "{}", r.message);
        assert!(dir.join("out/n/new").exists() && !dir.join("x/n").exists());
        let r = run(Op::Undo(r.undo.unwrap()));
        assert!(!r.is_error, "{}", r.message);
        assert!(dir.join("x/n/new").exists() && dir.join("out/n/keep").exists());
        // No work names are left behind.
        let left = std::fs::read_dir(dir.join("out")).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with(".cb-")).count();
        assert_eq!(left, 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Runs `op`, giving `answers` to its questions in turn. Returns the
    /// names that were asked about, too.
    fn run_answering(op: Op, answers: Vec<(Choice, bool)>) -> (OpResult, Vec<String>) {
        let ctrl = Arc::new(Ctrl {
            paused: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            answer: Mutex::new(None),
            cv: Condvar::new(),
            progress: Mutex::new(Progress::default()),
            last_repaint: AtomicU64::new(0),
        });
        let c = ctrl.clone();
        let over = Arc::new(AtomicBool::new(false));
        let end = over.clone();
        let t = std::thread::spawn(move || {
            let (mut asked, mut last) = (Vec::new(), None);
            let mut answers = answers.into_iter();
            while !end.load(Ordering::Relaxed) {
                let now = c.progress.lock().unwrap().conflict.clone().map(|q| (q.dst, q.merge));
                if let Some((dst, merge)) = now.clone().filter(|_| now != last) {
                    asked.push(format!("{}{}", fs::display_name(&dst), if merge { "/" } else { "" }));
                    match answers.next() {
                        Some(a) => *c.answer.lock().unwrap() = Some(a),
                        None => c.cancel.store(true, Ordering::Relaxed),
                    }
                    c.cv.notify_all();
                }
                last = now;
                std::thread::sleep(Duration::from_millis(1));
            }
            asked
        });
        let ctx = egui::Context::default();
        let r = Worker { ctrl: &ctrl, ctx: &ctx, admin: Admin::NotAsked, replaced_running: false, tally: None }.run(op);
        over.store(true, Ordering::Relaxed);
        (r, t.join().unwrap())
    }

    /// Everything below `d` as "path=contents", folders as "path/".
    fn tree(d: &Path) -> Vec<String> {
        fn walk(d: &Path, root: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                let n = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                if p.is_dir() {
                    out.push(format!("{n}/"));
                    walk(&p, root, out);
                } else {
                    out.push(format!("{n}={}", std::fs::read_to_string(&p).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(d, d, &mut out);
        out.sort();
        out
    }

    fn merge_case(a: &Path, b: &Path) {
        for d in [a, b] {
            let _ = std::fs::remove_dir_all(d);
        }
        let put = |p: PathBuf, text: &str, secs: u64| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            let t = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + secs);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        };
        put(a.join("trip/same.jpg"), "same", 0);
        put(b.join("trip/same.jpg"), "same", 1);
        put(a.join("trip/edited.txt"), "new", 50);
        put(b.join("trip/edited.txt"), "old", 0);
        put(a.join("trip/day1/new.jpg"), "n1", 0);
        put(b.join("trip/day1/there.jpg"), "t1", 0);
        put(a.join("trip/day2/deep/x.jpg"), "x", 0);
        std::fs::create_dir_all(a.join("trip/empty")).unwrap();
        std::fs::create_dir_all(b.join("trip/empty")).unwrap();
        // A file here and a folder there can't be merged.
        put(a.join("trip/odd"), "file", 0);
        put(b.join("trip/odd/in"), "in", 0);
    }

    const MERGED: [&str; 12] = [
        "trip/", "trip/day1/", "trip/day1/new.jpg=n1", "trip/day1/there.jpg=t1", "trip/day2/", "trip/day2/deep/", "trip/day2/deep/x.jpg=x",
        "trip/edited.txt=new", "trip/empty/", "trip/odd/", "trip/odd/in=in", "trip/same.jpg=same",
    ];

    #[test]
    fn merging_adds_what_is_missing_and_can_be_undone() {
        let dir = std::env::temp_dir().join(format!("cb-merge-{}", std::process::id()));
        let far = if cfg!(target_os = "linux") { Path::new("/dev/shm").join(format!("cb-merge-{}", std::process::id())) } else { dir.join("far") };
        // Within a drive, and (on Linux) from one to another.
        for a in [dir.join("a"), far.join("a")] {
            let b = dir.join("b");
            for mv in [false, true] {
                // The bin tells deletions from the same place apart by the second.
                std::thread::sleep(Duration::from_millis(1100));
                merge_case(&a, &b);
                let (before_a, before_b) = (tree(&a), tree(&b));
                let op = |sources, dest_dir| if mv { Op::Move { sources, dest_dir } } else { Op::Copy { sources, dest_dir } };
                // "Replace all" said of a file covers the identical one too,
                // but doesn't swap the folder "odd".
                let (r, asked) = run_answering(
                    op(vec![a.join("trip")], b.clone()),
                    vec![(Choice::Merge, true), (Choice::Replace, true), (Choice::Skip, false)],
                );
                assert!(!r.is_error, "{}", r.message);
                assert_eq!(asked, ["trip/", "edited.txt", "odd"]);
                assert_eq!(r.select, Some(b.join("trip")));
                assert_eq!(tree(&b), MERGED);
                let left = if mv { vec!["trip/", "trip/odd=file"] } else { before_a.iter().map(String::as_str).collect() };
                assert_eq!(tree(&a), left);
                let r = run(Op::Undo(restarted(r)));
                assert!(!r.is_error, "{}", r.message);
                assert_eq!((tree(&a), tree(&b)), (before_a, before_b), "undone, move: {mv}");
            }
        }
        for d in [&dir, &far] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// Every file that exists in both is asked about. One answer covers all
    /// that look identical, but none that differ.
    #[test]
    fn merging_asks_about_identical_files() {
        let dir = std::env::temp_dir().join(format!("cb-merge-same-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let put = |p: &str, text: &str| {
            let p = dir.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            let t = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        };
        for side in ["a", "b"] {
            for f in ["1", "2", "sub/3", "sub/5"] {
                put(&format!("{side}/f/{f}"), "same");
            }
            put(&format!("{side}/f/sub/4"), if side == "a" { "longer" } else { "short" });
        }
        let go = |op, answers| run_answering(op, [vec![(Choice::Merge, false)], answers].concat());
        let sources = || vec![dir.join("a/f")];
        // Skipped: in a move they stay, and the message counts them.
        let (r, asked) = go(Op::Copy { sources: sources(), dest_dir: dir.join("b") }, vec![(Choice::Skip, false), (Choice::Skip, true), (Choice::Skip, false)]);
        assert!(!r.is_error && r.message.contains("4 items "), "{}", r.message);
        assert_eq!(asked, ["f/", "1", "2", "4"]);
        // Replaced in a move: nothing of them stays behind.
        let (r, asked) = go(Op::Move { sources: sources(), dest_dir: dir.join("b") }, vec![(Choice::Replace, true), (Choice::Skip, true)]);
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(asked, ["f/", "1", "4"]);
        assert_eq!(tree(&dir.join("a")), ["f/", "f/sub/", "f/sub/4=longer"]);
        assert!(tree(&dir.join("b")).contains(&"f/sub/4=short".to_owned()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_that_is_all_moved_goes_too() {
        let dir = std::env::temp_dir().join(format!("cb-merge-all-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/f/sub")).unwrap();
        std::fs::create_dir_all(dir.join("b/f/sub")).unwrap();
        std::fs::write(dir.join("a/f/sub/x"), "x").unwrap();
        let before = tree(&dir);
        let (r, _) = run_answering(Op::Move { sources: vec![dir.join("a/f")], dest_dir: dir.join("b") }, vec![(Choice::Merge, false)]);
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(tree(&dir), ["a/", "b/", "b/f/", "b/f/sub/", "b/f/sub/x=x"]);
        let r = run(Op::Undo(restarted(r)));
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(tree(&dir), before);
        // Cancelled at a question inside: what is done is done, the rest stays.
        std::fs::write(dir.join("a/f/z"), "new z").unwrap();
        std::fs::write(dir.join("b/f/z"), "z").unwrap();
        let (r, _) = run_answering(Op::Move { sources: vec![dir.join("a/f")], dest_dir: dir.join("b") }, vec![(Choice::Merge, false)]);
        assert!(r.undo.is_some());
        assert!(tree(&dir).contains(&"a/f/z=new z".to_owned()) && tree(&dir).contains(&"b/f/z=z".to_owned()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_is_not_merged_with_itself() {
        let dir = std::env::temp_dir().join(format!("cb-merge-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/f/in")).unwrap();
        std::os::unix::fs::symlink("a", dir.join("b")).unwrap();
        std::fs::create_dir_all(dir.join("c")).unwrap();
        std::os::unix::fs::symlink("../a/f", dir.join("c/f")).unwrap();
        assert!(!can_merge(&dir.join("a/f"), &dir.join("b/f")));
        assert!(!can_merge(&dir.join("a/f"), &dir.join("c/f")));
        assert!(!can_merge(&dir.join("a/f/in"), &dir.join("b/f")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A copy that arrived damaged: the original stays, and so does all of
    /// the folder it is in.
    #[test]
    fn a_damaged_copy_keeps_the_original() {
        let dir = std::env::temp_dir().join(format!("cb-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        for f in ["one", "two", "three"] {
            std::fs::create_dir_all(dir.join(f)).unwrap();
            std::fs::write(dir.join(f).join(f), vec![b'x'; 5000]).unwrap();
        }
        let ctrl = Ctrl {
            paused: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            answer: Mutex::new(None),
            cv: Condvar::new(),
            progress: Mutex::new(Progress::default()),
            last_repaint: AtomicU64::new(0),
        };
        let ctx = egui::Context::default();
        let mut w = Worker { ctrl: &ctrl, ctx: &ctx, admin: Admin::NotAsked, replaced_running: false, tally: None };
        DAMAGE.with(|d| *d.borrow_mut() = Some("two".into()));
        // One at a time, so that it is this thread that compares.
        for f in ["one", "two", "three"] {
            let mut batch = Batch::default();
            let dst = dir.join("out").join(f);
            batch.add(Pending { src: dir.join(f), dst: dst.clone(), target: dst, replace: false });
            let (mut steps, mut errors) = (Vec::new(), Vec::new());
            w.copy_batch(batch, &dir.join("out"), true, &mut steps, &mut None, &mut errors);
            assert_eq!(errors.is_empty(), f != "two", "{errors:?}");
            assert_eq!(dir.join(f).join(f).exists(), f == "two");
            assert_eq!(dir.join("out").join(f).join(f).exists(), f != "two", "a damaged copy is not left lying around");
        }
        DAMAGE.with(|d| *d.borrow_mut() = None);
        let p = ctrl.progress.lock().unwrap().clone();
        assert_eq!((p.done_bytes, p.checking), (p.total_bytes, false));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// How fast a paste is, by hand:
    /// CB_COPY_BENCH=/a/work/folder cargo test copy_speed -- --ignored --nocapture
    /// (CB_COPY_BENCH_TO names another folder to copy to)
    #[test]
    #[ignore]
    fn copy_speed() {
        let work = PathBuf::from(std::env::var("CB_COPY_BENCH").unwrap());
        let to = std::env::var("CB_COPY_BENCH_TO").map_or_else(|_| work.clone(), PathBuf::from).join("cb-bench-out");
        let mut x = 1u64;
        let mut noise = |n: usize| -> Vec<u8> {
            (0..n / 8).flat_map(|_| {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (x ^ (x >> 29)).to_le_bytes()
            }).collect()
        };
        for (name, dirs, files, size) in [("small", 100, 100, 4 << 10), ("photos", 3, 50, 10 << 20), ("big", 1, 1, 1 << 30)] {
            let src = work.join(format!("cb-bench-{name}"));
            let data = noise(size);
            for d in 0..dirs {
                std::fs::create_dir_all(src.join(format!("d{d}"))).unwrap();
                for f in 0..files {
                    std::fs::write(src.join(format!("d{d}/f{f}")), &data).unwrap();
                }
            }
            let mut times = Vec::new();
            for _ in 0..4 {
                let _ = std::fs::remove_dir_all(&to);
                std::fs::create_dir_all(&to).unwrap();
                let t = Instant::now();
                let r = run(Op::Copy { sources: vec![src.clone()], dest_dir: to.clone() });
                times.push(t.elapsed().as_secs_f64());
                assert!(!r.is_error, "{}", r.message);
            }
            times.remove(0); // reads the files into memory
            times.sort_by(f64::total_cmp);
            let threads = copy::route(std::iter::once(src.as_path()), &to).threads;
            println!("{name}: {:.2} s ({:.2} to {:.2}), {threads} at a time at most", times[1], times[0], times[2]);
            std::fs::remove_dir_all(&src).unwrap();
        }
        std::fs::remove_dir_all(&to).unwrap();
    }

    /// Many files in many folders, copied by several threads: all there with
    /// their contents, and a cancel leaves only whole items.
    #[test]
    fn copies_many_files_and_cancels_cleanly() {
        let dir = std::env::temp_dir().join(format!("cb-many-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        for d in 0..8 {
            std::fs::create_dir_all(dir.join(format!("src/d{d}/in"))).unwrap();
            for f in 0..40 {
                std::fs::write(dir.join(format!("src/d{d}/in/f{f}")), vec![d as u8 ^ f as u8; f * 500]).unwrap();
            }
        }
        std::fs::write(dir.join("src/big"), vec![7u8; 9 << 20]).unwrap();
        let sources: Vec<PathBuf> = std::fs::read_dir(dir.join("src")).unwrap().map(|e| e.unwrap().path()).collect();
        let r = run(Op::Copy { sources: sources.clone(), dest_dir: dir.join("out") });
        assert!(!r.is_error, "{}", r.message);
        for d in 0..8 {
            for f in 0..40 {
                let got = std::fs::read(dir.join(format!("out/d{d}/in/f{f}"))).unwrap();
                assert!(got == vec![d as u8 ^ f as u8; f * 500], "d{d}/f{f}");
            }
        }
        assert_eq!(std::fs::metadata(dir.join("out/big")).unwrap().len(), 9 << 20);
        // Cancelled at different moments: what is left is whole.
        for wait in [0, 1, 3, 8] {
            std::fs::remove_dir_all(dir.join("out")).unwrap();
            std::fs::create_dir(dir.join("out")).unwrap();
            let ctrl = Arc::new(Ctrl {
                paused: AtomicBool::new(false),
                cancel: AtomicBool::new(false),
                answer: Mutex::new(None),
                cv: Condvar::new(),
                progress: Mutex::new(Progress::default()),
                last_repaint: AtomicU64::new(0),
            });
            let c = ctrl.clone();
            let t = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(wait));
                c.cancel.store(true, Ordering::Relaxed);
            });
            let ctx = egui::Context::default();
            let _ = Worker { ctrl: &ctrl, ctx: &ctx, admin: Admin::NotAsked, replaced_running: false, tally: None }
                .run(Op::Copy { sources: sources.clone(), dest_dir: dir.join("out") });
            t.join().unwrap();
            for e in std::fs::read_dir(dir.join("out")).unwrap() {
                let e = e.unwrap();
                if e.file_name() == "big" {
                    assert_eq!(e.metadata().unwrap().len(), 9 << 20);
                } else {
                    assert_eq!(std::fs::read_dir(e.path().join("in")).unwrap().count(), 40);
                }
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A move that has to copy: originals go only when all is there, and
    /// files that changed meanwhile stay.
    #[test]
    fn originals_are_removed_only_when_unchanged() {
        let dir = std::env::temp_dir().join(format!("cb-orig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/sub")).unwrap();
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("a/one"), "1").unwrap();
        std::fs::write(dir.join("a/sub/two"), "2").unwrap();
        #[allow(clippy::permissions_set_readonly_false)]
        {
            let mut p = std::fs::metadata(dir.join("a/one")).unwrap().permissions();
            p.set_readonly(true);
            std::fs::set_permissions(dir.join("a/one"), p).unwrap();
        }
        let ctrl = Ctrl {
            paused: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            answer: Mutex::new(None),
            cv: Condvar::new(),
            progress: Mutex::new(Progress::default()),
            last_repaint: AtomicU64::new(0),
        };
        let ctx = egui::Context::default();
        let mut w = Worker { ctrl: &ctrl, ctx: &ctx, admin: Admin::NotAsked, replaced_running: false, tally: None };
        let mut go = |to: &str| {
            let mut batch = Batch::default();
            let dst = dir.join("out").join(to);
            batch.add(Pending { src: dir.join("a"), dst: dst.clone(), target: dst, replace: false });
            let (mut steps, mut errors) = (Vec::new(), Vec::new());
            assert!(w.copy_batch(batch, &dir.join("out"), true, &mut steps, &mut None, &mut errors));
            (steps, errors)
        };
        let (steps, errors) = go("a");
        assert!(errors.is_empty(), "{errors:?}");
        assert!(matches!(steps[..], [UndoStep::MoveBack { .. }]));
        assert!(!dir.join("a").exists() && dir.join("out/a/one").exists() && dir.join("out/a/sub/two").exists());
        // A file that arrives after the count is not deleted with the rest.
        std::fs::create_dir(dir.join("a")).unwrap();
        std::fs::write(dir.join("a/one"), "1").unwrap();
        let tree = copy::plan(&dir.join("a"), &dir.join("x"), &|| Ok(())).unwrap();
        std::fs::write(dir.join("a/late"), "late").unwrap();
        std::fs::write(dir.join("a/one"), "changed").unwrap();
        assert!(w.remove_originals(&tree).is_err());
        assert!(dir.join("a/late").exists() && dir.join("a/one").exists());
        #[allow(clippy::permissions_set_readonly_false)]
        {
            let mut p = std::fs::metadata(dir.join("out/a/one")).unwrap().permissions();
            p.set_readonly(false);
            std::fs::set_permissions(dir.join("out/a/one"), p).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The mark that makes Windows warn about downloaded programs stays, and
    /// so do attributes; links to folders are copied as folders.
    #[cfg(windows)]
    #[test]
    fn keeps_the_download_mark_attributes_and_linked_folders() {
        use std::os::windows::fs::MetadataExt;
        let dir = std::env::temp_dir().join(format!("cb-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/real")).unwrap();
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("a/setup.exe"), "x").unwrap();
        std::fs::write(dir.join("a/setup.exe:Zone.Identifier"), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        std::fs::write(dir.join("a/real/f"), "f").unwrap();
        let sh = |args: &[&std::ffi::OsStr]| assert!(std::process::Command::new("cmd").arg("/c").args(args).status().unwrap().success());
        let p = |s: &str| dir.join(s).into_os_string();
        sh(&["mklink".as_ref(), "/J".as_ref(), &p("a\\junction"), &p("a\\real")]);
        sh(&["mklink".as_ref(), "/J".as_ref(), &p("a\\real\\up"), &p("a")]);
        sh(&["attrib".as_ref(), "+h".as_ref(), &p("a\\real")]);
        // The junction that leads back is named, everything else arrives.
        let r = run(Op::Copy { sources: vec![dir.join("a")], dest_dir: dir.join("out") });
        assert!(r.is_error && r.message.contains("leads back"), "{}", r.message);
        let mark = std::fs::read_to_string(dir.join("out/a/setup.exe:Zone.Identifier")).unwrap();
        assert!(mark.contains("ZoneId=3"));
        assert_eq!(std::fs::read_to_string(dir.join("out/a/junction/f")).unwrap(), "f");
        assert!(std::fs::metadata(dir.join("out/a/real")).unwrap().file_attributes() & 2 != 0, "hidden");
        // Moving by copy removes the junction, not what it points to.
        std::fs::remove_dir(dir.join("a/real/up")).unwrap();
        std::fs::create_dir(dir.join("target")).unwrap();
        std::fs::write(dir.join("target/t"), "t").unwrap();
        std::fs::remove_dir(dir.join("a/junction")).unwrap();
        sh(&["mklink".as_ref(), "/J".as_ref(), &p("a\\junction"), &p("target")]);
        let ctrl = Ctrl {
            paused: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            answer: Mutex::new(None),
            cv: Condvar::new(),
            progress: Mutex::new(Progress::default()),
            last_repaint: AtomicU64::new(0),
        };
        let ctx = egui::Context::default();
        let mut w = Worker { ctrl: &ctrl, ctx: &ctx, admin: Admin::NotAsked, replaced_running: false, tally: None };
        let mut batch = Batch::default();
        let dst = dir.join("out/moved");
        batch.add(Pending { src: dir.join("a"), dst: dst.clone(), target: dst, replace: false });
        let mut errors = Vec::new();
        assert!(w.copy_batch(batch, &dir.join("out"), true, &mut Vec::new(), &mut None, &mut errors));
        assert!(errors.is_empty(), "{errors:?}");
        assert!(!dir.join("a").exists());
        assert!(dir.join("target/t").exists() && dir.join("out/moved/junction/t").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Steps refused under a folder go through the administrator helper;
    /// what wasn't refused is done directly; Declined gives a clear error.
    #[cfg(unix)]
    #[test]
    fn refused_steps_go_through_the_admin_helper() {
        let dir = std::env::temp_dir().join(format!("cb-admin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/sub")).unwrap();
        std::fs::create_dir_all(dir.join("prot")).unwrap();
        std::fs::write(dir.join("src/app.exe"), "new").unwrap();
        std::fs::write(dir.join("src/sub/x.dll"), "x").unwrap();
        DENY_UNDER.with(|d| *d.borrow_mut() = Some(dir.join("prot")));
        let ctrl = Ctrl {
            paused: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            answer: Mutex::new(None),
            cv: Condvar::new(),
            progress: Mutex::new(Progress::default()),
            last_repaint: AtomicU64::new(0),
        };
        let ctx = egui::Context::default();
        let mut w = Worker {
            ctrl: &ctrl,
            ctx: &ctx,
            admin: Admin::Granted(elevate::Helper::in_process()),
            replaced_running: false,
            tally: None,
        };
        let r = w.run(Op::Copy {
            sources: vec![dir.join("src/app.exe"), dir.join("src/sub")],
            dest_dir: dir.join("prot"),
        });
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(std::fs::read_to_string(dir.join("prot/app.exe")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(dir.join("prot/sub/x.dll")).unwrap(), "x");
        // Undo goes through the helper too.
        let r = w.run(Op::Undo(r.undo.unwrap()));
        assert!(!r.is_error, "{}", r.message);
        assert!(!dir.join("prot/sub").exists());
        // Rename, new folder and permanent delete in the refused folder.
        std::fs::write(dir.join("prot/a.txt"), "a").unwrap();
        let r = w.run(Op::Rename { from: dir.join("prot/a.txt"), to: dir.join("prot/b.txt") });
        assert!(!r.is_error, "{}", r.message);
        let r = w.run(Op::NewFolder { path: dir.join("prot/new") });
        assert!(!r.is_error && dir.join("prot/new").is_dir(), "{}", r.message);
        let r = w.run(Op::DeletePermanently { paths: vec![dir.join("prot/b.txt"), dir.join("prot/new")] });
        assert!(!r.is_error, "{}", r.message);
        assert!(!dir.join("prot/b.txt").exists() && !dir.join("prot/new").exists());
        // Said No at the prompt: a plain error, nothing changed.
        w.admin = Admin::Refused(None);
        let r = w.run(Op::NewFolder { path: dir.join("prot/nope") });
        assert!(r.is_error && r.message.contains("administrator"), "{}", r.message);
        assert!(!dir.join("prot/nope").exists());
        DENY_UNDER.with(|d| *d.borrow_mut() = None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copy_move_rename_and_undo() {
        let dir = std::env::temp_dir().join(format!("cb-undo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/sub")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("a/one.txt"), "1").unwrap();
        std::fs::write(dir.join("a/sub/two.txt"), "22").unwrap();
        // Copy a folder, then undo (sends the copy to the trash).
        let r = run(Op::Copy { sources: vec![dir.join("a/sub")], dest_dir: dir.join("b") });
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(std::fs::read_to_string(dir.join("b/sub/two.txt")).unwrap(), "22");
        // Move, then undo the move.
        let r = run(Op::Move { sources: vec![dir.join("a/one.txt")], dest_dir: dir.join("b") });
        assert!(!r.is_error, "{}", r.message);
        assert!(dir.join("b/one.txt").exists());
        let r = run(Op::Undo(r.undo.unwrap()));
        assert!(!r.is_error, "{}", r.message);
        assert!(dir.join("a/one.txt").exists() && !dir.join("b/one.txt").exists());
        // Swap two names in one batch, then undo it.
        std::fs::write(dir.join("a/x"), "x").unwrap();
        std::fs::write(dir.join("a/y"), "y").unwrap();
        let r = run(Op::RenameMany {
            pairs: vec![(dir.join("a/x"), dir.join("a/y")), (dir.join("a/y"), dir.join("a/x"))],
        });
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(std::fs::read_to_string(dir.join("a/x")).unwrap(), "y");
        let r = run(Op::Undo(r.undo.unwrap()));
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(std::fs::read_to_string(dir.join("a/x")).unwrap(), "x");
        // y makes room for x, which goes first.
        let pairs = [(dir.join("a/x"), dir.join("a/y")), (dir.join("a/y"), dir.join("a/z"))];
        rename_many(&pairs).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a/z")).unwrap(), "y");
        // One can't be done: then none is, and nothing is written over.
        let pairs = [(dir.join("a/y"), dir.join("a/x")), (dir.join("a/z"), dir.join("a/y")), (dir.join("gone"), dir.join("b/gone"))];
        assert!(rename_many(&pairs).is_err());
        let read = |n: &str| std::fs::read_to_string(dir.join(n)).unwrap();
        assert_eq!((read("a/y"), read("a/z"), dir.join("a/x").exists()), ("x".into(), "y".into(), false));
        assert!(rename_many(&[(dir.join("a/y"), dir.join("a/z"))]).is_err());
        assert_eq!(std::fs::read_dir(dir.join("a")).unwrap().count(), 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_photos_edits_are_renamed_along() {
        let dir = std::env::temp_dir().join(format!("cb-photo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let put = |names: &[&str]| names.iter().for_each(|n| std::fs::write(dir.join(n), n).unwrap());
        let all = || {
            let mut v: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            v.sort();
            v
        };
        let to = |a: &str, b: &str| run(Op::Rename { from: dir.join(a), to: dir.join(b) });
        put(&["a.JPG", "a.RAF", "a.RAF.xmp", "a_01.RAF.xmp"]);
        let r = to("a.RAF", "b.RAF");
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(all(), ["a.JPG", "b.RAF", "b.RAF.xmp", "b_01.RAF.xmp"]);
        let r = run(Op::Undo(r.undo.unwrap()));
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(all(), ["a.JPG", "a.RAF", "a.RAF.xmp", "a_01.RAF.xmp"]);
        // Only for a while: they wait for the photo.
        assert!(!to("a.RAF", "a.RAF.bak").is_error && !to("a.RAF.bak", "a.RAF").is_error);
        // Another photo's edits are there, or these are shared: nothing happens.
        put(&["c.RAF.xmp", "a.DNG", "a.xmp"]);
        let before = all();
        assert!(!to("a.JPG", "c.JPG").is_error && !to("c.JPG", "a.JPG").is_error);
        for (a, b) in [("a.RAF", "c.RAF"), ("a.RAF", "d.RAF")] {
            assert!(to(a, b).is_error);
            assert_eq!(all(), before);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn organize_never_replaces_and_undoes() {
        let dir = std::env::temp_dir().join(format!("cb-org-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Docs")).unwrap();
        std::fs::write(dir.join("Docs/a.pdf"), "old").unwrap();
        for n in ["a.pdf", "b.jpg", "c.jpg"] {
            std::fs::write(dir.join(n), n).unwrap();
        }
        let step = |n: &str, to: &str| {
            let m = std::fs::metadata(dir.join(n)).unwrap();
            crate::rules::Step {
                src: dir.join(n),
                to: Some(dir.join(to)),
                rule: String::new(),
                size: m.len(),
                modified: m.modified().ok(),
                taken: false,
            }
        };
        let steps = vec![step("a.pdf", "Docs"), step("b.jpg", "Pics/2026"), step("c.jpg", "Pics")];
        // Changed since the preview: left alone.
        std::fs::write(dir.join("c.jpg"), "something else").unwrap();
        let r = run(Op::Organize { steps, auto: false });
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(r.message, "Sorted 2 files; 1 in use or changed, left alone");
        let read = |n: &str| std::fs::read_to_string(dir.join(n)).unwrap();
        assert_eq!((read("Docs/a.pdf"), read("Docs/a (2).pdf")), ("old".into(), "a.pdf".into()));
        assert!(dir.join("Pics/2026/b.jpg").exists() && dir.join("c.jpg").exists());
        // Another a.pdf arrived meanwhile: undo must not replace it.
        std::fs::write(dir.join("a.pdf"), "newer").unwrap();
        let r = run(Op::Undo(r.undo.unwrap()));
        assert!(r.is_error, "{}", r.message);
        assert_eq!((read("a.pdf"), read("Docs/a (2).pdf")), ("newer".into(), "a.pdf".into()));
        assert!(dir.join("b.jpg").exists() && !dir.join("Pics").exists(), "folders made for it are gone");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// As it comes back from the settings folder after a restart.
    fn restarted(r: OpResult) -> UndoEntry {
        assert!(!r.is_error, "{}", r.message);
        serde_json::from_slice(&serde_json::to_vec(&r.undo.unwrap()).unwrap()).unwrap()
    }

    fn fresh(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cb-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        dir
    }

    /// Like a file that was saved long after the operation.
    fn edit(p: &Path, text: &str) {
        std::fs::write(p, text).unwrap();
        std::fs::File::options().write(true).open(p).unwrap().set_modified(std::time::SystemTime::now() + Duration::from_secs(60)).unwrap();
    }

    fn read(p: PathBuf) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn a_late_undo_leaves_newer_copies_alone() {
        let dir = fresh("late-copy");
        for n in ["same.txt", "edited.txt"] {
            std::fs::write(dir.join("a").join(n), "one").unwrap();
        }
        std::fs::create_dir(dir.join("a/folder")).unwrap();
        std::fs::write(dir.join("a/folder/x"), "x").unwrap();
        let u = restarted(run(Op::Copy { sources: ["same.txt", "edited.txt", "folder"].map(|n| dir.join("a").join(n)).to_vec(), dest_dir: dir.join("b") }));
        edit(&dir.join("b/edited.txt"), "two");
        std::fs::write(dir.join("b/folder/new"), "mine").unwrap();
        let r = run(Op::Undo(u));
        assert!(r.is_error && r.message.contains("changed since") && r.message.contains("partly"), "{}", r.message);
        assert!(!dir.join("b/same.txt").exists());
        assert_eq!(read(dir.join("b/edited.txt")), "two");
        assert_eq!(read(dir.join("b/folder/new")), "mine");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_late_undo_never_writes_over_a_file() {
        let dir = fresh("late-move");
        for n in ["x.txt", "y.txt"] {
            std::fs::write(dir.join("a").join(n), n).unwrap();
        }
        let u = restarted(run(Op::Move { sources: vec![dir.join("a/x.txt"), dir.join("a/y.txt")], dest_dir: dir.join("b") }));
        // One was edited since, which is no reason to keep it where it is;
        // the place of the other is taken.
        edit(&dir.join("b/x.txt"), "x, longer");
        std::fs::write(dir.join("a/y.txt"), "newer").unwrap();
        let r = run(Op::Undo(u));
        assert!(r.is_error && r.message.contains("has that name now"), "{}", r.message);
        assert_eq!(read(dir.join("a/x.txt")), "x, longer");
        assert_eq!(read(dir.join("a/y.txt")), "newer");
        assert_eq!(read(dir.join("b/y.txt")), "y.txt");

        // The folder it was in is gone, too.
        std::fs::create_dir(dir.join("gone")).unwrap();
        std::fs::write(dir.join("gone/z"), "z").unwrap();
        let u = restarted(run(Op::Move { sources: vec![dir.join("gone/z")], dest_dir: dir.join("b") }));
        std::fs::remove_dir(dir.join("gone")).unwrap();
        let r = run(Op::Undo(u));
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(read(dir.join("gone/z")), "z");

        // Swapped names, and then one of them is needed elsewhere.
        for n in ["1", "2"] {
            std::fs::write(dir.join("b").join(n), n).unwrap();
        }
        let p = |n: &str| dir.join("b").join(n);
        let u = restarted(run(Op::RenameMany { pairs: vec![(p("1"), p("2")), (p("2"), p("3"))] }));
        std::fs::write(p("1"), "new one").unwrap();
        let r = run(Op::Undo(u));
        assert!(r.is_error && r.message.contains("nothing was undone"), "{}", r.message);
        assert_eq!([read(p("1")), read(p("2")), read(p("3"))], ["new one", "1", "2"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What a copy replaced is no longer in the bin: then the copy is all
    /// there is, and stays.
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    #[test]
    fn a_late_undo_only_trades_for_what_is_still_there() {
        let dir = fresh("late-bin");
        let p = dir.join("b/p.txt");
        std::fs::write(&p, "old").unwrap();
        let mut u = restarted(run(Op::Trash { paths: vec![p.clone()] }));
        std::fs::write(&p, "copy").unwrap();
        u = UndoEntry::new(u.label, vec![UndoStep::Restore(p.clone()), UndoStep::Remove(p.clone())], u.started, false);
        // Deleted from the same place, but at another time.
        let (from, to) = (u.started, u.ended);
        (u.started, u.ended) = (from - 100, from - 50);
        let r = run(Op::Undo(u.clone()));
        assert!(r.is_error && r.message.contains("not in the"), "{}", r.message);
        assert_eq!(read(p.clone()), "copy");
        (u.started, u.ended) = (from, to);
        let r = run(Op::Undo(u));
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(read(p), "old");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_late_undo_keeps_photos_and_edits_together() {
        let dir = fresh("late-xmp");
        let p = |n: &str| dir.join("a").join(n);
        for n in ["1.raf", "1.raf.xmp", "1_01.raf.xmp", "2.raf", "2.raf.xmp", "3.raf"] {
            std::fs::write(p(n), n).unwrap();
        }
        let one = restarted(run(Op::Rename { from: p("1.raf"), to: p("x_1.raf") }));
        let many = restarted(run(Op::RenameMany { pairs: vec![(p("2.raf"), p("y.raf")), (p("2.raf.xmp"), p("y.raf.xmp")), (p("3.raf"), p("z.raf"))] }));
        // The edits of the first were saved again, and the last got some.
        edit(&p("x_1.raf.xmp"), "edited again");
        std::fs::write(p("z.raf.xmp"), "first edits").unwrap();
        // Another photo's edits are where those of the second were.
        std::fs::write(p("2.raf.xmp"), "other").unwrap();
        let r = run(Op::Undo(many));
        assert!(r.is_error && r.message.contains("partly") && r.message.contains("its photo or edits"), "{}", r.message);
        let r = run(Op::Undo(one));
        assert!(!r.is_error, "{}", r.message);
        let mut names: Vec<String> = std::fs::read_dir(dir.join("a")).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["1.raf", "1.raf.xmp", "1_01.raf.xmp", "2.raf.xmp", "3.raf", "3.raf.xmp", "y.raf", "y.raf.xmp"]);
        assert_eq!([read(p("1.raf.xmp")), read(p("3.raf.xmp")), read(p("2.raf.xmp"))], ["edited again", "first edits", "other"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_taken_name_is_never_written_over() {
        let dir = fresh("taken");
        std::fs::write(dir.join("a/f"), "f").unwrap();
        std::fs::write(dir.join("b/f"), "other").unwrap();
        let e = fs::rename_new(&dir.join("a/f"), &dir.join("b/f")).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(read(dir.join("b/f")), "other");
        fs::rename_new(&dir.join("a/f"), &dir.join("b/g")).unwrap();
        // Only the letter case: on most Linux drives that is another file.
        #[cfg(target_os = "linux")]
        {
            std::fs::write(dir.join("b/G"), "big").unwrap();
            let r = run(Op::Rename { from: dir.join("b/g"), to: dir.join("b/G") });
            assert!(r.is_error, "{}", r.message);
            assert_eq!(read(dir.join("b/G")), "big");
        }
        #[cfg(windows)]
        fs::rename_new(&dir.join("b/g"), &dir.join("b/G")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn conflict_replace_all_and_undo() {
        let dir = std::env::temp_dir().join(format!("cb-conf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        for n in ["p.txt", "q.txt"] {
            std::fs::write(dir.join("a").join(n), "new").unwrap();
            std::fs::write(dir.join("b").join(n), "old").unwrap();
        }
        let ctrl = Arc::new(Ctrl {
            paused: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            answer: Mutex::new(None),
            cv: Condvar::new(),
            progress: Mutex::new(Progress::default()),
            last_repaint: AtomicU64::new(0),
        });
        // Answer the first question with "Replace, apply to all".
        let c2 = ctrl.clone();
        let answerer = std::thread::spawn(move || {
            let mut asked = 0;
            for _ in 0..500 {
                if c2.progress.lock().unwrap().conflict.is_some() {
                    asked += 1;
                    *c2.answer.lock().unwrap() = Some((Choice::Replace, true));
                    c2.cv.notify_all();
                    std::thread::sleep(Duration::from_millis(50));
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            asked
        });
        let ctx = egui::Context::default();
        let r = Worker { ctrl: &ctrl, ctx: &ctx, admin: Admin::NotAsked, replaced_running: false, tally: None }.run(Op::Copy {
            sources: vec![dir.join("a/p.txt"), dir.join("a/q.txt")],
            dest_dir: dir.join("b"),
        });
        assert_eq!(answerer.join().unwrap(), 1, "asked once");
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(std::fs::read_to_string(dir.join("b/q.txt")).unwrap(), "new");
        // Undo removes the copies and brings the replaced files back.
        let r = run(Op::Undo(r.undo.unwrap()));
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(std::fs::read_to_string(dir.join("b/p.txt")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(dir.join("b/q.txt")).unwrap(), "old");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copies_across_into_several_folders() {
        let dir = std::env::temp_dir().join(format!("cb-across-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (p, text) in [("l/a", "1"), ("l/sub/a", "2"), ("l/sub/new/x", "3"), ("l/old", "newer"), ("r/old", "older"), ("r/sub/kept", "4")] {
            let p = dir.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        let item = |p: &str, d: &str| (dir.join("l").join(p), dir.join("r").join(d));
        let op = || Op::CopyAcross { items: vec![item("a", ""), item("old", ""), item("sub/a", "sub"), item("sub/new", "sub")], to: dir.join("r") };
        let read = |p: &str| std::fs::read_to_string(dir.join("r").join(p)).unwrap_or_default();
        let r = answered(Choice::Skip, op());
        assert!(!r.is_error, "{}", r.message);
        assert_eq!([read("a"), read("old"), read("sub/a"), read("sub/new/x"), read("sub/kept")], ["1", "older", "2", "3", "4"]);
        let r = run(Op::Undo(r.undo.unwrap()));
        assert!(!r.is_error, "{}", r.message);
        assert_eq!([read("a"), read("old"), read("sub/a"), read("sub/new/x"), read("sub/kept")], ["", "older", "", "", "4"]);
        let r = answered(Choice::Replace, op());
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(read("old"), "newer");
        // A folder that came in the meantime stays as it is.
        std::fs::write(dir.join("r/sub/new/x"), "theirs").unwrap();
        let r = run(Op::CopyAcross { items: vec![item("sub/new", "sub")], to: dir.join("r") });
        assert!(r.is_error && read("sub/new/x") == "theirs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_takes_the_same_name_from_two_folders() {
        let dir = std::env::temp_dir().join(format!("cb-zip3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["a", "b"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
            std::fs::write(dir.join(d).join("cover.jpg"), d).unwrap();
        }
        let items = zip_items(&[dir.join("a/cover.jpg"), dir.join("b/cover.jpg")], &mut Vec::new(), |_, _| Ok(())).unwrap();
        assert_eq!(items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["cover.jpg", "cover (2).jpg"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn zip_keeps_times_modes_links_and_never_replaces() {
        let dir = std::env::temp_dir().join(format!("cb-zip2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/deep")).unwrap();
        std::fs::write(dir.join("a/deep/run.sh"), "#!/bin/sh\n").unwrap();
        std::fs::write(dir.join("b.txt"), "bee").unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        std::fs::File::options().write(true).open(dir.join("b.txt")).unwrap().set_modified(old).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.join("a/deep/run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
            std::os::unix::fs::symlink("deep/run.sh", dir.join("a/link")).unwrap();
        }
        // The name is taken by the time the zip is done: it gets another.
        std::fs::write(dir.join("Archive.zip"), "keep me").unwrap();
        let r = run(Op::Compress { sources: vec![dir.join("a"), dir.join("b.txt")], dest: dir.join("Archive.zip") });
        assert!(!r.is_error, "{}", r.message);
        let made = r.select.clone().unwrap();
        assert_ne!(made, dir.join("Archive.zip"));
        assert_eq!(std::fs::read_to_string(dir.join("Archive.zip")).unwrap(), "keep me");
        assert!(!std::fs::read_dir(&dir).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".part")));
        let out = dir.join("out");
        std::fs::create_dir(&out).unwrap();
        crate::archive::extract(&made, &out, &mut |_, _| Ok(())).unwrap();
        assert_eq!(std::fs::read_to_string(out.join("b.txt")).unwrap(), "bee");
        assert_eq!(std::fs::metadata(out.join("b.txt")).unwrap().modified().unwrap(), old);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(out.join("a/deep/run.sh")).unwrap().permissions().mode() & 0o777, 0o755);
            assert_eq!(std::fs::read_link(out.join("a/link")).unwrap(), Path::new("deep/run.sh"));
        }
        // Undo takes the new zip away and leaves the old file alone.
        let r = run(Op::Undo(r.undo.unwrap()));
        assert!(!r.is_error, "{}", r.message);
        assert!(!made.exists());
        assert!(dir.join("Archive.zip").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file that can't be read is named, and the rest is in the zip. With
    /// nothing else there is no zip.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn zip_without_a_locked_file() {
        let dir = std::env::temp_dir().join(format!("cb-zip-locked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(dir.join("a/fine.txt"), "fine").unwrap();
        #[cfg(windows)]
        let (locked, hold) = {
            use std::os::windows::fs::OpenOptionsExt;
            let p = dir.join("mem");
            std::fs::write(&p, "held").unwrap();
            let f = std::fs::File::options().read(true).write(true).share_mode(0).open(&p).unwrap();
            (p, f)
        };
        // Opens, but its first page can't be read, not even by root.
        #[cfg(target_os = "linux")]
        let locked = PathBuf::from("/proc/self/mem");
        let zip = dir.join("o.zip");
        let r = run(Op::Compress { sources: vec![locked.clone(), dir.join("a")], dest: zip.clone() });
        assert!(r.is_error && r.message.contains("mem: "), "{}", r.message);
        assert_eq!(r.select.as_deref(), Some(zip.as_path()));
        assert!(r.undo.is_some());
        crate::archive::extract(&zip, &dir.join("out"), &mut |_, _| Ok(())).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("out/a/fine.txt")).unwrap(), "fine");
        assert!(!dir.join("out/mem").exists());
        std::fs::remove_file(&zip).unwrap();
        let r = run(Op::Compress { sources: vec![locked], dest: zip.clone() });
        assert!(r.is_error && r.undo.is_none(), "{}", r.message);
        assert!(!zip.exists());
        assert!(!std::fs::read_dir(&dir).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".part")));
        // Windows can't delete the folder while the file is open.
        #[cfg(windows)]
        drop(hold);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn zip_roundtrip() {
        let dir = std::env::temp_dir().join(format!("cb-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/sub")).unwrap();
        std::fs::write(dir.join("src/a.txt"), "hello").unwrap();
        std::fs::write(dir.join("src/sub/b.txt"), "world").unwrap();
        let z = dir.join("out.zip");
        let r = run(Op::Compress { sources: vec![dir.join("src")], dest: z.clone() });
        assert!(!r.is_error, "{}", r.message);
        // One folder "src" inside "out.zip": to folder makes out/src.
        let r = run(Op::Extract { archive: z.clone(), parent: dir.clone(), here: false });
        assert!(r.undo.is_some());
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(std::fs::read_to_string(dir.join("out/src/sub/b.txt")).unwrap(), "world");
        // Here: "src" exists already, so the copy gets a new name.
        let r = run(Op::Extract { archive: z.clone(), parent: dir.clone(), here: true });
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(r.select.as_deref(), Some(dir.join("src - Copy").as_path()));
        assert_eq!(std::fs::read_to_string(dir.join("src - Copy/a.txt")).unwrap(), "hello");
        // No work folder is left behind.
        assert!(!std::fs::read_dir(&dir).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".circleback-extract")));
        // An archive holding a folder named like itself is not nested twice.
        let z2 = dir.join("src.zip");
        let r = run(Op::Compress { sources: vec![dir.join("src")], dest: z2.clone() });
        assert!(!r.is_error, "{}", r.message);
        let x = dir.join("x");
        std::fs::create_dir(&x).unwrap();
        std::fs::rename(&z2, x.join("src.zip")).unwrap();
        let r = run(Op::Extract { archive: x.join("src.zip"), parent: x.clone(), here: false });
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(std::fs::read_to_string(x.join("src/sub/b.txt")).unwrap(), "world");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
pub mod trash_fallback {
    use super::*;

    /// Through the network name of the drive; skipped where that is off limits.
    #[cfg(windows)]
    #[test]
    fn files_on_a_network_drive_go_to_our_bin() {
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("cb-far-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let far = d.display().to_string().trim_start_matches(r"\\?\").replacen(':', "$", 1);
        let far = PathBuf::from(format!(r"\\localhost\{far}"));
        if std::fs::read_dir(&far).is_ok() {
            let paths: Vec<PathBuf> = (0..120).map(|k| far.join(format!("{k}.txt"))).collect();
            paths.iter().for_each(|p| std::fs::write(p, "x").unwrap());
            let r = tests::run(Op::Trash { paths: paths.clone() });
            assert!(!r.is_error && r.no_trash.is_empty(), "{}", r.message);
            assert!(paths.iter().all(|p| !p.exists()));
            let root = crate::drivebin::root_for(&far).unwrap();
            let kept = crate::drivebin::list(&root).unwrap();
            assert!(paths.iter().all(|p| kept.iter().any(|k| k.from.as_ref() == Some(p))));
            assert!(crate::fs::entry_listed(&root.join(crate::drivebin::DIR)).unwrap().hidden);
            assert!(crate::drivebin::shares().contains(&root));
            let r = tests::run(Op::Undo(r.undo.unwrap()));
            assert!(!r.is_error, "{}", r.message);
            assert!(paths.iter().all(|p| p.exists()));
            // Read-only files, alone and in a folder, can be deleted from it.
            let sub = far.join("sub");
            std::fs::create_dir(&sub).unwrap();
            for p in [&paths[0], &sub.join("ro.txt")] {
                std::fs::write(p, "x").unwrap();
                let mut m = p.metadata().unwrap().permissions();
                m.set_readonly(true);
                std::fs::set_permissions(p, m).unwrap();
            }
            let r = tests::run(Op::Trash { paths: vec![paths[0].clone(), sub] });
            assert!(!r.is_error, "{}", r.message);
            let bin = |r: &OpResult| r.undo.iter().flat_map(|u| &u.steps).filter_map(|s| match s { UndoStep::FromBin { now, .. } => Some(now.clone()), _ => None }).collect::<Vec<_>>();
            let paths = bin(&r);
            assert_eq!(paths.len(), 2);
            let r = tests::run(Op::EmptyBin { paths: paths.clone(), sizes: Vec::new() });
            assert!(!r.is_error && paths.iter().all(|p| !p.exists()), "{}", r.message);
            let _ = std::fs::remove_dir(root.join(crate::drivebin::DIR));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A folder that stands for a drive without a Recycle Bin.
    pub fn no_bin_drive(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cb-ops-bin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let d = d.canonicalize().unwrap();
        crate::drivebin::DRIVE.with(|x| *x.borrow_mut() = Some(d.clone()));
        d
    }

    #[test]
    fn edits_move_to_their_photo_and_back() {
        let d = no_bin_drive("reunite");
        for (p, text) in [("a/1.xmp", "one"), ("a/2.xmp", "two"), ("a/3.xmp", "three"), ("b/2.xmp", "old two"), ("b/3.xmp", "old three"), ("a/4.raf.xmp", "four"), ("a/4.raf.dtdata", "masks"), ("b/4.raf.xmp", r#"<x darktable:history_end="0"/>"#)] {
            std::fs::create_dir_all(d.join(p).parent().unwrap()).unwrap();
            std::fs::write(d.join(p), text).unwrap();
        }
        let read = |p: &str| std::fs::read_to_string(d.join(p)).unwrap_or_default();
        let one = |n: &str, over| Beside { from: d.join("a").join(n), to: d.join("b").join(n), over };
        let r = tests::run(Op::Reunite { items: vec![one("1.xmp", false), one("2.xmp", true), one("3.xmp", false), one("4.raf.xmp", false)] });
        // What wasn't chosen over the others stays, and that is said.
        assert!(r.is_error && r.message.contains("already next to the photo"), "{}", r.message);
        assert_eq!((read("b/1.xmp"), read("b/2.xmp"), read("b/3.xmp"), read("a/3.xmp")), ("one".into(), "two".into(), "old three".into(), "three".into()));
        // One without edits makes room by itself, and darktable's masks come along.
        assert_eq!((read("b/4.raf.xmp"), read("b/4.raf.dtdata"), read("a/4.raf.dtdata")), ("four".into(), "masks".into(), String::new()));
        let mut binned: Vec<_> = crate::drivebin::list(&d).unwrap().iter().map(|k| k.from.clone().unwrap()).collect();
        binned.sort();
        assert_eq!(binned, [d.join("b/2.xmp"), d.join("b/4.raf.xmp")]);
        let r = tests::run(Op::Undo(r.undo.unwrap()));
        assert!(!r.is_error, "{}", r.message);
        assert_eq!((read("a/1.xmp"), read("a/2.xmp"), read("b/1.xmp"), read("b/2.xmp")), ("one".into(), "two".into(), String::new(), "old two".into()));
        assert_eq!((read("a/4.raf.xmp"), read("a/4.raf.dtdata"), read("b/4.raf.xmp").contains("history_end")), ("four".into(), "masks".into(), true));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_drive_without_a_recycle_bin_uses_ours() {
        let d = no_bin_drive("all");
        let paths: Vec<PathBuf> = (0..130).map(|k| d.join(format!("{k}.txt"))).collect();
        paths.iter().for_each(|p| std::fs::write(p, p.to_str().unwrap()).unwrap());
        let r = tests::run(Op::Trash { paths: paths.clone() });
        assert!(!r.is_error && r.no_trash.is_empty(), "{}", r.message);
        assert_eq!(r.message, "Moved to the CircleBack bin: 130 items");
        let kept = crate::drivebin::list(&d).unwrap();
        assert!(kept.len() == 130 && paths.iter().all(|p| !p.exists()));
        // One is put back although its name is taken by now, one deleted.
        let at = |p: &PathBuf| kept.iter().find(|k| k.from.as_ref() == Some(p)).unwrap().clone();
        std::fs::write(&paths[0], "new").unwrap();
        let back = tests::run(Op::PutBack { items: vec![at(&paths[0])] });
        assert!(!back.is_error && std::fs::read_to_string(&paths[0]).unwrap() == "new", "{}", back.message);
        assert_eq!(std::fs::read_to_string(back.select.unwrap()).unwrap(), paths[0].to_str().unwrap());
        assert!(!tests::run(Op::EmptyBin { paths: vec![at(&paths[1]).path], sizes: Vec::new() }).is_error);
        // Undo brings back the others and says which it can't.
        let u = tests::run(Op::Undo(r.undo.unwrap()));
        assert!(u.is_error && u.message.contains("1.txt"), "{}", u.message);
        assert!(paths[2..].iter().all(|p| std::fs::read_to_string(p).unwrap() == p.to_str().unwrap()));
        assert_eq!(std::fs::read_to_string(&paths[0]).unwrap(), "new");
        assert!(crate::drivebin::list(&d).unwrap().is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn without_our_bin_all_are_asked_about() {
        let d = no_bin_drive("none");
        // A file in its place: the bin can't be made.
        std::fs::write(d.join(crate::drivebin::DIR), "").unwrap();
        let paths: Vec<PathBuf> = (0..130).map(|k| d.join(format!("{k}.txt"))).collect();
        paths.iter().for_each(|p| std::fs::write(p, "x").unwrap());
        let mut r = tests::run(Op::Trash { paths: paths.clone() });
        r.no_trash.sort();
        let mut want = paths.clone();
        want.sort();
        assert_eq!(r.no_trash, want);
        assert!(!r.is_error && r.undo.is_none() && paths.iter().all(|p| p.exists()));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn reasons_are_counted_with_a_few_names() {
        let e = |k: std::io::ErrorKind| std::io::Error::new(k, "refused");
        let mut v: Vec<(String, std::io::Error)> = vec![("x.txt".into(), e(std::io::ErrorKind::NotFound))];
        v.extend((0..5).map(|k| (format!("{k}.zip"), e(std::io::ErrorKind::PermissionDenied))));
        assert_eq!(by_reason(&v), "5 items (refused): 0.zip, 1.zip, 2.zip, …; 1 item (no longer there): x.txt");
    }

    /// Run by hand as a normal user on a drive without a Trash:
    /// CB_TRASH_TEST=/mnt/vol/sub/f.txt cargo test -- --ignored no_trash
    #[test]
    #[ignore]
    fn no_trash_items_are_handed_back() {
        let p = PathBuf::from(std::env::var("CB_TRASH_TEST").unwrap());
        let r = tests::run(Op::Trash { paths: vec![p.clone()] });
        println!("message: {}", r.message);
        assert_eq!(r.no_trash, vec![p]);
        assert!(!r.is_error);
    }
}

#[cfg(test)]
mod side_by_side {
    use super::*;

    struct Run {
        ops: Ops,
        dir: PathBuf,
        ended: Vec<(u64, OpResult)>,
    }

    impl Run {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("cb-side-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for d in ["from", "to", "more"] {
                std::fs::create_dir_all(dir.join(d)).unwrap();
            }
            Run { ops: Ops::new(egui::Context::default()), dir, ended: Vec::new() }
        }

        fn file(&self, p: &str, text: &str) -> PathBuf {
            let p = self.dir.join(p);
            std::fs::write(&p, text).unwrap();
            p
        }

        fn is_there(&self, p: &str) -> bool {
            self.dir.join(p).symlink_metadata().is_ok()
        }

        /// A copy that stops half-way, at the question about a name that is taken.
        fn stuck(&mut self, name: &str) -> u64 {
            let src = self.file(&format!("from/{name}"), "new");
            self.file(&format!("to/{name}"), "old");
            let id = self.ops.submit(Op::Copy { sources: vec![src], dest_dir: self.dir.join("to") });
            for _ in 0..1000 {
                if self.ops.conflicts().any(|c| c.0 == id) {
                    return id;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("no question");
        }

        fn is_over(&mut self, id: u64, within: Duration) -> bool {
            let end = Instant::now() + within;
            loop {
                self.ended.extend(self.ops.poll());
                if self.ended.iter().any(|e| e.0 == id) {
                    return true;
                }
                if Instant::now() > end {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        #[track_caller]
        fn ends_well(&mut self, id: u64) {
            assert!(self.is_over(id, Duration::from_secs(20)), "still there");
            let r = &self.ended.iter().find(|e| e.0 == id).unwrap().1;
            assert!(!r.is_error, "{}", r.message);
        }

        #[track_caller]
        fn waits(&mut self, id: u64) {
            assert!(!self.is_over(id, Duration::from_millis(400)), "did not wait");
        }
    }

    impl Drop for Run {
        fn drop(&mut self) {
            self.ops.cancel_all();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn other_files_can_go_while_a_copy_runs() {
        let mut r = Run::new("free");
        let copy = r.stuck("film.mkv");
        let (a, b) = (r.file("to/a.txt", "a"), r.file("from/b.txt", "b"));
        let one = r.ops.submit(Op::DeletePermanently { paths: vec![a.clone()] });
        let two = r.ops.submit(Op::DeletePermanently { paths: vec![b.clone()] });
        let new = r.ops.submit(Op::NewFolder { path: r.dir.join("to/new") });
        for id in [one, two, new] {
            r.ends_well(id);
        }
        assert!(!a.exists() && !b.exists() && r.dir.join("to/new").is_dir());
        assert!(r.ops.active(copy));
        r.ops.answer(copy, Choice::KeepBoth, false);
        r.ends_well(copy);
        assert_eq!(std::fs::read_to_string(r.dir.join("to/film - Copy.mkv")).unwrap(), "new");
    }

    #[test]
    fn what_touches_the_same_files_waits_in_order() {
        let mut r = Run::new("wait");
        let copy = r.stuck("film.mkv");
        // The original, the folder it goes to, and what waits for those.
        let original = r.ops.submit(Op::DeletePermanently { paths: vec![r.dir.join("from/film.mkv")] });
        let folder = r.ops.submit(Op::Rename { from: r.dir.join("to"), to: r.dir.join("done") });
        let later = r.ops.submit(Op::NewFile { path: r.dir.join("done/x.txt") });
        for id in [original, folder, later] {
            r.waits(id);
        }
        assert!(r.dir.join("from/film.mkv").exists() && r.dir.join("to").exists());
        // One that waits can be cancelled at once.
        let cancelled = r.ops.submit(Op::DeletePermanently { paths: vec![r.dir.join("to")] });
        r.ops.cancel(cancelled);
        r.ends_well(cancelled);
        r.ops.answer(copy, Choice::KeepBoth, false);
        for id in [copy, original, folder, later] {
            r.ends_well(id);
        }
        assert!(!r.dir.join("from/film.mkv").exists());
        assert_eq!(std::fs::read_to_string(r.dir.join("done/film - Copy.mkv")).unwrap(), "new");
        assert!(r.dir.join("done/x.txt").exists());
    }

    #[test]
    fn questions_and_pauses_hold_up_no_other_copy() {
        let mut r = Run::new("many");
        let stuck: Vec<u64> = (0..MOST_HEAVY + 1).map(|i| r.stuck(&format!("{i}.bin"))).collect();
        assert_eq!(r.ops.conflicts().count(), stuck.len());
        let src = r.file("more/x.bin", "x");
        let id = r.ops.submit(Op::Copy { sources: vec![src], dest_dir: r.dir.join("to") });
        r.ends_well(id);
    }

    /// Many small jobs at once, all into and out of the same folders.
    #[test]
    fn nothing_is_lost_in_a_crowd() {
        let mut r = Run::new("crowd");
        let mut ids = Vec::new();
        for i in 0..60 {
            let p = r.file(&format!("from/{i}.txt"), &i.to_string());
            let same = r.dir.join(format!("more/{i}"));
            std::fs::create_dir(&same).unwrap();
            std::fs::write(same.join("same.txt"), i.to_string()).unwrap();
            ids.push(r.ops.submit(Op::Copy { sources: vec![p.clone()], dest_dir: r.dir.join("to") }));
            ids.push(r.ops.submit(Op::Trash { paths: vec![p] }));
            ids.push(r.ops.submit(Op::Compress { sources: vec![same], dest: r.dir.join("to/all.zip") }));
        }
        for id in ids {
            r.ends_well(id);
        }
        for i in 0..60 {
            assert_eq!(std::fs::read_to_string(r.dir.join(format!("to/{i}.txt"))).unwrap(), i.to_string());
            assert!(!r.dir.join(format!("from/{i}.txt")).exists());
        }
        let names: Vec<_> = std::fs::read_dir(r.dir.join("to")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), 120, "{names:?}");
        // All of it comes back.
        let undo: Vec<UndoEntry> = r.ended.drain(..).filter_map(|e| e.1.undo).filter(|u| matches!(u.steps[..], [UndoStep::Restore(_)])).collect();
        assert_eq!(undo.len(), 60);
        let ids: Vec<u64> = undo.into_iter().map(|u| r.ops.submit(Op::Undo(u))).collect();
        for id in ids {
            r.ends_well(id);
        }
        assert_eq!(std::fs::read_to_string(r.dir.join("from/59.txt")).unwrap(), "59");
    }

    /// On Windows a watched folder inside kept the whole folder from going:
    /// "access is denied", from our own watch.
    #[test]
    fn folders_we_watch_can_go() {
        let mut r = Run::new("watched");
        let w = r.ops.watches();
        w.set_watcher(notify::recommended_watcher(|_| {}).ok());
        for d in ["shop/sub/deep", "old/sub"] {
            std::fs::create_dir_all(r.dir.join(d)).unwrap();
        }
        for d in ["", "shop", "shop/sub", "shop/sub/deep", "old", "old/sub"] {
            w.watch(&r.dir.join(d));
        }
        assert!(w.is_watched(&r.dir.join("shop/sub/deep")));
        let id = r.ops.submit(Op::Rename { from: r.dir.join("old"), to: r.dir.join("new") });
        r.ends_well(id);
        assert!(r.is_there("new/sub") && !r.is_there("old"));
        // A real recycling needs a desktop on Linux.
        let shop = vec![r.dir.join("shop")];
        let id = r.ops.submit(if cfg!(windows) { Op::Trash { paths: shop } } else { Op::DeletePermanently { paths: shop } });
        r.ends_well(id);
        assert!(!r.is_there("shop"));
        assert!(w.is_watched(&r.dir.join("")));
        let _ = std::fs::remove_dir_all(&r.dir);
    }
}
