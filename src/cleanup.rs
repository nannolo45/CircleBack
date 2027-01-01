//! The scan behind the Clean up page: one walk over the chosen drives, and
//! what it finds put into groups (duplicates, large files, old downloads...).
//! Each file lands in the first group that claims it.
//!
//! Scanning never changes anything. What may be suggested is kept narrow on
//! purpose: system folders, programs, app data and hidden folders are not even
//! looked into, and files that belong to a program or a project are only ever
//! shown as large files, never as copies or leftovers.

use crate::cleanup_memory::{Memory, Now};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const MB: u64 = 1024 * 1024;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
pub const LARGE: u64 = 100 * MB;
/// Smaller copies are not worth anyone's time.
const DUPE_MIN: u64 = 256 * 1024;
const OLD_DAYS: u32 = 90;
const SHOT_DAYS: u32 = 30;
/// An unfinished download may still be picked up again for a while.
const LEFTOVER_DAYS: u32 = 7;
/// How much of both ends of a file is compared before reading all of it.
const SAMPLE: usize = 64 * 1024;
/// From this size on, parts from the middle are compared too. All of a file is
/// only read before one of the copies goes, see [`still_true`].
const MIDDLE_FROM: u64 = 16 * MB;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    /// What is in the Recycle Bin.
    Trash,
    /// The temporary folder of the user's programs.
    Temp,
    /// Small pictures other programs keep for their file lists.
    Thumbs,
    Duplicates,
    Large,
    OldDownloads,
    Installers,
    Leftovers,
    RawJpg,
    /// Edits (XMP) whose photo is in another folder.
    Sidecars,
    Screenshots,
    Empty,
}

impl Kind {
    pub const ALL: [Kind; 12] = [
        Kind::Trash,
        Kind::Temp,
        Kind::Thumbs,
        Kind::Duplicates,
        Kind::Large,
        Kind::OldDownloads,
        Kind::Installers,
        Kind::Leftovers,
        Kind::RawJpg,
        Kind::Sidecars,
        Kind::Screenshots,
        Kind::Empty,
    ];

    /// Can go for good without looking at each item. The other groups are
    /// reviewed, and go to the Recycle Bin.
    pub fn safe(self) -> bool {
        matches!(self, Kind::Trash | Kind::Temp | Kind::Thumbs)
    }

    /// Its files are compared with those that stay before they go.
    pub fn compared(self) -> bool {
        matches!(self, Kind::Duplicates | Kind::RawJpg)
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Trash if cfg!(windows) => tr!("Recycle Bin"),
            Kind::Trash => tr!("Trash"),
            Kind::Temp => tr!("Temporary files of programs"),
            Kind::Thumbs => tr!("Saved thumbnails"),
            Kind::Duplicates => tr!("Duplicates"),
            Kind::Large => tr!("Large files"),
            Kind::OldDownloads => tr!("Old downloads"),
            Kind::Installers => tr!("Installers"),
            Kind::Leftovers => tr!("Unfinished downloads"),
            Kind::RawJpg => tr!("JPGs of raw photos"),
            Kind::Sidecars => tr!("Edits without their photo (XMP)"),
            Kind::Screenshots => tr!("Old screenshots"),
            Kind::Empty => tr!("Empty folders"),
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Kind::Trash => tr!("Everything you deleted earlier. It can't be brought back after this."),
            Kind::Temp => tr!("Left behind by programs and not touched for a day or more"),
            Kind::Thumbs => tr!("They are made again when needed"),
            Kind::Duplicates => tr!("Extra copies of a file that stays. Size and parts of the contents match; the rest is compared before a copy is removed."),
            Kind::Large => tr!("Files of 100 MB or more"),
            Kind::OldDownloads => tr!("In Downloads for more than 90 days"),
            Kind::Installers => tr!("Setup files and packages, usually not needed after installing"),
            Kind::Leftovers => tr!("Parts of downloads and temporary files, older than a week"),
            Kind::RawJpg => tr!("The same shot is there as a raw file. The pictures are compared before a JPG is removed."),
            Kind::Sidecars => tr!("XMP files whose photo is in another folder. They move next to it. Nothing is deleted."),
            Kind::Screenshots => tr!("Screenshots and screen recordings older than 30 days"),
            Kind::Empty => tr!("Folders with nothing in them, at any depth"),
        }
    }
}

/// The file that stays when a copy goes.
#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    pub path: PathBuf,
    /// It is the raw file of a JPG, and so not the same byte for byte.
    pub raw: Option<u64>,
    pub modified: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub path: PathBuf,
    /// What to call it (a deleted item has another name in the Recycle Bin).
    pub name: String,
    pub is_dir: bool,
    pub bytes: u64,
    pub modified: Option<SystemTime>,
    pub ticked: bool,
    /// For a duplicate: the copy that stays.
    pub keep: Option<Kept>,
    /// Part of a program, game or project.
    pub managed: bool,
    /// Its id in the Recycle Bin.
    pub trash_id: Option<OsString>,
    /// The photo that stays has other edits (XMP) than this one, or, for edits
    /// without their photo, there are others next to it.
    pub clash: bool,
    /// The user knows that, and chose.
    pub decided: bool,
}

impl Item {
    /// Whether it can be ticked, by itself or together with many others.
    pub fn can_go(&self, kind: Kind, many: bool) -> bool {
        kind != Kind::Sidecars || self.keep.is_some() && !(many && self.clash)
    }
}

#[derive(Clone, Debug)]
pub struct Group {
    pub kind: Kind,
    pub items: Vec<Item>,
}

impl Group {
    pub fn bytes(&self) -> u64 {
        self.items.iter().map(|i| i.bytes).sum()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub groups: Vec<Group>,
    /// Files looked at.
    pub files: usize,
    /// Folders that could not be read.
    pub unread: usize,
    /// Stopped before the end: there may be more.
    pub stopped: bool,
    pub trace: Trace,
}

/// How a scan went, for the log.
#[derive(Clone, Debug, Default)]
pub struct Trace {
    pub started: Option<SystemTime>,
    /// The step it ended in, and how long each took.
    pub step: Step,
    pub took: Vec<Duration>,
    /// Files and bytes looked at for duplicates, for each of the drives.
    pub pool: Vec<(usize, u64)>,
    /// Files that share their size with another, how many of those were read,
    /// and how many of these have the same ends as another.
    pub same_size: usize,
    pub read: usize,
    /// Those of them that an earlier scan had read already.
    pub remembered: usize,
    pub same_ends: usize,
    /// Files left out because they are another one under a second path.
    pub same_file: usize,
    /// Some of those: both paths.
    pub same_file_paths: Vec<(PathBuf, PathBuf)>,
    /// Raw photos and JPGs seen, JPGs with the name of a raw photo, and those of
    /// the same shot.
    pub raws: usize,
    pub jpgs: usize,
    pub jpg_names: usize,
    pub jpg_shots: usize,
    /// Edits (XMP) without their photo, and those of them that are the same as
    /// what lies next to it.
    pub sidecars: usize,
    pub sidecars_same: usize,
    /// When edits that differ were changed, by the path of the photo.
    pub edits: HashMap<PathBuf, SystemTime>,
    /// Not removed, because the full comparison found a difference.
    pub left_alone: Vec<PathBuf>,
    /// What is known about the files listed as copies, and those that stay.
    pub prints: HashMap<PathBuf, Print>,
}

/// What a file was recognised by.
#[derive(Clone, Copy, Debug, Default)]
pub struct Print {
    /// Which file on which disk it is, as far as the drive says.
    pub id: Option<(u64, u64)>,
    pub ends: Hash,
    pub middle: Option<Hash>,
    /// The later of changed and created.
    pub touched: Option<SystemTime>,
}

impl Report {
    pub fn group(&self, k: Kind) -> Option<&Group> {
        self.groups.iter().find(|g| g.kind == k)
    }

    pub fn group_mut(&mut self, k: Kind) -> Option<&mut Group> {
        self.groups.iter_mut().find(|g| g.kind == k)
    }

    /// Put `items` in the place of the group of this kind.
    pub fn set(&mut self, kind: Kind, items: Vec<Item>) {
        self.groups.retain(|g| g.kind != kind);
        if !items.is_empty() {
            self.groups.push(Group { kind, items });
            self.groups.sort_by_key(|g| Kind::ALL.iter().position(|k| *k == g.kind));
        }
    }

    /// Take out the items at `paths`, wherever they are listed. A copy whose
    /// kept file is gone is no copy any more and leaves the list too.
    /// Returns what was at `paths`.
    pub fn take(&mut self, paths: &HashSet<PathBuf>) -> Vec<(Kind, Item)> {
        let mut out = Vec::new();
        for g in &mut self.groups {
            let kind = g.kind;
            g.items.retain(|i| {
                if paths.contains(&i.path) {
                    out.push((kind, i.clone()));
                    return false;
                }
                !i.keep.as_ref().is_some_and(|k| paths.contains(&k.path))
            });
        }
        self.groups.retain(|g| !g.items.is_empty());
        out
    }

    /// Put items back (their files returned with Undo).
    pub fn put_back(&mut self, kind: Kind, item: Item) {
        match self.group_mut(kind) {
            Some(g) if g.items.iter().any(|i| i.path == item.path) => {}
            Some(g) => {
                g.items.push(item);
                g.items.sort_by_key(|i| std::cmp::Reverse(i.bytes));
            }
            None => self.set(kind, vec![item]),
        }
    }

    /// Of the sets of copies these files belong to, keep the ones in their folder
    /// instead. What stayed so far is listed, and not ticked.
    pub fn keep_these(&mut self, paths: &HashSet<PathBuf>) {
        let Some(g) = self.group_mut(Kind::Duplicates) else { return };
        // The file that stays now, and the one that is to stay.
        let mut change: HashMap<PathBuf, Kept> = HashMap::new();
        for i in g.items.iter_mut().filter(|i| paths.contains(&i.path)) {
            let Some(old) = i.keep.clone() else { continue };
            // Two copies of a set in one folder: the first is enough.
            if old.path.parent() == i.path.parent() || change.contains_key(&old.path) {
                continue;
            }
            change.insert(old.path.clone(), Kept { path: i.path.clone(), raw: None, modified: i.modified });
            i.name = file_name(&old.path);
            (i.path, i.modified, i.ticked) = (old.path, old.modified, false);
        }
        for i in &mut g.items {
            if let Some(new) = i.keep.as_ref().and_then(|k| change.get(&k.path)) {
                i.keep = Some(new.clone());
                i.decided = false;
            }
        }
    }

    /// The user decided: in each set of copies with one of `paths` that one
    /// stays, and the others are ticked. Returns how many sets that were.
    pub fn stay(&mut self, paths: &HashSet<PathBuf>) -> usize {
        let Some(g) = self.group_mut(Kind::Duplicates) else { return 0 };
        // The file that stays now, and the one that is to stay. Where several of
        // a set are among `paths`, rather no change, then the first.
        let mut to: HashMap<PathBuf, Kept> = HashMap::new();
        for i in &g.items {
            let Some(k) = &i.keep else { continue };
            if paths.contains(&k.path) {
                to.insert(k.path.clone(), k.clone());
            } else if paths.contains(&i.path) {
                to.entry(k.path.clone()).or_insert_with(|| Kept { path: i.path.clone(), raw: None, modified: i.modified });
            }
        }
        // Choosing one photo, and knowing that their edits differ, decides about
        // those too. Choosing a folder for many does not.
        let clash: HashSet<PathBuf> = g.items.iter().filter(|i| i.clash).filter_map(|i| i.keep.as_ref()).map(|k| k.path.clone()).collect();
        for i in &mut g.items {
            let Some(old) = i.keep.clone() else { continue };
            let Some(new) = to.get(&old.path) else { continue };
            i.decided = paths.len() == 1 && clash.contains(&old.path);
            if i.path == new.path {
                i.name = file_name(&old.path);
                (i.path, i.modified) = (old.path, old.modified);
            }
            i.keep = Some(new.clone());
            // Two in the chosen folder: which of them goes was not asked.
            i.ticked = !paths.contains(&i.path);
        }
        to.len()
    }

    /// Of a set of copies, keep the one at `path` instead.
    pub fn keep_instead(&mut self, path: &Path) {
        let Some(g) = self.group_mut(Kind::Duplicates) else { return };
        let Some(new) = g.items.iter().find(|i| i.path == path).map(|i| Kept { path: i.path.clone(), raw: None, modified: i.modified }) else { return };
        let Some(old) = g.items.iter().find(|i| i.path == path).and_then(|i| i.keep.clone()) else { return };
        let clash = g.items.iter().any(|i| i.clash && i.keep.as_ref() == Some(&old));
        for i in g.items.iter_mut().filter(|i| i.keep.as_ref() == Some(&old)) {
            i.decided = clash;
            if i.path == path {
                i.path = old.path.clone();
                i.name = file_name(&old.path);
                i.modified = old.modified;
            }
            i.keep = Some(new.clone());
        }
    }
}

/// The steps of a scan, in order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Debug, Default)]
pub enum Step {
    /// Going through the folders.
    #[default]
    Listing,
    /// Reading both ends of files of the same size.
    Sampling,
    /// Reading parts from the middle of large files that still look like
    /// copies; before copies go, reading them from start to end.
    Comparing,
}

/// The work on one drive in the current step. The drives work side by side.
#[derive(Default)]
struct Lane {
    /// In folders, files or bytes, as the step has it.
    done: AtomicU64,
    /// While listing this is an estimate that changes.
    total: AtomicU64,
    folder: Mutex<PathBuf>,
}

impl Lane {
    fn at(&self, folder: &Path) {
        if let Ok(mut f) = self.folder.try_lock() {
            folder.clone_into(&mut f);
        }
    }
}

struct Stage {
    step: Step,
    since: Instant,
    lanes: Vec<Lane>,
}

/// How far a scan is.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub step: Step,
    /// Time spent on this step.
    pub spent: Duration,
    /// What the step still needs, going by its speed so far. None while there is
    /// too little to go by.
    pub left: Option<Duration>,
    /// Where it is, on the drive that takes longest.
    pub folder: PathBuf,
}

/// What a running scan shows, and how to stop it.
#[derive(Default)]
pub struct Progress {
    pub files: AtomicUsize,
    pub stop: AtomicBool,
    /// The step it was in when it was stopped.
    stopped_in: OnceLock<Step>,
    stages: [OnceLock<Stage>; 3],
}

impl Progress {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// End it early.
    pub fn stop(&self) {
        self.stopped_in.get_or_init(|| self.status().step);
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Begin a step, with the work each drive has in it.
    fn begin(&self, step: Step, totals: impl IntoIterator<Item = u64>) -> &[Lane] {
        let lanes = totals.into_iter().map(|t| Lane { total: AtomicU64::new(t), ..Lane::default() }).collect();
        &self.stages[step as usize].get_or_init(|| Stage { step, since: Instant::now(), lanes }).lanes
    }

    /// The work of a step that has begun.
    fn lanes(&self, step: Step) -> &[Lane] {
        self.stages[step as usize].get().map_or(&[], |s| &s.lanes)
    }

    pub fn status(&self) -> Status {
        let Some(stage) = self.stages.iter().rev().find_map(OnceLock::get) else {
            return Status { step: Step::Listing, spent: Duration::ZERO, left: None, folder: PathBuf::new() };
        };
        let spent = stage.since.elapsed();
        // The drives work at the same time: the slowest one decides.
        let mut slowest: Option<(f64, &Lane)> = None;
        for l in &stage.lanes {
            let (done, total) = (l.done.load(Ordering::Relaxed), l.total.load(Ordering::Relaxed));
            let left = match total.saturating_sub(done) {
                0 => 0.0,
                _ if done == 0 => f64::INFINITY,
                more => spent.as_secs_f64() * more as f64 / done as f64,
            };
            if slowest.is_none_or(|(s, _)| left > s) {
                slowest = Some((left, l));
            }
        }
        let folder = slowest.and_then(|(_, l)| l.folder.lock().ok().map(|f| f.clone())).unwrap_or_default();
        let left = slowest.and_then(|(s, _)| Duration::try_from_secs_f64(s).ok()).filter(|_| spent >= WARM_UP);
        Status { step: stage.step, spent, left, folder }
    }
}

/// The first moments of a step say little about the rest of it.
const WARM_UP: Duration = Duration::from_secs(4);

/// Turns the estimates of a running scan into something calm enough to read:
/// the time left moves slowly, and the bar never goes back within a step.
#[derive(Default)]
pub struct Clock {
    step: Step,
    /// The time left in seconds, and when that was.
    left: Option<(f64, Instant)>,
    pub fraction: f32,
}

impl Clock {
    pub fn update(&mut self, s: &Status, now: Instant) -> Option<Duration> {
        if s.step != self.step {
            *self = Clock { step: s.step, ..Clock::default() };
        }
        let left = self.calm(s.left?.as_secs_f64(), s.spent.as_secs_f64(), now);
        Duration::try_from_secs_f64(left).ok()
    }

    /// The same for any work: `raw` seconds left by the latest estimate, after
    /// `spent`.
    pub fn calm(&mut self, raw: f64, spent: f64, now: Instant) -> f64 {
        let left = match self.left {
            None => raw,
            Some((old, at)) => {
                let dt = now.saturating_duration_since(at).as_secs_f64();
                // Half of a change shows after about five seconds.
                let keep = 0.5f64.powf(dt / 5.0);
                (old - dt).max(0.0) * keep + raw * (1.0 - keep)
            }
        };
        self.left = Some((left, now));
        self.fraction = self.fraction.max((spent / (spent + left)).min(0.99) as f32);
        left
    }
}

/// Where to look.
#[derive(Clone, Debug, Default)]
pub struct Places {
    /// The chosen drives.
    pub roots: Vec<PathBuf>,
    /// Every drive: one mounted inside another is only entered when chosen.
    pub drives: Vec<PathBuf>,
    /// Those on another computer: there each question takes long to answer, but
    /// several can be asked at once.
    pub network: Vec<PathBuf>,
    pub home: Option<PathBuf>,
    pub downloads: Option<PathBuf>,
    /// Desktop, Documents, Pictures...: never suggested for being empty.
    pub known: Vec<PathBuf>,
    pub desktop: Option<PathBuf>,
    pub temp: Option<PathBuf>,
    pub thumbs: Option<PathBuf>,
    pub trash: bool,
}

impl Places {
    pub fn system(roots: Vec<PathBuf>, drives: Vec<PathBuf>) -> Self {
        use crate::shell::{Special, known_folder};
        let temp = std::env::var_os("LOCALAPPDATA").filter(|_| cfg!(windows)).map(|d| PathBuf::from(d).join("Temp"));
        let home = known_folder(Special::Home);
        let thumbs = if cfg!(target_os = "linux") {
            std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| home.as_ref().map(|h| h.join(".cache")))
                .map(|c| c.join("thumbnails"))
        } else {
            None
        };
        Self {
            roots,
            drives,
            network: Vec::new(),
            downloads: known_folder(Special::Downloads),
            known: Special::ALL.into_iter().filter_map(known_folder).collect(),
            desktop: known_folder(Special::Desktop),
            home,
            temp,
            thumbs,
            trash: true,
        }
    }

    /// The drive `p` is on: the closest one above it.
    fn drive_of(&self, p: &Path) -> Option<&PathBuf> {
        self.drives.iter().chain(&self.roots).filter(|d| p.starts_with(d)).max_by_key(|d| d.components().count())
    }

    /// The home folder, or one of Documents, Pictures...
    fn is_known(&self, dir: &Path) -> bool {
        Some(dir) == self.home.as_deref() || self.known.iter().any(|k| k == dir)
    }

    /// How many files of a drive to read a bit of at the same time.
    fn sampling_threads(&self, drive: usize) -> usize {
        if self.network.contains(&self.roots[drive]) { NETWORK_THREADS } else { 4 }
    }

    /// Whether `p` is on one of the chosen drives.
    fn covers(&self, p: &Path) -> bool {
        self.drive_of(p).is_some_and(|d| self.roots.contains(d))
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Photo {
    #[default]
    No,
    Raw,
    Jpg,
    /// Edits (XMP) whose photo is not in the same folder.
    Edits,
    /// Perhaps such: there is a JPG of that name.
    EditsMaybe,
}

impl Photo {
    fn edits(self) -> bool {
        matches!(self, Photo::Edits | Photo::EditsMaybe)
    }
}

#[derive(Default)]
struct File {
    path: PathBuf,
    /// Which of the chosen drives it is on.
    drive: usize,
    size: u64,
    modified: Option<SystemTime>,
    /// The later of changed and created: a file unpacked or copied today can
    /// carry an old date.
    touched: Option<SystemTime>,
    managed: bool,
    downloads: bool,
    shots: bool,
    photo: Photo,
}

impl File {
    fn now(&self) -> Now<'_> {
        Now { path: &self.path, size: self.size, modified: self.modified, touched: self.touched }
    }
}

#[derive(Clone, Copy, Default)]
struct Inside {
    depth: usize,
    managed: bool,
    downloads: bool,
    shots: bool,
}

/// Folders at the top of a Windows drive that belong to Windows or programs.
const WINDOWS_TOP: [&str; 17] = [
    "windows",
    "windows.old",
    "program files",
    "program files (x86)",
    "program files (arm)",
    "programdata",
    "$recycle.bin",
    "system volume information",
    "recovery",
    "perflogs",
    "msocache",
    "boot",
    "efi",
    "windowsapps",
    "$winreagent",
    "$windows.~bt",
    "$windows.~ws",
];
/// The same for a Linux system.
const LINUX_TOP: [&str; 23] = [
    "bin", "boot", "dev", "efi", "etc", "lib", "lib32", "lib64", "libx32", "lost+found", "media", "mnt", "nix", "opt", "ostree", "proc", "root", "run",
    "sbin", "snap", "sys", "tmp", "usr",
];
/// What network storage (Synology, QNAP, Samba, macOS) keeps for itself on its
/// drives: recycle bins, snapshots, thumbnails. What lies in the bin was deleted
/// already, and must not count as the copy that stays.
const STORAGE_DIRS: [&str; 15] = [
    ".circleback-bin",
    ".recycle",
    ".recycle.bin",
    "#recycle",
    "#snapshot",
    "@recycle",
    "@recently-snapshot",
    "@eadir",
    "@tmp",
    "@sharebin",
    "~snapshot",
    "$recycle.bin",
    "recycler",
    "network trash folder",
    "temporary items",
];
/// Folders of games and programs, wherever they are.
const PROGRAM_DIRS: [&str; 9] =
    ["steamapps", "steamlibrary", "xboxgames", "epic games", "gog games", "gog galaxy", "riot games", "node_modules", "__pycache__"];
/// A folder with one of these inside is a project.
const PROJECT_MARKS: [&str; 6] = [".git", ".svn", ".hg", "cargo.toml", "package.json", "cmakelists.txt"];
/// Folders that are one document to their program (photo libraries, catalogs).
const BUNDLES: [&str; 8] = ["lrdata", "lrlibrary", "photoslibrary", "app", "sparsebundle", "fcpbundle", "cocatalog", "cosessiondb"];
pub const RAW: [&str; 14] = ["dng", "raf", "cr2", "cr3", "nef", "arw", "orf", "rw2", "pef", "srw", "x3f", "3fr", "nrw", "raw"];
const LEFTOVER: [&str; 6] = ["crdownload", "partial", "opdownload", "aria2", "tmp", "temp"];
/// These also have other uses, and are only leftovers in Downloads.
const LEFTOVER_DOWNLOADS: [&str; 2] = ["part", "download"];
const PACKAGES: [&str; 10] = ["msi", "msix", "msixbundle", "appx", "appxbundle", "dmg", "deb", "rpm", "apk", "flatpakref"];
/// What systems and tools call their screenshot folders.
const SHOT_DIRS: [&str; 10] = [
    "screenshots",
    "screen recordings",
    "screencasts",
    "bildschirmfotos",
    "bildschirmaufnahmen",
    "schermate",
    "registrazioni schermo",
    "снимки экрана",
    "записи экрана",
    "captures",
];
const SHOT_EXT: [&str; 9] = ["png", "jpg", "jpeg", "webp", "mp4", "webm", "mkv", "gif", "avif"];

fn file_name(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

fn ext_of(name: &str) -> String {
    name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map(|(_, e)| e.to_lowercase()).unwrap_or_default()
}

fn older(t: Option<SystemTime>, days: u32, now: SystemTime) -> bool {
    t.and_then(|t| now.duration_since(t).ok()).is_some_and(|d| d > DAY * days)
}

/// Kept in the cloud only (OneDrive and the like): it takes no space here, and
/// reading it would download it.
#[cfg(windows)]
pub(crate) fn online_only(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    m.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

#[cfg(not(windows))]
pub(crate) fn online_only(_m: &std::fs::Metadata) -> bool {
    false
}

#[cfg(windows)]
fn hidden(name: &str, m: Option<&std::fs::Metadata>) -> bool {
    use std::os::windows::fs::MetadataExt;
    // Hidden or system, or a tool's own folder (".cargo", ".gradle").
    name.starts_with('.') || m.is_none_or(|m| m.file_attributes() & 0x6 != 0)
}

#[cfg(not(windows))]
fn hidden(name: &str, _m: Option<&std::fs::Metadata>) -> bool {
    name.starts_with('.')
}

struct Walk<'a> {
    places: &'a Places,
    /// Mounted inside a drive, and not to be entered from it.
    apart: &'a HashSet<PathBuf>,
    progress: &'a Progress,
    lane: &'a Lane,
    drive: usize,
    root: PathBuf,
    /// The drive holds a Linux system.
    linux: bool,
}

/// A folder that was found. `parent` always comes before it in the list.
struct Folder {
    path: PathBuf,
    parent: Option<usize>,
    at: Inside,
    /// Nothing in it but folders. Only known once it was looked at.
    bare: bool,
}

/// The folders of a drive while they are gone through.
#[derive(Default)]
struct Queue {
    folders: Vec<Folder>,
    waiting: Vec<usize>,
    /// Folders being read right now.
    busy: usize,
    taken: usize,
    random: u64,
    levels: Vec<Level>,
    unread: usize,
}

/// The folders found at one depth.
#[derive(Clone, Copy, Default)]
struct Level {
    read: usize,
    waiting: usize,
    /// Folders found in those that were read.
    inside: usize,
}

impl Queue {
    fn add(&mut self, f: Folder) {
        let d = f.at.depth;
        if self.levels.len() <= d {
            self.levels.resize(d + 1, Level::default());
        }
        self.levels[d].waiting += 1;
        self.waiting.push(self.folders.len());
        self.folders.push(f);
    }

    /// The next folder to read. Mostly one near the last, which is quick on a
    /// spinning disk; every fourth is any one of them, so that all parts of the
    /// drive soon have a say in how much there is.
    fn next(&mut self) -> Option<usize> {
        let last = self.waiting.len().checked_sub(1)?;
        self.taken += 1;
        if self.taken.is_multiple_of(4) {
            self.random = self.random.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            self.waiting.swap((self.random >> 33) as usize % (last + 1), last);
        }
        self.waiting.pop()
    }

    fn read(&mut self, depth: usize, inside: usize) {
        let l = &mut self.levels[depth];
        l.waiting -= 1;
        l.read += 1;
        l.inside += inside;
    }

    /// Folders read, and how many there will be in the end, if those not looked
    /// at yet hold as many others as those at the same depth did.
    fn estimate(&self) -> (u64, u64) {
        let (mut below, mut left, mut read) = (1.0, 0.0, 0);
        for l in self.levels.iter().rev() {
            below = 1.0 + (l.inside as f64 + 0.5) / (l.read as f64 + 1.0) * below;
            left += l.waiting as f64 * below;
            read += l.read as u64;
        }
        (read, read + left as u64)
    }

    /// The outermost folders with nothing in them but empty folders.
    fn empty(&self, places: &Places, root: &Path) -> Vec<PathBuf> {
        let mut empty: Vec<bool> = self.folders.iter().map(|f| f.bare).collect();
        for k in (0..empty.len()).rev() {
            if let Some(p) = self.folders[k].parent {
                empty[p] &= empty[k];
            }
        }
        let mut out = Vec::new();
        let mut listed = vec![false; empty.len()];
        for (k, f) in self.folders.iter().enumerate() {
            listed[k] = f.parent.is_some_and(|p| listed[p]);
            if listed[k] || !empty[k] || f.at.managed || f.at.depth == 0 || places.is_known(&f.path) {
                continue;
            }
            // Folders right on a drive or in the home folder are there for a reason.
            if f.path.parent().is_some_and(|p| p != root && Some(p) != places.home.as_deref()) {
                listed[k] = true;
                out.push(f.path.clone());
            }
        }
        out
    }
}

/// What was found on a drive.
#[derive(Default)]
struct Found {
    files: Vec<File>,
    empty: Vec<PathBuf>,
    unread: usize,
}

impl Walk<'_> {
    fn enters(&self, path: &Path, name: &str, depth: usize) -> bool {
        let n = name.to_lowercase();
        let top = depth == 0 && (WINDOWS_TOP.contains(&n.as_str()) || self.linux && LINUX_TOP.contains(&n.as_str()));
        // "var" holds the home folders on some systems: see `scan`.
        let var = depth == 0 && self.linux && n == "var";
        !top && !var && n != "appdata" && !STORAGE_DIRS.contains(&n.as_str()) && !self.apart.contains(path)
    }

    /// Everything on the drive, read by `workers` threads.
    fn drive(&self, workers: usize) -> Found {
        let queue = Mutex::new(Queue::default());
        let more = Condvar::new();
        {
            let mut q = queue.lock().unwrap();
            q.add(Folder { path: self.root.clone(), parent: None, at: Inside::default(), bare: false });
            // Fedora's image-based editions keep the home folders in /var/home.
            let homes = self.root.join("var/home");
            if self.linux && homes.is_dir() {
                q.add(Folder { path: homes, parent: None, at: Inside { depth: 1, ..Inside::default() }, bare: false });
            }
        }
        let work = || {
            let mut files = Vec::new();
            let mut q = queue.lock().unwrap();
            loop {
                if self.progress.stopped() {
                    break;
                }
                let Some(k) = q.next() else {
                    if q.busy == 0 {
                        break;
                    }
                    q = more.wait(q).unwrap();
                    continue;
                };
                q.busy += 1;
                let (path, mut at) = (q.folders[k].path.clone(), q.folders[k].at);
                drop(q);
                self.lane.at(&path);
                let depth = at.depth;
                let found = self.dir(&path, &mut at, &mut files);
                q = queue.lock().unwrap();
                q.busy -= 1;
                q.unread += usize::from(found.is_none());
                let (bare, dirs) = found.unwrap_or_default();
                q.read(depth, dirs.len());
                (q.folders[k].at, q.folders[k].bare) = (at, bare);
                for (path, at) in dirs {
                    q.add(Folder { path, parent: Some(k), at, bare: false });
                }
                if q.taken.is_multiple_of(16) || q.waiting.is_empty() {
                    let (done, total) = q.estimate();
                    self.lane.total.store(total, Ordering::Relaxed);
                    self.lane.done.store(done, Ordering::Relaxed);
                }
                more.notify_all();
            }
            // Whoever still waits is to see that this is the end.
            more.notify_all();
            files
        };
        let files = std::thread::scope(|s| {
            let others: Vec<_> =
                (1..workers).filter_map(|_| std::thread::Builder::new().name("cleanup-walk".into()).spawn_scoped(s, work).ok()).collect();
            let mut files = work();
            others.into_iter().filter_map(|t| t.join().ok()).for_each(|f| files.extend(f));
            files
        });
        let q = queue.into_inner().unwrap();
        let read = q.estimate().0;
        self.lane.done.store(read, Ordering::Relaxed);
        self.lane.total.store(read, Ordering::Relaxed);
        Found { files, empty: q.empty(self.places, &self.root), unread: q.unread }
    }

    /// What is in `dir`: whether that is nothing but folders, and the folders to
    /// go on with. None when it can't be read.
    fn dir(&self, dir: &Path, at: &mut Inside, out: &mut Vec<File>) -> Option<(bool, Vec<(PathBuf, Inside)>)> {
        let list = std::fs::read_dir(dir).ok()?;
        let place = self.places.is_known(dir);
        at.downloads |= self.places.downloads.as_deref() == Some(dir);
        let mut empty = true;
        let (mut dirs, mut files) = (Vec::new(), Vec::new());
        for e in list {
            let Ok(e) = e else {
                empty = false;
                continue;
            };
            let name = e.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            // One stray file doesn't make Downloads or a whole drive a project.
            if !place && at.depth > 0 && (PROJECT_MARKS.contains(&lower.as_str()) || lower.ends_with(".dll")) {
                at.managed = true;
            }
            let Ok(ft) = e.file_type() else {
                empty = false;
                continue;
            };
            if ft.is_dir() {
                let meta = if cfg!(windows) { e.metadata().ok() } else { None };
                if hidden(&name, meta.as_ref()) || !self.enters(&e.path(), &name, at.depth) {
                    empty = false;
                } else {
                    dirs.push((e.path(), lower));
                }
                continue;
            }
            empty = false;
            // Links and devices take no space of their own.
            if !ft.is_file() {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            if hidden(&name, Some(&meta)) || online_only(&meta) {
                continue;
            }
            self.progress.files.fetch_add(1, Ordering::Relaxed);
            let ext = ext_of(&name);
            files.push((e.path(), ext, meta));
        }
        // Photos by name, to see which edits have none here.
        let mut beside: HashMap<String, Vec<String>> = HashMap::new();
        if files.iter().any(|f| f.1 == "xmp") {
            for name in files.iter().filter(|f| f.1 != "xmp").map(|f| file_name(&f.0)) {
                let stem = name.rsplit_once('.').map_or(name.as_str(), |x| x.0).to_lowercase();
                beside.entry(stem).or_default().push(name);
            }
        }
        for (path, ext, meta) in files {
            let modified = meta.modified().ok();
            let photo = match ext.as_str() {
                "xmp" => {
                    let name = file_name(&path);
                    let n = crate::sidecars::named(&name);
                    let stems = n.iter().flat_map(|n| [Some(n.stem), crate::sidecars::version(n).map(|v| v.0)]).flatten();
                    let like = stems.filter_map(|s| beside.get(&s.to_lowercase())).flatten();
                    match crate::sidecars::alone(&name, like.map(String::as_str)) {
                        Some(true) => Photo::Edits,
                        Some(false) => Photo::No,
                        None => Photo::EditsMaybe,
                    }
                }
                "jpg" | "jpeg" => Photo::Jpg,
                e if RAW.contains(&e) => Photo::Raw,
                _ => Photo::No,
            };
            let shots = at.shots && SHOT_EXT.contains(&ext.as_str());
            // Only what a group could want: drives hold millions of files.
            let wanted = meta.len() >= DUPE_MIN
                || at.downloads
                || shots
                || photo != Photo::No
                || LEFTOVER.contains(&ext.as_str())
                || PACKAGES.contains(&ext.as_str())
                || ext == "exe";
            if wanted {
                out.push(File {
                    path,
                    drive: self.drive,
                    size: meta.len(),
                    modified,
                    touched: modified.max(meta.created().ok()),
                    managed: at.managed,
                    downloads: at.downloads,
                    shots,
                    photo,
                });
            }
        }
        let dirs = dirs
            .into_iter()
            .map(|(path, lower)| {
                let inside = Inside {
                    depth: at.depth + 1,
                    managed: at.managed || PROGRAM_DIRS.contains(&lower.as_str()) || BUNDLES.contains(&ext_of(&lower).as_str()),
                    downloads: at.downloads,
                    shots: at.shots || SHOT_DIRS.contains(&lower.as_str()),
                };
                (path, inside)
            })
            .collect();
        Some((empty, dirs))
    }
}

/// Where network file systems and other drives are mounted.
fn mounted_apart(places: &Places) -> HashSet<PathBuf> {
    let mut out: HashSet<PathBuf> = places.drives.iter().cloned().collect();
    out.extend(crate::index::network_mounts());
    out
}

/// How many folders or files of a network drive are asked for at once.
const NETWORK_THREADS: usize = 8;

/// The groups that can go for good.
pub fn safe_groups(places: &Places, progress: &Progress, now: SystemTime) -> Vec<(Kind, Vec<Item>)> {
    let mut out = Vec::new();
    if places.trash {
        out.push((Kind::Trash, trash_items(places)));
    }
    if let Some(t) = places.temp.as_ref().filter(|t| places.covers(t)) {
        out.push((Kind::Temp, temp_items(t, now, progress)));
    }
    if let Some(t) = places.thumbs.as_ref().filter(|t| places.covers(t)) {
        let bytes = size_of(t);
        if bytes > 0 {
            out.push((Kind::Thumbs, vec![folder_item(t, None, bytes, true)]));
        }
    }
    out
}

/// `memory` has what earlier scans read: only what is new or changed is read.
pub fn scan(places: &Places, progress: &Progress, memory: &Memory, now: SystemTime) -> Report {
    let apart = mounted_apart(places);
    let lanes = progress.begin(Step::Listing, places.roots.iter().map(|_| 1));
    // Each drive on its own thread, so a slow one doesn't hold up the others.
    let (found, bins) = std::thread::scope(|s| {
        let drives: Vec<_> = places
            .roots
            .iter()
            .enumerate()
            .filter_map(|(drive, root)| {
                let apart = &apart;
                let walk = move || {
                    let linux = !cfg!(windows) && root.join("etc").is_dir() && root.join("usr").is_dir();
                    let w = Walk { places, apart, progress, lane: &lanes[drive], drive, root: root.clone(), linux };
                    w.drive(if places.network.contains(root) { NETWORK_THREADS } else { 1 })
                };
                std::thread::Builder::new().name("cleanup-walk".into()).spawn_scoped(s, walk).ok()
            })
            .collect();
        let bins = safe_groups(places, progress, now);
        (drives.into_iter().filter_map(|t| t.join().ok()).collect::<Vec<Found>>(), bins)
    });
    let mut files: Vec<File> = Vec::new();
    let mut empty = Vec::new();
    let mut unread = 0;
    for f in found {
        files.extend(f.files);
        empty.extend(f.empty);
        unread += f.unread;
    }
    // Neighbours are read one after the other, and lists come out the same each time.
    files.sort_unstable_by(|a, b| a.path.as_os_str().cmp(b.path.as_os_str()));
    empty.sort_unstable();

    let mut report = Report { files: progress.files.load(Ordering::Relaxed), unread, ..Report::default() };
    for (kind, items) in bins {
        report.set(kind, items);
    }

    // First come, first served, as `taken` says.
    let mut taken = vec![false; files.len()];
    let mut leftovers = claim(&files, &mut taken, |f| {
        let ext = ext_of(&file_name(&f.path));
        !f.managed
            && older(f.touched, LEFTOVER_DAYS, now)
            && (LEFTOVER.contains(&ext.as_str()) || f.downloads && LEFTOVER_DOWNLOADS.contains(&ext.as_str()))
    });
    leftovers.iter_mut().for_each(|i| i.ticked = true);
    let installers = claim(&files, &mut taken, |f| {
        let name = file_name(&f.path).to_lowercase();
        let ext = ext_of(&name);
        !f.managed && (PACKAGES.contains(&ext.as_str()) || ext == "exe" && ["setup", "install"].iter().any(|w| name.contains(w)))
    });
    report.set(Kind::Leftovers, leftovers);
    report.set(Kind::Installers, installers);

    let pool = |taken: &[bool]| -> Vec<usize> { (0..files.len()).filter(|&k| !taken[k] && !files[k].managed && files[k].size >= DUPE_MIN && ext_of(&file_name(&files[k].path)) != "xmp").collect() };
    let photos = Photos::new(&files, &taken);
    // How much there is to read: a bit less in the end, as JPGs of raw photos
    // are not looked at again as copies.
    let mut work = per_drive(&files, &photos.list, places.roots.len(), |f| memory.of(f.now(), |m| m.shot.clone()).is_none().into());
    for (w, more) in work.iter_mut().zip(per_drive(&files, &same_size(&files, pool(&taken)), places.roots.len(), |f| memory.of(f.now(), |m| m.ends).is_none().into())) {
        *w += more;
    }
    let edits = Edits::new(&files);
    for (w, more) in work.iter_mut().zip(per_drive(&files, &edits.list, places.roots.len(), |f| memory.of(f.now(), |m| m.shot.clone()).is_none().into())) {
        *w += more;
    }
    progress.begin(Step::Sampling, work);
    let edits = edits.find(&files, places, progress, memory, &mut report.trace);
    for (k, _) in &edits {
        taken[*k] = true;
    }
    report.set(Kind::Sidecars, edits.into_iter().map(|(_, i)| i).collect());
    let raw = photos.find(&files, places, progress, memory, &mut report.trace);
    let mut jpgs: Vec<Item> = Vec::new();
    for (k, raw) in raw {
        taken[k] = true;
        let r = &files[raw];
        jpgs.push(Item { keep: Some(Kept { path: r.path.clone(), raw: Some(r.size), modified: r.modified }), ..file_item(&files[k]) });
    }
    jpgs.sort_by_key(|i| std::cmp::Reverse(i.bytes));
    report.set(Kind::RawJpg, jpgs);

    let pool = pool(&taken);
    let copies = duplicates(&files, pool, places, progress, memory, &mut report.trace);
    for (k, _) in &copies {
        taken[*k] = true;
    }
    let mut copies: Vec<Item> = copies.into_iter().map(|(_, i)| i).collect();
    // The biggest first, and the copies of one file together.
    copies.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.keep.as_ref().map(|k| &k.path).cmp(&b.keep.as_ref().map(|k| &k.path))));
    report.set(Kind::Duplicates, copies);

    let shots = claim(&files, &mut taken, |f| f.shots && !f.managed && older(f.touched, SHOT_DAYS, now));
    let large = claim(&files, &mut taken, |f| f.size >= LARGE);
    let old = claim(&files, &mut taken, |f| f.downloads && !f.managed && older(f.touched, OLD_DAYS, now));
    report.set(Kind::Screenshots, shots);
    report.set(Kind::Large, large);
    report.set(Kind::OldDownloads, old);
    report.set(Kind::Empty, empty.iter().map(|p| folder_item(p, std::fs::metadata(p).and_then(|m| m.modified()).ok(), 0, false)).collect());
    memory.save();
    report.stopped = progress.stopped();
    report.trace.started = Some(now);
    let begun: Vec<Instant> = progress.stages.iter().filter_map(|s| s.get().map(|s| s.since)).collect();
    let ends = begun.iter().skip(1).copied().chain([Instant::now()]);
    report.trace.took = begun.iter().zip(ends).map(|(a, b)| b.duration_since(*a)).collect();
    // Stopped early, the later steps still pass by, with nothing in them.
    report.trace.step = progress.stopped_in.get().copied().unwrap_or(Step::Comparing);
    report
}

/// The files not `taken` yet that `want` takes, biggest first.
fn claim(files: &[File], taken: &mut [bool], want: impl Fn(&File) -> bool) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    for (f, t) in files.iter().zip(taken) {
        if !*t && want(f) {
            *t = true;
            out.push(file_item(f));
        }
    }
    out.sort_by_key(|i| std::cmp::Reverse(i.bytes));
    out
}

fn file_item(f: &File) -> Item {
    Item {
        name: file_name(&f.path),
        path: f.path.clone(),
        is_dir: false,
        bytes: f.size,
        modified: f.modified,
        ticked: false,
        keep: None,
        managed: f.managed,
        trash_id: None,
        clash: false,
        decided: false,
    }
}

fn folder_item(p: &Path, modified: Option<SystemTime>, bytes: u64, ticked: bool) -> Item {
    Item { name: file_name(p), path: p.to_path_buf(), is_dir: true, bytes, modified, ticked, keep: None, managed: false, trash_id: None, clash: false, decided: false }
}

// ----------------------------------------------------------------------
// Duplicates

/// Which file on which disk an open file is. Two names of one file (a hard
/// link) are no copies: deleting one frees nothing.
#[cfg(unix)]
fn identity(f: &std::fs::File) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    f.metadata().ok().map(|m| (m.dev(), m.ino()))
}

#[cfg(windows)]
fn identity(f: &std::fs::File) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let mut i = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut i) }.ok()?;
    let index = (i.nFileIndexHigh as u64) << 32 | i.nFileIndexLow as u64;
    // Some network drives have no such numbers.
    (index != 0).then_some((i.dwVolumeSerialNumber.into(), index))
}

pub type Hash = [u8; 32];

/// Whether two files with the same contents, on network drives, are one file
/// that two paths lead to: two shares of a server can overlap. Each share then
/// calls its disk something else, but the number of the file is the same.
fn one_on_server(a: (&File, Option<(u64, u64)>), b: (&File, Option<(u64, u64)>)) -> bool {
    matches!((a.1, b.1), (Some(x), Some(y)) if x.1 == y.1) && a.0.size == b.0.size && a.0.modified == b.0.modified && a.0.touched == b.0.touched
}

/// Whether two paths are different files for certain. Holds the first open so
/// that nobody else can open it, and tries to open the second: that fails when
/// it is the same file, whatever way leads to it.
#[cfg(windows)]
fn apart(a: &Path, b: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    let open = |p: &Path, share: u32| std::fs::OpenOptions::new().read(true).share_mode(share).open(p);
    // A virus scanner or a preview may have it open for a moment.
    for wait in [0, 100, 400] {
        std::thread::sleep(Duration::from_millis(wait));
        let Ok(_held) = open(a, 0) else { continue };
        // 1 + 2 + 4: others may read, write and delete.
        if open(b, 7).is_ok() {
            return true;
        }
    }
    false
}

#[cfg(not(windows))]
fn apart(a: &Path, b: &Path) -> bool {
    let id = |p: &Path| std::fs::File::open(p).ok().and_then(|f| identity(&f));
    matches!((id(a), id(b)), (Some(a), Some(b)) if a != b)
}

/// The first and last bytes of a file, hashed.
fn sample_hash(p: &Path, size: u64) -> Option<(Option<(u64, u64)>, Hash)> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(p).ok()?;
    let id = identity(&f);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; SAMPLE];
    f.read_exact(&mut buf).ok()?;
    h.update(&buf);
    f.seek(SeekFrom::Start(size.checked_sub(SAMPLE as u64)?)).ok()?;
    f.read_exact(&mut buf).ok()?;
    h.update(&buf);
    Some((id, h.finalize().into()))
}

/// A few parts from the middle of a large file, hashed.
fn middle_hash(p: &Path, size: u64) -> Option<Hash> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; SAMPLE];
    for part in 1..4 {
        f.seek(SeekFrom::Start(size / 4 * part)).ok()?;
        f.read_exact(&mut buf).ok()?;
        h.update(&buf);
    }
    Some(h.finalize().into())
}

/// All of a file, hashed. None when it can't be read, isn't `size` long (it is
/// being written) or the scan was stopped.
fn full_hash(p: &Path, size: u64, progress: &Progress, lane: &Lane, buf: &mut [u8]) -> Option<Hash> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = Sha256::new();
    let mut read = 0u64;
    loop {
        if progress.stopped() {
            return None;
        }
        let n = f.read(buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        read += n as u64;
        lane.done.fetch_add(n as u64, Ordering::Relaxed);
    }
    (read == size).then(|| h.finalize().into())
}

/// "photo (1).jpg", "report - Copy.docx", "report copy 2.docx"
fn copy_name(p: &Path) -> bool {
    let name = file_name(p).to_lowercase();
    let stem = name.rsplit_once('.').map_or(name.as_str(), |(s, _)| s).trim_end();
    let numbered = stem.strip_suffix(')').and_then(|s| s.rsplit_once('(')).is_some_and(|(before, n)| {
        !before.trim().is_empty() && (1..=2).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())
    });
    let words = stem.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '(' | ')' | ' '));
    numbered || [" copy", "- kopie", " (copy", " copia", "- копия", " (kopie", " (copia", " (копия"].iter().any(|w| words.ends_with(w))
}

/// What opening a file costs, as bytes read: many small files take longer than
/// one large file.
const OPENING: u64 = 512 * 1024;

/// `work` on each of the files `list` (indexes into `files`), every drive on its
/// own `workers(drive)` threads. Answers in the order of `list`; None where there
/// is none, or the scan was stopped before.
fn on_each<T: Send>(
    files: &[File],
    list: &[usize],
    lanes: &[Lane],
    progress: &Progress,
    workers: impl Fn(usize) -> usize,
    work: impl Fn(&File, &Lane, &mut Vec<u8>) -> Option<T> + Sync,
) -> Vec<Option<T>> {
    let mut by_drive: Vec<Vec<usize>> = vec![Vec::new(); lanes.len()];
    for (at, &k) in list.iter().enumerate() {
        by_drive[files[k].drive].push(at);
    }
    let mut out: Vec<Option<T>> = list.iter().map(|_| None).collect();
    let nexts: Vec<AtomicUsize> = lanes.iter().map(|_| AtomicUsize::new(0)).collect();
    std::thread::scope(|s| {
        let mut threads = Vec::new();
        for (drive, mine) in by_drive.iter().enumerate() {
            let (lane, next, work) = (&lanes[drive], &nexts[drive], &work);
            let run = move || {
                let mut got = Vec::new();
                let mut buf = Vec::new();
                while !progress.stopped()
                    && let Some(&at) = mine.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    let f = &files[list[at]];
                    lane.at(f.path.parent().unwrap_or(&f.path));
                    if let Some(x) = work(f, lane, &mut buf) {
                        got.push((at, x));
                    }
                }
                got
            };
            for _ in 0..workers(drive).min(mine.len()) {
                threads.extend(std::thread::Builder::new().name("cleanup-read".into()).spawn_scoped(s, run).ok());
            }
        }
        for (at, x) in threads.into_iter().filter_map(|t| t.join().ok()).flatten() {
            out[at] = Some(x);
        }
    });
    out
}

/// Work per drive, for the files `list`.
fn per_drive(files: &[File], list: &[usize], drives: usize, cost: impl Fn(&File) -> u64) -> Vec<u64> {
    let mut out = vec![0; drives];
    for &k in list {
        out[files[k].drive] += cost(&files[k]);
    }
    out
}

/// Those of `pool` that share their size with another.
fn same_size(files: &[File], pool: Vec<usize>) -> Vec<usize> {
    let mut sizes: HashMap<u64, usize> = HashMap::new();
    for &k in &pool {
        *sizes.entry(files[k].size).or_default() += 1;
    }
    pool.into_iter().filter(|&k| sizes[&files[k].size] > 1).collect()
}

/// What stays when a file is there several times: rather not the one lying in
/// Downloads or on the desktop or called "copy", then the oldest. Smallest first.
fn stays_first<'a>(f: &'a File, places: &Places) -> (bool, bool, Option<SystemTime>, &'a Path) {
    let casual = [&places.downloads, &places.desktop].into_iter().flatten().any(|d| f.path.starts_with(d));
    (casual, copy_name(&f.path), f.touched, &f.path)
}

/// JPGs and raw photos of the same name, wherever they are.
struct Photos {
    /// JPGs, and the raw photos that may go with each.
    pairs: Vec<(usize, Vec<usize>)>,
    /// All of these files.
    list: Vec<usize>,
}

impl Photos {
    fn new(files: &[File], taken: &[bool]) -> Self {
        let stem = |f: &File| f.path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        let mut raws: HashMap<String, Vec<usize>> = HashMap::new();
        for (k, f) in files.iter().enumerate().filter(|(_, f)| f.photo == Photo::Raw && !f.managed) {
            raws.entry(stem(f)).or_default().push(k);
        }
        let mut pairs = Vec::new();
        let mut list = Vec::new();
        for (k, f) in files.iter().enumerate().filter(|(k, f)| f.photo == Photo::Jpg && !f.managed && !taken[*k]) {
            if let Some(r) = raws.get(&stem(f)) {
                list.push(k);
                list.extend(r);
                pairs.push((k, r.clone()));
            }
        }
        list.sort_unstable();
        list.dedup();
        Self { pairs, list }
    }

    /// The JPGs that are the same shot as a raw photo, and which one that is.
    fn find(self, files: &[File], places: &Places, progress: &Progress, memory: &Memory, trace: &mut Trace) -> Vec<(usize, usize)> {
        trace.raws = files.iter().filter(|f| f.photo == Photo::Raw).count();
        trace.jpgs = files.iter().filter(|f| f.photo == Photo::Jpg).count();
        trace.jpg_names = self.pairs.len();
        let shots = on_each(files, &self.list, progress.lanes(Step::Sampling), progress, |d| places.sampling_threads(d), |f, lane, _| shot_of(f, lane, memory));
        let shots: HashMap<usize, crate::photos::Shot> = self.list.iter().zip(shots).filter_map(|(k, s)| Some((*k, s?))).collect();
        let mut out = Vec::new();
        for (k, raws) in self.pairs {
            let Some(s) = shots.get(&k) else { continue };
            let same = raws.into_iter().filter(|r| shots.get(r).is_some_and(|r| s.is(r)));
            // The one that also stays among copies of the raw photo.
            if let Some(r) = same.min_by(|a, b| stays_first(&files[*a], places).cmp(&stays_first(&files[*b], places))) {
                out.push((k, r));
            }
        }
        trace.jpg_shots = out.len();
        out
    }
}

/// Edits (XMP) that lie in a folder without their photo, as happens when the
/// photo was removed as a copy or moved without them.
struct Edits {
    /// Each with the photos that go by its name, wherever they are.
    pairs: Vec<(usize, Vec<usize>)>,
    list: Vec<usize>,
}

impl Edits {
    fn new(files: &[File]) -> Self {
        use crate::sidecars::{base, named, version};
        /// With so many of one name it says nothing.
        const MANY: usize = 200;
        let mut out = Self { pairs: Vec::new(), list: Vec::new() };
        if !files.iter().any(|f| f.photo.edits()) {
            return out;
        }
        let mut photos: HashMap<String, Vec<usize>> = HashMap::new();
        for (k, f) in files.iter().enumerate().filter(|(_, f)| matches!(f.photo, Photo::Raw | Photo::Jpg) && !f.managed) {
            let stem = f.path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            photos.entry(base(&stem).to_owned()).or_default().push(k);
        }
        for (k, f) in files.iter().enumerate().filter(|(_, f)| f.photo.edits() && !f.managed) {
            let name = file_name(&f.path).to_lowercase();
            let Some(n) = named(&name) else { continue };
            let stems: Vec<&str> = [Some(n.stem), version(&n).map(|v| v.0)].into_iter().flatten().collect();
            let exact = |p: usize| files[p].path.file_stem().is_some_and(|s| stems.contains(&s.to_string_lossy().to_lowercase().as_str()));
            let mut like: Vec<usize> = stems.iter().filter_map(|s| photos.get(base(s))).flatten().copied().collect();
            if like.len() > MANY {
                like.retain(|&p| exact(p));
            }
            out.list.push(k);
            out.list.extend(&like);
            out.pairs.push((k, like));
        }
        out.list.sort_unstable();
        out.list.dedup();
        out
    }

    fn find(self, files: &[File], places: &Places, progress: &Progress, memory: &Memory, trace: &mut Trace) -> Vec<(usize, Item)> {
        use crate::sidecars::{There, about, base, beside, there};
        let lanes = progress.lanes(Step::Sampling);
        let workers = |d: usize| places.sampling_threads(d);
        let photos: Vec<usize> = self.list.iter().copied().filter(|&k| !files[k].photo.edits()).collect();
        let shots = on_each(files, &photos, lanes, progress, workers, |f, lane, _| shot_of(f, lane, memory));
        let shots: HashMap<usize, crate::photos::Shot> = photos.iter().zip(shots).filter_map(|(k, s)| Some((*k, s?))).collect();
        let photo_of: HashMap<usize, Vec<usize>> = self.pairs.into_iter().collect();
        let edits: Vec<usize> = self.list.into_iter().filter(|&k| files[k].photo.edits()).collect();
        // Which photo, and what lies next to it already.
        enum Is {
            /// Next to its photo after all.
            Home,
            Lost,
            /// Also when the edits were made, if there are any.
            Of(usize, PathBuf, There, Option<SystemTime>),
        }
        let place: HashMap<&Path, usize> = edits.iter().map(|&k| (files[k].path.as_path(), k)).collect();
        let found = on_each(files, &edits, lanes, progress, workers, |f, lane, _| {
            lane.done.fetch_add(1, Ordering::Relaxed);
            let k = place[f.path.as_path()];
            let a = about(&f.path);
            let raw = a.as_ref().and_then(|a| a.ext.as_deref()).is_some_and(|e| RAW.contains(&e));
            if f.photo == Photo::EditsMaybe && !raw {
                return Some(Is::Home);
            }
            let Some(a) = a else { return Some(Is::Lost) };
            let of = photo_of[&k].iter().copied().filter(|p| shots.get(p).is_some_and(|s| a.is_of(s, &ext_of(&file_name(&files[*p].path)))));
            // "1_01.RAF.xmp" can be of 1.RAF or of 1_01.RAF: the name in it says so.
            let noted = a.photo.as_deref().map(|n| base(n).to_lowercase());
            let other = |p: usize| noted.as_ref().is_some_and(|n| files[p].path.file_stem().is_none_or(|s| base(&s.to_string_lossy()).to_lowercase() != *n));
            let Some(p) = of.min_by(|a, b| (other(*a), stays_first(&files[*a], places)).cmp(&(other(*b), stays_first(&files[*b], places)))) else { return Some(Is::Lost) };
            let to = beside(&file_name(&f.path), &files[p].path)?;
            // No answer from the drive: better listed as lost than moved blindly.
            let when = if a.plain { None } else { a.edited.or(f.modified) };
            Some(there(&f.path, &to).map_or(Is::Lost, |t| Is::Of(p, to, t, when)))
        });
        let mut out: Vec<(usize, Item)> = Vec::new();
        let mut by_place: HashMap<PathBuf, Vec<(Option<SystemTime>, usize)>> = HashMap::new();
        for (&k, is) in edits.iter().zip(found) {
            let mut i = file_item(&files[k]);
            match is {
                None | Some(Is::Home) => continue,
                Some(Is::Lost) => {}
                Some(Is::Of(_, _, There::Same, _)) => {
                    trace.sidecars += 1;
                    trace.sidecars_same += 1;
                    continue;
                }
                Some(Is::Of(p, to, t, when)) => {
                    let p = &files[p];
                    i.keep = Some(Kept { path: p.path.clone(), raw: None, modified: p.modified });
                    i.ticked = matches!(t, There::Nothing | There::Less);
                    if let There::Others(changed) = t {
                        i.clash = true;
                        trace.edits.extend(changed.map(|c| (p.path.clone(), c)));
                    }
                    by_place.entry(to).or_default().push((when, out.len()));
                }
            }
            trace.sidecars += 1;
            out.push((k, i));
        }
        // Several for one photo, from several copies of it: the last edits go
        // there, and the others are for the user to look at. Those with nothing
        // more in them are not needed then.
        let mut idle: HashSet<usize> = HashSet::new();
        for mut same in by_place.into_values().filter(|s| s.len() > 1) {
            same.sort_by_key(|&(when, n)| (std::cmp::Reverse(when), n));
            let last = out[same[0].1].1.path.clone();
            idle.extend(same[1..].iter().filter(|x| x.0.is_none() || there(&out[x.1].1.path, &last).is_ok_and(|t| t == There::Same)).map(|x| x.1));
            for &(_, n) in &same[1..] {
                (out[n].1.clash, out[n].1.ticked) = (true, false);
            }
            let first = &out[same[0].1].1;
            if let (false, Some(p), Some(t)) = (first.clash, first.keep.clone(), same[0].0) {
                trace.edits.insert(p.path, t);
            }
        }
        trace.sidecars_same += idle.len();
        let mut at = 0..;
        out.retain(|_| !idle.contains(&at.next().unwrap()));
        // What can move first, then what clashes, then what has no photo.
        out.sort_by_key(|(k, i)| (i.keep.is_none(), i.clash, *k));
        out
    }
}

/// What the camera noted in a photo, remembered from earlier or read.
fn shot_of(f: &File, lane: &Lane, memory: &Memory) -> Option<crate::photos::Shot> {
    if let Some(s) = memory.of(f.now(), |m| m.shot.clone()) {
        return s;
    }
    let s = crate::photos::shot(&f.path);
    lane.done.fetch_add(1, Ordering::Relaxed);
    // Nothing in it, or no answer from the drive? The second may be better next time.
    if s.is_some() || std::fs::File::open(&f.path).is_ok_and(|mut f| f.read_exact(&mut [0]).is_ok()) {
        memory.note(f.now(), |m| m.shot = Some(s.clone()));
    }
    s
}

/// Extra copies among `pool` (indexes into `files`): the same size, then the
/// same ends, then the same in the middle.
fn duplicates(files: &[File], pool: Vec<usize>, places: &Places, progress: &Progress, memory: &Memory, trace: &mut Trace) -> Vec<(usize, Item)> {
    let drives = places.roots.len();
    trace.pool = vec![(0, 0); drives];
    for &k in &pool {
        let p = &mut trace.pool[files[k].drive];
        *p = (p.0 + 1, p.1 + files[k].size);
    }
    let list = same_size(files, pool);
    let lanes = progress.lanes(Step::Sampling);
    for (l, more) in lanes.iter().zip(per_drive(files, &list, drives, |f| memory.of(f.now(), |m| m.ends).is_none().into())) {
        l.total.store(l.done.load(Ordering::Relaxed) + more, Ordering::Relaxed);
    }
    let several = |d: usize| places.sampling_threads(d);
    let remembered = AtomicUsize::new(0);
    let ends = on_each(files, &list, lanes, progress, several, |f, lane, _| {
        if let Some(x) = memory.of(f.now(), |m| Some((m.id, m.ends?))) {
            remembered.fetch_add(1, Ordering::Relaxed);
            return Some(x);
        }
        let x = sample_hash(&f.path, f.size);
        lane.done.fetch_add(1, Ordering::Relaxed);
        if let Some((id, h)) = x {
            memory.note(f.now(), |m| (m.id, m.ends) = (id, Some(h)));
        }
        x
    });
    trace.same_size = list.len();
    trace.remembered = remembered.into_inner();
    let mut prints: HashMap<usize, Print> = HashMap::new();
    let mut seen: HashMap<(u64, (u64, u64)), usize> = HashMap::new();
    let one_file = |trace: &mut Trace, a: usize, b: usize| {
        trace.same_file += 1;
        if trace.same_file_paths.len() < 200 {
            trace.same_file_paths.push((files[a].path.clone(), files[b].path.clone()));
        }
    };
    let mut by_ends: HashMap<(u64, Hash), Vec<usize>> = HashMap::new();
    for (&k, e) in list.iter().zip(ends) {
        let Some((id, h)) = e else { continue };
        trace.read += 1;
        if let Some(id) = id {
            match seen.entry((files[k].size, id)) {
                std::collections::hash_map::Entry::Occupied(o) => {
                    one_file(trace, *o.get(), k);
                    continue;
                }
                std::collections::hash_map::Entry::Vacant(v) => _ = v.insert(k),
            }
        }
        prints.insert(k, Print { id, ends: h, middle: None, touched: files[k].touched });
        by_ends.entry((files[k].size, h)).or_default().push(k);
    }
    let network: Vec<bool> = places.roots.iter().map(|r| places.network.contains(r)).collect();
    let mut same_ends: Vec<Vec<usize>> = by_ends.into_values().filter(|g| g.len() > 1).collect();
    for g in &mut same_ends {
        let mut kept: Vec<usize> = Vec::with_capacity(g.len());
        let mut first: HashMap<u64, Vec<usize>> = HashMap::new();
        for &k in g.iter() {
            let id = prints[&k].id;
            if let Some((_, index)) = id.filter(|_| network[files[k].drive]) {
                let same = first.entry(index).or_default();
                if let Some(&a) = same.iter().find(|&&a| one_on_server((&files[a], prints[&a].id), (&files[k], id))) {
                    one_file(trace, a, k);
                    continue;
                }
                same.push(k);
            }
            kept.push(k);
        }
        *g = kept;
    }
    same_ends.retain(|g| g.len() > 1);
    trace.same_ends = same_ends.iter().map(Vec::len).sum();
    // The big ones first: if it is stopped half way, those are the ones to have.
    same_ends.sort_by_key(|g| (std::cmp::Reverse(files[g[0]].size * (g.len() as u64 - 1)), g[0]));

    let list: Vec<usize> = same_ends.iter().flatten().copied().filter(|&k| files[k].size >= MIDDLE_FROM).collect();
    let lanes = progress.begin(Step::Comparing, per_drive(files, &list, drives, |f| memory.of(f.now(), |m| m.middle).is_none().into()));
    let mut hashes = on_each(files, &list, lanes, progress, several, |f, lane, _| {
        if let Some(h) = memory.of(f.now(), |m| m.middle) {
            return Some(h);
        }
        let h = middle_hash(&f.path, f.size);
        lane.done.fetch_add(1, Ordering::Relaxed);
        if h.is_some() {
            memory.note(f.now(), |m| m.middle = h);
        }
        h
    })
    .into_iter();

    let casual = |p: &Path| [&places.downloads, &places.desktop].into_iter().flatten().any(|d| p.starts_with(d));
    let mut out = Vec::new();
    for group in same_ends {
        let mut by_hash: HashMap<Hash, Vec<usize>> = HashMap::new();
        for k in group {
            let large = files[k].size >= MIDDLE_FROM;
            let h = if large { hashes.next().flatten() } else { Some(Hash::default()) };
            if large && let Some(p) = prints.get_mut(&k) {
                p.middle = h;
            }
            if let Some(h) = h {
                by_hash.entry(h).or_default().push(k);
            }
        }
        for mut same in by_hash.into_values().filter(|g| g.len() > 1) {
            same.sort_by(|&a, &b| stays_first(&files[a], places).cmp(&stays_first(&files[b], places)));
            let keep = &files[same[0]];
            trace.prints.extend(same.iter().map(|k| (files[*k].path.clone(), prints[k])));
            for &k in &same[1..] {
                let f = &files[k];
                let mut i = file_item(f);
                // A copy elsewhere may well be a backup: that is for the user to say.
                i.ticked = casual(&f.path) || f.path.parent() == keep.path.parent();
                i.keep = Some(Kept { path: keep.path.clone(), raw: None, modified: keep.modified });
                out.push((k, i));
            }
        }
    }
    out
}

// ----------------------------------------------------------------------
// Things that go for good

/// Bytes in a file or folder. Links are not followed.
fn size_of(p: &Path) -> u64 {
    let Ok(m) = p.symlink_metadata() else { return 0 };
    if !m.is_dir() {
        return m.len();
    }
    std::fs::read_dir(p).map_or(0, |l| l.flatten().map(|e| size_of(&e.path())).sum())
}

/// When anything in `p` was last changed or put there. None when part of it
/// can't be read.
fn last_touched(p: &Path) -> Option<SystemTime> {
    let m = p.symlink_metadata().ok()?;
    let mut t = m.modified().ok().max(m.created().ok())?;
    if m.is_dir() {
        for e in std::fs::read_dir(p).ok()? {
            t = t.max(last_touched(&e.ok()?.path())?);
        }
    }
    Some(t)
}

fn stale(p: &Path, now: SystemTime) -> Option<SystemTime> {
    last_touched(p).filter(|t| older(Some(*t), 1, now))
}

fn temp_items(dir: &Path, now: SystemTime, progress: &Progress) -> Vec<Item> {
    let Ok(list) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in list.flatten() {
        if progress.stopped() {
            break;
        }
        let p = e.path();
        // A program's folder goes as a whole, or not at all.
        if let Some(t) = stale(&p, now) {
            let mut i = folder_item(&p, Some(t), size_of(&p), true);
            i.is_dir = e.file_type().is_ok_and(|t| t.is_dir());
            out.push(i);
        }
    }
    out.sort_by_key(|i| std::cmp::Reverse(i.bytes));
    out
}

#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
fn in_trash(id: &std::ffi::OsStr) -> PathBuf {
    let id = Path::new(id);
    if cfg!(windows) {
        return id.to_path_buf();
    }
    // .../Trash/info/name.trashinfo stands for .../Trash/files/name
    let name = id.file_stem().unwrap_or_default();
    id.parent().and_then(Path::parent).unwrap_or(Path::new("")).join("files").join(name)
}

/// What is in the Recycle Bin on the chosen drives.
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
pub fn trash_items(places: &Places) -> Vec<Item> {
    let mut out: Vec<Item> = trash::os_limited::list()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|t| {
            let path = in_trash(&t.id);
            let m = path.symlink_metadata().ok()?;
            if !places.covers(&path) {
                return None;
            }
            Some(Item {
                name: t.name.to_string_lossy().into_owned(),
                is_dir: m.is_dir(),
                bytes: size_of(&path),
                modified: m.modified().ok(),
                ticked: true,
                keep: None,
                managed: false,
                trash_id: Some(t.id),
                clash: false,
                decided: false,
                path,
            })
        })
        .collect();
    out.sort_by_key(|i| std::cmp::Reverse(i.bytes));
    out
}

#[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
pub fn trash_items(_places: &Places) -> Vec<Item> {
    Vec::new()
}

#[derive(Default, Debug)]
pub struct Swept {
    pub freed: u64,
    pub gone: HashSet<PathBuf>,
    pub failed: usize,
}

/// Delete the items of the safe groups for good. What is in use stays. Every
/// item is looked at again before, and checked after.
pub fn sweep(items: &[(Kind, Item)], done: &AtomicUsize, now: SystemTime) -> Swept {
    let mut out = Swept::default();
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    {
        let ids: HashSet<&OsString> = items.iter().filter(|(k, _)| *k == Kind::Trash).filter_map(|(_, i)| i.trash_id.as_ref()).collect();
        if !ids.is_empty() {
            let list: Vec<_> = trash::os_limited::list().unwrap_or_default().into_iter().filter(|t| ids.contains(&t.id)).collect();
            for part in list.chunks(32) {
                // One item that won't go must not hold back the others.
                if trash::os_limited::purge_all(part).is_err() {
                    for t in part {
                        let _ = trash::os_limited::purge_all([t]);
                    }
                }
                done.fetch_add(part.len(), Ordering::Relaxed);
            }
        }
    }
    for (kind, i) in items {
        match kind {
            Kind::Temp if stale(&i.path, now).is_some() => {
                let _ = remove(&i.path);
            }
            Kind::Thumbs => {
                for e in std::fs::read_dir(&i.path).into_iter().flatten().flatten() {
                    let _ = remove(&e.path());
                }
            }
            _ => {}
        }
        if *kind != Kind::Trash {
            done.fetch_add(1, Ordering::Relaxed);
        }
        let left = size_of(&i.path);
        out.freed += i.bytes.saturating_sub(left);
        if i.path.symlink_metadata().is_err() || *kind == Kind::Thumbs && left == 0 {
            out.gone.insert(i.path.clone());
        } else {
            out.failed += 1;
        }
    }
    out
}

fn remove(p: &Path) -> std::io::Result<()> {
    if p.symlink_metadata()?.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) }
}

/// Files read in full so far, so that a check that was stopped can go on.
#[derive(Default)]
pub struct Known {
    pub hashes: Mutex<HashMap<(PathBuf, u64, Option<SystemTime>), Hash>>,
    /// JPGs compared with a raw photo, by both paths and dates.
    pub pictures: Mutex<HashMap<Pair, crate::photos::Apart>>,
}

type Pair = ((PathBuf, Option<SystemTime>), (PathBuf, Option<SystemTime>));

fn pair(i: &Item, k: &Kept) -> Pair {
    ((i.path.clone(), i.modified), (k.path.clone(), k.modified))
}

impl Known {
    /// How far the picture of a JPG is from its raw photo, if that was looked at.
    pub fn picture(&self, i: &Item) -> Option<crate::photos::Apart> {
        self.pictures.lock().unwrap().get(&pair(i, i.keep.as_ref()?)).copied()
    }
}

/// Reviewed items after the last look at them.
#[derive(Debug, Default)]
pub struct Checked {
    /// Still what the list said.
    pub fine: Vec<Item>,
    /// How many changed since the scan, or can't be read any more.
    pub changed: usize,
    /// No copies after all: the contents differ somewhere.
    pub differ: HashSet<PathBuf>,
    /// No copies, but the file that stays itself, reached by another path (or
    /// that could not be ruled out).
    pub same_file: HashSet<PathBuf>,
    /// Copies with other edits (XMP) than the photo that stays: left where they
    /// are, with when the edits of both were changed.
    pub clash: HashMap<PathBuf, [Option<SystemTime>; 2]>,
    /// Edits that are safe next to the photo that stays, and go with the copy.
    pub along: Vec<PathBuf>,
    /// Stopped before the end: then nothing is `fine`.
    pub stopped: bool,
}

/// Look at reviewed items once more before they go: the files may have changed
/// since the scan, and of copies the scan compared only parts. Here they are
/// read in full, together with the file that stays.
pub fn still_true(items: Vec<Item>, places: &Places, progress: &Progress, known: &Known) -> Checked {
    fn nothing_inside(p: &Path) -> bool {
        std::fs::read_dir(p).is_ok_and(|mut l| l.all(|e| e.is_ok_and(|e| e.file_type().is_ok_and(|t| t.is_dir()) && nothing_inside(&e.path()))))
    }
    fn same(p: &Path, bytes: u64, modified: Option<SystemTime>) -> bool {
        p.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == bytes && m.modified().ok() == modified)
    }
    let going: HashSet<PathBuf> = items.iter().map(|i| i.path.clone()).collect();
    let unchanged = |i: &Item| {
        if i.is_dir {
            return i.path.is_dir() && nothing_inside(&i.path);
        }
        same(&i.path, i.bytes, i.modified) && i.keep.as_ref().is_none_or(|k| !going.contains(&k.path) && same(&k.path, k.raw.unwrap_or(i.bytes), k.modified))
    };
    let mut out = Checked::default();
    let count = items.len();
    let mut items: Vec<Item> = items.into_iter().filter(unchanged).collect();
    // First of all: removing a file that is its own copy would remove the only one.
    let next = AtomicUsize::new(0);
    let doubtful = Mutex::new(HashSet::new());
    std::thread::scope(|s| {
        for _ in 0..NETWORK_THREADS {
            s.spawn(|| {
                while !progress.stopped()
                    && let Some(i) = items.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    if i.keep.as_ref().is_some_and(|k| k.raw.is_none() && !apart(&i.path, &k.path)) {
                        doubtful.lock().unwrap().insert(i.path.clone());
                    }
                }
            });
        }
    });
    out.same_file = doubtful.into_inner().unwrap();
    items.retain(|i| !out.same_file.contains(&i.path));

    let get = |p: &Path, size: u64, modified: Option<SystemTime>| known.hashes.lock().unwrap().get(&(p.to_path_buf(), size, modified)).copied();
    let mut files: Vec<File> = Vec::new();
    let mut listed = HashSet::new();
    let drive_of = |p: &Path| places.drive_of(p).and_then(|d| places.roots.iter().position(|r| r == d)).unwrap_or(0);
    let mut jpgs: HashMap<&Path, &Item> = HashMap::new();
    for i in &items {
        let Some(k) = &i.keep else { continue };
        if k.raw.is_some() {
            if known.picture(i).is_none() {
                jpgs.insert(&i.path, i);
                files.push(File { path: i.path.clone(), drive: drive_of(&i.path), size: i.bytes, modified: i.modified, ..File::default() });
            }
            continue;
        }
        for (path, modified) in [(&k.path, k.modified), (&i.path, i.modified)] {
            if get(path, i.bytes, modified).is_none() && listed.insert(path) {
                files.push(File { path: path.clone(), drive: drive_of(path), size: i.bytes, modified, ..File::default() });
            }
        }
    }
    let list: Vec<usize> = (0..files.len()).collect();
    let lanes = progress.begin(Step::Comparing, per_drive(&files, &list, places.roots.len().max(1), |f| f.size + OPENING));
    // A few at once make up for the way to a network drive and back. A disk in
    // this computer is quickest with one after the other.
    let workers = |d: usize| if places.roots.get(d).is_some_and(|r| places.network.contains(r)) { 3 } else { 1 };
    // Opening pictures is work for the processor: a few at once in any case.
    let workers = |d: usize| if jpgs.is_empty() { workers(d) } else { 3 };
    on_each(&files, &list, lanes, progress, workers, |f, lane, buf| {
        if let Some(i) = jpgs.get(f.path.as_path()) {
            let k = i.keep.as_ref()?;
            let a = crate::photos::compare(&i.path, &k.path);
            lane.done.fetch_add(f.size + OPENING, Ordering::Relaxed);
            known.pictures.lock().unwrap().insert(pair(i, k), a?);
            return Some(());
        }
        buf.resize(1 << 20, 0);
        lane.done.fetch_add(OPENING, Ordering::Relaxed);
        let h = full_hash(&f.path, f.size, progress, lane, buf)?;
        known.hashes.lock().unwrap().insert((f.path.clone(), f.size, f.modified), h);
        Some(())
    });
    if progress.stopped() {
        out.stopped = true;
        return out;
    }
    let long = !files.is_empty();
    for i in items {
        if let Some(k) = &i.keep
            && k.raw.is_some()
        {
            match known.picture(&i) {
                Some(a) if a.same() => {}
                Some(_) => {
                    out.differ.insert(i.path);
                    continue;
                }
                None => continue,
            }
        } else if let Some(k) = &i.keep {
            match (get(&i.path, i.bytes, i.modified), get(&k.path, i.bytes, k.modified)) {
                (Some(a), Some(b)) if a == b => {}
                (Some(_), Some(_)) => {
                    out.differ.insert(i.path);
                    continue;
                }
                _ => continue,
            }
        }
        // Reading can take hours: is it all still as it was?
        if !long || unchanged(&i) {
            out.fine.push(i);
        }
    }
    // Of several copies with edits the last ones come first.
    let mut folders = crate::sidecars::Folders::default();
    let mut order: Vec<(Option<SystemTime>, Item)> = std::mem::take(&mut out.fine)
        .into_iter()
        .map(|i| {
            let edited = i.keep.as_ref().and_then(|_| folders.of(&i.path).ok()).into_iter().flatten().filter_map(|(s, _)| crate::sidecars::changed(&s)).max();
            (edited, i)
        })
        .collect();
    order.sort_by_key(|x| std::cmp::Reverse(x.0));
    for (_, i) in order {
        let Some(k) = &i.keep else {
            out.fine.push(i);
            continue;
        };
        match folders.bring(&i.path, &k.path, i.decided, k.raw.is_none()) {
            Ok(crate::sidecars::Fate::Goes(with)) => {
                out.along.extend(with);
                out.fine.push(i);
            }
            Ok(crate::sidecars::Fate::Clash(a, b)) => _ = out.clash.insert(i.path, [a, b]),
            // Counts as changed: without a look at its edits it stays.
            Err(e) => crate::crash::log(&format!("edits of {}: {e}", i.path.display())),
        }
    }
    out.changed = count - out.fine.len() - out.differ.len() - out.same_file.len() - out.clash.len();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Tree(PathBuf);

    impl Tree {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("cb-cleanup-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            Tree(d.canonicalize().unwrap())
        }
        fn at(&self, p: &str) -> PathBuf {
            p.split('/').fold(self.0.clone(), |d, x| d.join(x))
        }
        fn file(&self, p: &str, seed: u8, len: usize) -> PathBuf {
            let p = self.at(p);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, vec![seed; len]).unwrap();
            p
        }
        fn places(&self) -> Places {
            Places {
                roots: vec![self.0.clone()],
                drives: vec![self.0.clone()],
                home: Some(self.at("home")),
                downloads: Some(self.at("home/Downloads")),
                known: vec![self.at("home/Pictures"), self.at("home/Downloads")],
                ..Places::default()
            }
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const BIG: usize = 300 * 1024;

    fn run(p: &Places, days: u32) -> Report {
        scan(p, &Progress::default(), &Memory::default(), SystemTime::now() + DAY * days)
    }

    fn look(t: &Tree, items: Vec<Item>) -> Vec<Item> {
        still_true(items, &t.places(), &Progress::default(), &Known::default()).fine
    }

    fn paths(r: &Report, k: Kind) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = r.group(k).map(|g| g.items.iter().map(|i| i.path.clone()).collect()).unwrap_or_default();
        v.sort();
        v
    }

    #[test]
    fn copies_are_found_by_their_contents() {
        let t = Tree::new("dupes");
        let keep = t.file("home/Pictures/a.jpg", 1, BIG);
        let down = t.file("home/Downloads/other name.jpg", 1, BIG);
        let backup = t.file("backup/a.jpg", 1, BIG);
        // The same size, and the same ends, but not the same file.
        let near = t.file("home/Pictures/b.jpg", 1, BIG);
        let mut data = vec![1u8; BIG];
        data[BIG / 2] = 2;
        fs::write(&near, data).unwrap();
        t.file("home/Pictures/c.jpg", 3, BIG);
        // Not worth it.
        t.file("home/small1", 4, 100);
        t.file("home/small2", 4, 100);
        // A large one that differs in the middle is not even listed.
        for (name, seed) in [("home/x/1.iso", 1u8), ("home/x/2.iso", 2)] {
            let p = t.file(name, 0, 0);
            let mut f = fs::File::options().write(true).open(&p).unwrap();
            f.set_len(MIDDLE_FROM).unwrap();
            f.seek(SeekFrom::Start(MIDDLE_FROM / 2 + 9)).unwrap();
            std::io::Write::write_all(&mut f, &[seed]).unwrap();
        }
        // The oldest outside Downloads stays.
        fs::File::options().write(true).open(&backup).unwrap().set_modified(SystemTime::now() + DAY).unwrap();
        let r = run(&t.places(), 0);
        assert_eq!(paths(&r, Kind::Duplicates), {
            // `near` too: the scan compares only parts.
            let mut v = vec![backup.clone(), down.clone(), near.clone()];
            v.sort();
            v
        });
        for i in &r.group(Kind::Duplicates).unwrap().items {
            assert_eq!(i.keep.as_ref().unwrap().path, keep);
            // A copy in Downloads is ticked, a possible backup is not.
            assert_eq!(i.ticked, i.path == down || i.path == near);
        }
        // Before anything goes, all of it is compared.
        let items = r.group(Kind::Duplicates).unwrap().items.clone();
        let known = Known::default();
        let stop = Progress::default();
        stop.stop.store(true, Ordering::Relaxed);
        let c = still_true(items.clone(), &t.places(), &stop, &known);
        assert!(c.stopped && c.fine.is_empty() && c.differ.is_empty());
        let pr = Progress::default();
        let c = still_true(items.clone(), &t.places(), &pr, &known);
        assert_eq!(c.differ, HashSet::from([near]));
        assert_eq!((c.fine.len(), c.changed, c.stopped), (2, 0, false));
        let l = &pr.stages[2].get().unwrap().lanes;
        assert!(l.iter().all(|l| l.done.load(Ordering::Relaxed) == l.total.load(Ordering::Relaxed)));
        // The second time nothing is read again.
        let pr = Progress::default();
        assert_eq!(still_true(items, &t.places(), &pr, &known).fine.len(), 2);
        assert!(pr.stages[2].get().unwrap().lanes.iter().all(|l| l.done.load(Ordering::Relaxed) == 0));
    }

    /// A raw photo taken at `second`, large enough to be looked at for copies.
    fn raw(t: &Tree, p: &str, second: u32) -> PathBuf {
        use crate::photos::tests::{jpg, picture, raf};
        let p = t.file(p, 0, 0);
        let i = picture(60, 40);
        fs::write(&p, raf(&jpg(&i, 80, &format!("2026:08:26 10:00:{second:02}"), "X-T5"), BIG)).unwrap();
        p
    }

    fn xmp(t: &Tree, p: &str, second: u32, edits: &str, days: u32) -> PathBuf {
        let p = t.file(p, 0, 0);
        fs::write(&p, format!(r#"<x tiff:Model="X-T5" exif:DateTimeOriginal="2026-08-26T10:00:{second:02}" crs:RawFileName="1.RAF" crs:Exposure2012="{edits}"/>"#)).unwrap();
        fs::File::options().write(true).open(&p).unwrap().set_modified(SystemTime::now() - DAY * days).unwrap();
        p
    }

    #[test]
    fn edits_left_behind_find_their_photo() {
        let t = Tree::new("lone");
        let photo = raw(&t, "foto/2026/1.RAF", 1);
        // Another shot of the same name.
        let other = raw(&t, "foto/2025/1.RAF", 2);
        let old = xmp(&t, "foto/new/1.xmp", 1, "+1", 9);
        let last = xmp(&t, "foto/pick/1.xmp", 1, "+2", 1);
        // Another program's name for it, and the photo beside it is only a JPG.
        t.file("foto/jpgs/1.jpg", 5, 100);
        let raws = xmp(&t, "foto/jpgs/1.xmp", 2, "+3", 1);
        let nobody = xmp(&t, "foto/new/2.xmp", 1, "+1", 1);
        let late = xmp(&t, "foto/late/1.xmp", 7, "+1", 1);
        // At home.
        xmp(&t, "foto/2025/1.xmp", 2, "0", 1);
        let r = run(&t.places(), 0);
        let of = |p: &PathBuf| r.group(Kind::Sidecars).unwrap().items.iter().find(|i| i.path == *p).unwrap_or_else(|| panic!("{p:?}")).clone();
        assert_eq!(paths(&r, Kind::Sidecars).len(), 5);
        let to = |p| of(p).keep.map(|k| k.path);
        assert_eq!((to(&old), to(&last), to(&raws)), (Some(photo.clone()), Some(photo.clone()), Some(other.clone())));
        assert_eq!((to(&nobody), to(&late)), (None, None));
        // The last edits are ticked. The older ones, and those for a photo that has some, are not.
        assert_eq!((of(&last).ticked, of(&last).clash), (true, false));
        assert_eq!((of(&old).ticked, of(&old).clash), (false, true));
        assert_eq!((of(&raws).ticked, of(&raws).clash), (false, true));
        assert!(!of(&nobody).can_go(Kind::Sidecars, false) && !of(&old).can_go(Kind::Sidecars, true) && of(&old).can_go(Kind::Sidecars, false));
        // Once they are there, they are not listed again.
        fs::copy(&last, t.at("foto/2026/1.xmp")).unwrap();
        let r = run(&t.places(), 0);
        assert_eq!((r.trace.sidecars_same, paths(&r, Kind::Sidecars).len()), (1, 4));
    }

    #[test]
    fn darktable_edits_find_their_photo() {
        let t = Tree::new("lone-dt");
        let photo = raw(&t, "foto/2026/1.RAF", 1);
        // Another photo has the name of a version, and the same time.
        let named_so = raw(&t, "foto/2026/1_02.RAF", 1);
        let put = |p: &str, of: &str, now: &str| {
            let p = t.file(p, 0, 0);
            fs::write(
                &p,
                format!(r#"<x exif:DateTimeOriginal="2026:08:26 10:00:01.000" xmpMM:DerivedFrom="{of}" darktable:change_timestamp="63934261544231016" darktable:history_basic_hash="0" darktable:history_current_hash="{now}"/>"#),
            )
            .unwrap();
            p
        };
        let edits = put("foto/new/1.RAF.xmp", "1.RAF", "a");
        let second = put("foto/new/1_01.RAF.xmp", "1.RAF", "b");
        let theirs = put("foto/new/1_02.RAF.xmp", "1_02.RAF", "c");
        // Without edits: neither in the way nor worth a line.
        put("foto/2026/1.RAF.xmp", "1.RAF", "0");
        put("foto/pick/1.RAF.xmp", "1.RAF", "0");
        put("foto/pick/1_01.RAF.xmp", "1.RAF", "0");
        let r = run(&t.places(), 0);
        let g = r.group(Kind::Sidecars).unwrap();
        let mut got: Vec<_> = g.items.iter().map(|i| (i.path.clone(), i.keep.clone().unwrap().path, i.ticked, i.clash)).collect();
        got.sort();
        assert_eq!(got, [(edits, photo.clone(), true, false), (second.clone(), photo, true, false), (theirs, named_so, true, false)]);
        assert_eq!(r.trace.sidecars_same, 2);
        // Next to its photo a version is at home.
        fs::copy(&second, t.at("foto/2026/1_01.RAF.xmp")).unwrap();
        assert!(!paths(&run(&t.places(), 0), Kind::Sidecars).contains(&t.at("foto/2026/1_01.RAF.xmp")));
    }

    #[test]
    fn copies_go_with_their_edits() {
        let t = Tree::new("edits");
        let keep = raw(&t, "foto/2026/1.RAF", 1);
        let copy = raw(&t, "foto/new/1.RAF", 1);
        let more = raw(&t, "foto/pick/1.RAF", 1);
        fs::File::options().write(true).open(&keep).unwrap().set_modified(SystemTime::now() - DAY).unwrap();
        let side = xmp(&t, "foto/new/1.xmp", 1, "+1", 3);
        let last = xmp(&t, "foto/pick/1.xmp", 1, "+2", 1);
        let mut r = run(&t.places(), 0);
        let items = |r: &Report| r.group(Kind::Duplicates).unwrap().items.clone();
        let find = |v: &[Item], p: &Path| v.iter().find(|i| i.path == *p).cloned().unwrap();
        let k = find(&items(&r), &copy).keep.unwrap().path;
        if k != keep {
            r.keep_instead(&keep);
        }
        let look = |v: Vec<Item>| still_true(v, &t.places(), &Progress::default(), &Known::default());
        let c = look(items(&r));
        // The last edits are now with the photo that stays; the copy with others stays too.
        assert_eq!(c.fine.iter().map(|i| &i.path).collect::<Vec<_>>(), [&more]);
        assert_eq!((c.along.clone(), c.changed), (vec![last.clone()], 0));
        assert_eq!(c.clash.keys().collect::<Vec<_>>(), [&copy]);
        assert_eq!(fs::read(t.at("foto/2026/1.xmp")).unwrap(), fs::read(&last).unwrap());
        assert!(side.exists() && last.exists());
        // Choosing one without having seen the difference decides nothing, choosing after does.
        r.stay(&HashSet::from([keep.clone()]));
        assert!(!find(&items(&r), &copy).decided);
        r.group_mut(Kind::Duplicates).unwrap().items.iter_mut().filter(|i| i.path == copy).for_each(|i| i.clash = true);
        r.stay(&HashSet::from([keep.clone(), t.at("foto/2026/9.RAF")]));
        assert!(!find(&items(&r), &copy).decided);
        r.stay(&HashSet::from([keep.clone()]));
        assert!(find(&items(&r), &copy).decided);
        let c = look(vec![find(&items(&r), &copy)]);
        assert_eq!((c.fine.len(), c.along, c.clash.len()), (1, vec![side], 0));
        assert_eq!(fs::read(t.at("foto/2026/1.xmp")).unwrap(), fs::read(&last).unwrap());
    }

    #[test]
    fn another_copy_can_stay_instead() {
        let t = Tree::new("instead");
        let a = t.file("home/Pictures/a.jpg", 1, BIG);
        let b = t.file("home/Downloads/a.jpg", 1, BIG);
        let c = t.file("home/Downloads/a (1).jpg", 1, BIG);
        let mut r = run(&t.places(), 0);
        r.keep_instead(&b);
        let g = r.group(Kind::Duplicates).unwrap();
        assert!(g.items.iter().all(|i| i.keep.as_ref().unwrap().path == b));
        let mut want = vec![a, c];
        want.sort();
        assert_eq!(paths(&r, Kind::Duplicates), want);
        // All of them still pass the last look before they go.
        assert_eq!(look(&t, r.group(Kind::Duplicates).unwrap().items.clone()).len(), 2);
    }

    #[test]
    fn one_file_by_two_ways_is_no_copy() {
        let t = Tree::new("ways");
        let a = t.file("home/x/a.jpg", 1, BIG);
        let b = t.file("home/x/b.jpg", 1, BIG);
        let link = t.at("home/x/c.jpg");
        fs::hard_link(&a, &link).unwrap();
        assert!(apart(&a, &b) && !apart(&a, &link) && !apart(&link, &a));
        // Even if the scan had taken it for a copy, it stays.
        let modified = fs::metadata(&a).unwrap().modified().ok();
        let item = Item { keep: Some(Kept { path: a.clone(), raw: None, modified }), modified, ..folder_item(&link, None, BIG as u64, true) };
        let c = still_true(vec![Item { is_dir: false, ..item }], &t.places(), &Progress::default(), &Known::default());
        assert!(c.fine.is_empty() && c.changed == 0);
        assert_eq!(c.same_file, HashSet::from([link]));
    }

    /// Two shares of a server that lead to the same folder: the disks seem to
    /// be two, the file has one number.
    #[test]
    fn overlapping_shares_are_recognised() {
        let f = |p: &str, t: u64| File {
            path: p.into(),
            drive: 0,
            size: 9,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(t)),
            ..File::default()
        };
        assert!(one_on_server((&f("y/a", 1), Some((1, 7))), (&f("z/tom/a", 1), Some((2, 7)))));
        assert!(!one_on_server((&f("y/a", 1), Some((1, 7))), (&f("z/tom/a", 1), Some((2, 8)))));
        assert!(!one_on_server((&f("y/a", 1), Some((1, 7))), (&f("z/tom/a", 5), Some((2, 7)))));
        assert!(!one_on_server((&f("y/a", 1), None), (&f("z/tom/a", 1), None)));
    }

    /// The same folder as a drive and over the network.
    #[cfg(windows)]
    #[test]
    fn a_share_of_a_scanned_folder_has_no_copies() {
        let t = Tree::new("share");
        let near = std::env::temp_dir().join(t.0.file_name().unwrap());
        t.file("home/x/a.jpg", 1, BIG);
        t.file("home/x/b.jpg", 2, BIG);
        let far = PathBuf::from(format!(r"\\localhost\{}", near.display().to_string().replacen(':', "$", 1)));
        assert!(far.join("home/x/a.jpg").exists(), "{far:?}");
        assert!(!apart(&far.join("home/x/a.jpg"), &near.join("home/x/a.jpg")));
        assert!(!apart(&near.join("home/x/a.jpg"), &far.join("home/x/a.jpg")));
        assert!(apart(&near.join("home/x/a.jpg"), &far.join("home/x/b.jpg")));
        let p = Places { roots: vec![near.clone(), far.clone()], drives: vec![near, far.clone()], network: vec![far], ..Places::default() };
        let r = run(&p, 0);
        assert!(r.group(Kind::Duplicates).is_none(), "{:?}", r.group(Kind::Duplicates));
        assert_eq!(r.trace.same_file, 2);
    }

    #[cfg(unix)]
    #[test]
    fn two_names_of_one_file_are_no_copies() {
        let t = Tree::new("links");
        let a = t.file("home/a.bin", 1, BIG);
        fs::hard_link(&a, t.at("home/b.bin")).unwrap();
        std::os::unix::fs::symlink(&a, t.at("home/c.bin")).unwrap();
        assert!(run(&t.places(), 0).group(Kind::Duplicates).is_none());
    }

    #[test]
    fn programs_projects_and_the_system_are_left_alone() {
        let t = Tree::new("managed");
        for (d, extra) in [
            ("Windows/System32", None),
            ("Program Files/App", None),
            ("home/AppData/Local/App", None),
            ("games/steamapps/common/Game", None),
            ("games/Other", Some("engine.dll")),
            ("code/site", Some("package.json")),
        ] {
            t.file(&format!("{d}/data1.bin"), 1, BIG);
            t.file(&format!("{d}/data2.bin"), 1, BIG);
            t.file(&format!("{d}/.tool/data3.bin"), 1, BIG);
            t.file(&format!("{d}/old.tmp"), 1, 10);
            t.file(&format!("{d}/setup.exe"), 1, 10);
            fs::create_dir_all(t.at(&format!("{d}/sub/empty"))).unwrap();
            if let Some(x) = extra {
                t.file(&format!("{d}/{x}"), 1, 10);
            }
        }
        let r = run(&t.places(), 400);
        assert!(r.groups.is_empty(), "{:?}", r.groups);
    }

    #[test]
    fn large_files_of_programs_are_shown_as_such() {
        let t = Tree::new("large");
        for p in ["games/steamapps/pak", "home/video.mkv"] {
            let p = t.file(p, 0, 0);
            fs::File::options().write(true).open(p).unwrap().set_len(LARGE).unwrap();
        }
        let r = run(&t.places(), 0);
        let g = r.group(Kind::Large).unwrap();
        assert_eq!(g.items.len(), 2);
        assert!(g.items.iter().all(|i| !i.ticked && i.managed == i.path.starts_with(t.at("games"))));
    }

    #[test]
    fn a_whole_folder_can_stay_instead() {
        let t = Tree::new("folder-instead");
        let mut want = Vec::new();
        for (k, name) in ["1.jpg", "2.jpg", "3.jpg"].into_iter().enumerate() {
            want.push(t.file(&format!("home/a/{name}"), k as u8, BIG));
            t.file(&format!("home/b/{name}"), k as u8, BIG);
            t.file(&format!("home/c/{name}"), k as u8, BIG);
        }
        t.file("home/b/1 (1).jpg", 0, BIG);
        let mut r = run(&t.places(), 0);
        let b = t.at("home/b");
        let ticked = |r: &mut Report| r.group_mut(Kind::Duplicates).unwrap().items.iter_mut().for_each(|i| i.ticked = true);
        ticked(&mut r);
        let these = r.group(Kind::Duplicates).unwrap().items.iter().map(|i| i.path.clone()).filter(|p| p.starts_with(&b)).collect();
        r.keep_these(&these);
        let g = r.group(Kind::Duplicates).unwrap();
        assert_eq!(g.items.len(), 7);
        assert!(g.items.iter().all(|i| i.keep.as_ref().unwrap().path.parent() == Some(&b)));
        // What stayed before is listed now, and not ticked.
        let mut now: Vec<PathBuf> = g.items.iter().filter(|i| !i.ticked).map(|i| i.path.clone()).collect();
        now.sort();
        assert_eq!(now, want);
        assert_eq!(look(&t, g.items.clone()).len(), 7);
    }

    #[test]
    fn the_chosen_one_stays_and_the_others_go() {
        let t = Tree::new("choose");
        for p in ["a/1.bin", "b/1.bin", "c/1.bin"] {
            t.file(p, 1, BIG);
        }
        for p in ["a/2.bin", "b/2.bin", "b/2 more.bin"] {
            t.file(p, 2, BIG);
        }
        t.file("a/3.bin", 3, BIG);
        t.file("c/3.bin", 3, BIG);
        let mut r = run(&t.places(), 0);
        let set = |r: &Report, stem: &str| -> (PathBuf, Vec<(PathBuf, bool)>) {
            let items: Vec<&Item> = r.group(Kind::Duplicates).unwrap().items.iter().filter(|i| i.name.starts_with(stem)).collect();
            let keep = items[0].keep.as_ref().unwrap().path.clone();
            assert!(items.iter().all(|i| i.keep.as_ref().unwrap().path == keep && i.path != keep), "one stays, and is not listed");
            let mut v: Vec<_> = items.iter().map(|i| (i.path.clone(), i.ticked)).collect();
            v.sort();
            (keep, v)
        };
        for want in ["c", "a", "b", "b"] {
            assert_eq!(r.stay(&HashSet::from([t.at(want).join("1.bin")])), 1);
            let (keep, others) = set(&r, "1");
            assert_eq!(keep, t.at(want).join("1.bin"));
            assert_eq!(others, ["a", "b", "c"].iter().filter(|d| **d != want).map(|d| (t.at(d).join("1.bin"), true)).collect::<Vec<_>>());
        }
        // A folder, in all the sets that have a file there.
        let there = ["1.bin", "2.bin", "2 more.bin"].map(|n| t.at("b").join(n));
        assert_eq!(r.stay(&there.iter().cloned().collect()), 2);
        let (keep, others) = set(&r, "2");
        assert_eq!(keep.parent(), Some(t.at("b").as_path()));
        assert_eq!(others.iter().map(|x| (x.0.parent().unwrap() == t.at("a"), x.1)).collect::<Vec<_>>(), [(true, true), (false, false)]);
        let gone = look(&t, r.group(Kind::Duplicates).unwrap().items.iter().filter(|i| i.ticked).cloned().collect());
        assert!(gone.iter().all(|i| !there.contains(&i.path)) && gone.len() >= 3);
    }

    #[test]
    fn jpgs_are_found_by_their_raw_photo() {
        use crate::photos::tests as photos;
        let t = Tree::new("rawjpg");
        let own = photos::picture(1200, 800);
        let other = image::imageops::rotate180(&own);
        let put = |p: &str, b: Vec<u8>| {
            let p = t.file(p, 0, 0);
            fs::write(&p, b).unwrap();
            p
        };
        let raw = put("home/2026/DSCF1.RAF", photos::raf(&photos::jpg(&own, 80, "2026:08:26 10:00:00", "X"), 300_000));
        // Another shot of that name, from another year.
        put("home/2020/DSCF1.RAF", photos::raf(&photos::jpg(&own, 80, "2020:01:01 10:00:00", "X"), 300_001));
        let near = put("home/2026/DSCF1.JPG", photos::jpg(&own, 95, "2026:08:26 10:00:00", "X"));
        let far = put("home/jpgs/dscf1.jpg", photos::jpg(&own, 94, "2026:08:26 10:00:00", "X"));
        // Edited by something that doesn't say so.
        let edited = put("home/web/DSCF1.jpg", photos::jpg(&other, 95, "2026:08:26 10:00:00", "X"));
        put("home/lr/DSCF1.jpg", photos::jpg(&own, 95, "2026:08:26 10:00:00", "Lightroom"));
        put("home/2026/DSCF2.JPG", photos::jpg(&own, 95, "2026:08:26 10:00:00", "X"));
        let r = run(&t.places(), 0);
        let mut want = vec![near.clone(), far.clone(), edited.clone()];
        want.sort();
        assert_eq!(paths(&r, Kind::RawJpg), want);
        let items = r.group(Kind::RawJpg).unwrap().items.clone();
        assert!(items.iter().all(|i| i.keep.as_ref().unwrap().path == raw && !i.ticked));
        let known = Known::default();
        let c = still_true(items.clone(), &t.places(), &Progress::default(), &known);
        assert_eq!(c.differ, HashSet::from([edited]));
        assert_eq!((c.fine.len(), c.changed), (2, 0));
        assert_eq!(known.pictures.lock().unwrap().len(), 3);
        // Without its raw photo a JPG is the only one there is.
        fs::remove_file(&raw).unwrap();
        assert!(still_true(items, &t.places(), &Progress::default(), &known).fine.is_empty());
    }

    #[test]
    fn each_file_is_in_one_group() {
        let t = Tree::new("groups");
        let part = t.file("home/Downloads/film.mkv.part", 1, 10);
        // A part of a split archive is no leftover.
        t.file("home/Documents/x.part", 1, 10);
        let msi = t.file("home/Downloads/app.msi", 1, 10);
        let exe = t.file("home/Downloads/ToolSetup.exe", 1, 10);
        let tool = t.file("home/Downloads/tool.exe", 1, 10);
        use crate::photos::tests as photos;
        let (jpg, raw) = (t.file("home/Pictures/IMG_1.JPG", 1, 10), t.file("home/Pictures/IMG_1.RAF", 1, 10));
        let picture = photos::jpg(&photos::picture(60, 40), 90, "2026:08:26 10:00:00", "X");
        fs::write(&jpg, &picture).unwrap();
        fs::write(&raw, photos::raf(&picture, 0)).unwrap();
        t.file("home/Pictures/IMG_2.JPG", 1, 10);
        let shot = t.file("home/Pictures/Screenshots/s.png", 1, 10);
        let nested = t.at("home/stuff/a/b/c");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(t.at("home/Music")).unwrap();
        let r = run(&t.places(), 100);
        assert_eq!(paths(&r, Kind::Leftovers), vec![part]);
        assert_eq!(paths(&r, Kind::Installers), {
            let mut v = vec![msi, exe];
            v.sort();
            v
        });
        assert_eq!(paths(&r, Kind::RawJpg), vec![jpg]);
        assert_eq!(paths(&r, Kind::Screenshots), vec![shot]);
        assert_eq!(paths(&r, Kind::OldDownloads), vec![tool]);
        // Folders right in the home folder stay ("stuff", "Music").
        assert_eq!(paths(&r, Kind::Empty), vec![t.at("home/stuff/a")]);
        // Nothing is old yet today.
        let r = run(&t.places(), 0);
        assert!([Kind::Leftovers, Kind::Screenshots, Kind::OldDownloads].iter().all(|k| r.group(*k).is_none()));
    }

    #[test]
    fn a_drive_inside_another_is_only_entered_when_chosen() {
        let t = Tree::new("mounts");
        t.file("home/a.bin", 1, BIG);
        let b = t.file("disk/b.bin", 1, BIG);
        let mut p = t.places();
        p.drives.push(t.at("disk"));
        assert!(run(&p, 0).group(Kind::Duplicates).is_none());
        p.roots.push(t.at("disk"));
        let r = run(&p, 0);
        assert_eq!(r.files, 2);
        assert_eq!(r.group(Kind::Duplicates).unwrap().items.len(), 1);
        assert!(p.covers(&b));
    }

    #[test]
    fn what_changed_since_the_scan_stays() {
        let t = Tree::new("changed");
        let keep = t.file("home/Pictures/a.jpg", 1, BIG);
        let copy = t.file("home/Downloads/a.jpg", 1, BIG);
        let dir = t.at("home/x/y/z");
        fs::create_dir_all(&dir).unwrap();
        let r = run(&t.places(), 0);
        let copies = r.group(Kind::Duplicates).unwrap().items.clone();
        let empty = r.group(Kind::Empty).unwrap().items.clone();
        assert_eq!(copies[0].path, copy);
        assert_eq!(look(&t, copies.clone()).len(), 1);
        assert_eq!(look(&t, empty.clone()).len(), 1);
        fs::write(dir.join("new.txt"), "x").unwrap();
        assert!(look(&t, empty).is_empty());
        // The last copy never goes.
        fs::remove_file(&keep).unwrap();
        assert!(look(&t, copies.clone()).is_empty());
        let mut r = r;
        let out = r.take(&HashSet::from([keep]));
        assert!(out.is_empty() && r.group(Kind::Duplicates).is_none());
    }

    #[test]
    fn sweeping_takes_only_what_is_old() {
        let t = Tree::new("temp");
        t.file("tmp/old/inner/a", 1, 100);
        t.file("tmp/b", 1, 50);
        let now = SystemTime::now() + DAY * 2;
        let mut p = t.places();
        p.temp = Some(t.at("tmp"));
        let r = scan(&p, &Progress::default(), &Memory::default(), now);
        let items: Vec<_> = r.group(Kind::Temp).unwrap().items.iter().map(|i| (Kind::Temp, i.clone())).collect();
        assert_eq!(items.len(), 2);
        // As of today both are fresh: nothing goes.
        let s = sweep(&items, &AtomicUsize::new(0), SystemTime::now());
        assert_eq!((s.freed, s.failed), (0, 2));
        let s = sweep(&items, &AtomicUsize::new(0), now);
        assert_eq!((s.freed, s.failed, s.gone.len()), (150, 0, 2));
        assert!(t.at("tmp").is_dir());
    }

    #[test]
    fn a_second_scan_reads_only_what_changed() {
        let t = Tree::new("again");
        for p in ["x/a.bin", "y/a.bin", "x/b.bin", "y/b.bin"] {
            t.file(p, p.as_bytes()[2], BIG);
        }
        t.file("x/film.bin", 9, 17 * MB as usize);
        t.file("y/film.bin", 9, 17 * MB as usize);
        let memory = Memory::open(Some(t.at(".memory")));
        let scan = |m: &Memory| {
            let pr = Progress::default();
            let r = scan(&t.places(), &pr, m, SystemTime::now());
            let read: u64 = [Step::Sampling, Step::Comparing].iter().flat_map(|s| pr.lanes(*s)).map(|l| l.done.load(Ordering::Relaxed)).sum();
            (paths(&r, Kind::Duplicates), read, r.trace.remembered)
        };
        let first = scan(&memory);
        assert_eq!((first.0.len(), first.1, first.2), (3, 8, 0));
        // Also after the app was closed.
        let memory = Memory::open(Some(t.at(".memory")));
        assert_eq!(scan(&memory), (first.0.clone(), 0, 6));
        // Other contents of the same size: that shows, and nothing else is read.
        std::thread::sleep(Duration::from_millis(30));
        t.file("y/b.bin", 77, BIG);
        let (copies, read, remembered) = scan(&memory);
        assert_eq!((copies.len(), read, remembered), (2, 1, 5));
        assert!(!copies.iter().any(|p| p.ends_with("b.bin")));
        // A new file is compared with those known.
        t.file("z/a.bin", b'a', BIG);
        let (copies, read, _) = scan(&memory);
        assert_eq!((copies.len(), read), (3, 1));
    }

    #[test]
    fn a_stopped_scan_says_so() {
        let t = Tree::new("stop");
        t.file("home/a.bin", 1, BIG);
        let pr = Progress::default();
        pr.stop.store(true, Ordering::Relaxed);
        assert!(scan(&t.places(), &pr, &Memory::default(), SystemTime::now()).stopped);
    }

    #[test]
    fn the_bins_of_network_drives_are_skipped() {
        let t = Tree::new("nas");
        let a = t.file("photos/a.jpg", 1, BIG);
        for d in ["#recycle/photos", "@eaDir/x", "photos/@Recycle", "share/#snapshot/monday", "Network Trash Folder"] {
            t.file(&format!("{d}/a.jpg"), 1, BIG);
        }
        let mut p = t.places();
        p.network = p.roots.clone();
        let r = run(&p, 0);
        assert_eq!((r.files, r.groups.len()), (1, 0), "{:?}", r.groups);
        // Its own threads find the same as one thread does.
        let b = t.file("photos/deep/er/b.jpg", 1, BIG);
        fs::create_dir_all(t.at("photos/none/none")).unwrap();
        let r = run(&p, 0);
        assert_eq!(paths(&r, Kind::Empty), vec![t.at("photos/none")]);
        let copies = &r.group(Kind::Duplicates).unwrap().items;
        assert_eq!(copies.len(), 1);
        assert!([&a, &b].contains(&&copies[0].path));
    }

    #[test]
    fn progress_ends_at_the_end() {
        let t = Tree::new("progress");
        for k in 0..60 {
            t.file(&format!("home/{}/{k}/a.bin", k % 7), (k % 5) as u8, BIG);
        }
        for p in ["home/1.iso", "home/2.iso"] {
            fs::File::options().write(true).open(t.file(p, 0, 0)).unwrap().set_len(MIDDLE_FROM).unwrap();
        }
        let pr = Progress::default();
        assert_eq!(pr.status().left, None);
        scan(&t.places(), &pr, &Memory::default(), SystemTime::now());
        assert_eq!(pr.status().step, Step::Comparing);
        for s in &pr.stages {
            for l in &s.get().unwrap().lanes {
                let done = l.done.load(Ordering::Relaxed);
                assert!(done > 0);
                assert_eq!(done, l.total.load(Ordering::Relaxed));
            }
        }
    }

    /// A drive with a few huge folders among many small ones.
    #[test]
    fn the_estimate_soon_comes_close() {
        fn grow(q: &mut Queue, k: usize) {
            let at = q.folders[k].at;
            let n = match at.depth {
                0 => 12,
                1 if k % 3 == 0 => 400,
                1 => 5,
                2 => k % 9,
                3 => k % 3,
                _ => 0,
            };
            q.read(at.depth, n);
            for _ in 0..n {
                q.add(Folder { path: PathBuf::new(), parent: Some(k), at: Inside { depth: at.depth + 1, ..at }, bare: true });
            }
        }
        let mut q = Queue::default();
        q.add(Folder { path: PathBuf::new(), parent: None, at: Inside::default(), bare: true });
        let mut seen = Vec::new();
        while let Some(k) = q.next() {
            grow(&mut q, k);
            seen.push(q.estimate().1 as f64);
        }
        let all = q.folders.len();
        assert_eq!(q.estimate(), (all as u64, all as u64));
        for (k, guess) in seen.iter().enumerate().skip(all / 5) {
            let off = guess / all as f64;
            assert!((0.5..2.0).contains(&off), "after {k} of {all}: {off}");
        }
    }

    #[test]
    fn the_clock_is_calm() {
        let t0 = Instant::now();
        let secs = Duration::from_secs_f64;
        let st = |step, spent: f64, left: Option<f64>| Status { step, spent: secs(spent), left: left.map(secs), folder: PathBuf::new() };
        let mut c = Clock::default();
        assert_eq!(c.update(&st(Step::Listing, 1.0, None), t0), None);
        assert_eq!(c.update(&st(Step::Listing, 10.0, Some(30.0)), t0), Some(secs(30.0)));
        assert_eq!(c.fraction, 0.25);
        // A jump shows bit by bit, and the bar stays where it was.
        let left = c.update(&st(Step::Listing, 11.0, Some(300.0)), t0 + secs(1.0)).unwrap().as_secs_f64();
        assert!((30.0..100.0).contains(&left), "{left}");
        assert_eq!(c.fraction, 0.25);
        // The next step starts over.
        assert_eq!(c.update(&st(Step::Sampling, 5.0, None), t0), None);
        assert_eq!(c.fraction, 0.0);
    }

    #[test]
    fn names_of_copies() {
        for n in ["a (1).jpg", "a - Copy.docx", "a copy 2.txt", "a - Kopie (2).txt", "b (copy).pdf"] {
            assert!(copy_name(Path::new(n)), "{n}");
        }
        for n in ["a.jpg", "Trip (2019).jpg", "copy.txt", "photocopy.pdf", "(1).jpg"] {
            assert!(!copy_name(Path::new(n)), "{n}");
        }
    }

    /// CB_CLEANUP_BENCH=/ cargo test --release -- --ignored cleanup_speed --nocapture
    #[test]
    #[ignore]
    fn cleanup_speed() {
        let root = PathBuf::from(std::env::var_os("CB_CLEANUP_BENCH").unwrap());
        let mut p = Places::system(vec![root.clone()], vec![root]);
        p.trash = false;
        // Read it the way a network drive is read.
        if std::env::var_os("CB_CLEANUP_NETWORK").is_some() {
            p.network = p.roots.clone();
        }
        let at = std::time::Instant::now();
        let pr = Progress::default();
        let memory = Memory::open(std::env::var_os("CB_CLEANUP_MEMORY").map(PathBuf::from));
        let end = AtomicBool::new(false);
        let r = std::thread::scope(|s| {
            s.spawn(|| {
                while !end.load(Ordering::Relaxed) {
                    let st = pr.status();
                    println!("{:?} {:.1} s, left {:.1?}", st.step, st.spent.as_secs_f32(), st.left);
                    std::thread::sleep(Duration::from_millis(1000));
                }
            });
            let r = scan(&p, &pr, &memory, SystemTime::now());
            end.store(true, Ordering::Relaxed);
            r
        });
        println!("{} files, {:.2} s", r.files, at.elapsed().as_secs_f32());
        for g in &r.groups {
            println!("{:?}: {} items, {} MB", g.kind, g.items.len(), g.bytes() / MB);
        }
    }
}
