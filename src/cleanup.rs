//! The scan behind the Clean up page: one walk over the chosen drives, and
//! what it finds put into groups (duplicates, large files, old downloads...).
//! Each file lands in the first group that claims it.
//!
//! Scanning never changes anything. What may be suggested is kept narrow on
//! purpose: system folders, programs, app data and hidden folders are not even
//! looked into, and files that belong to a program or a project are only ever
//! shown as large files, never as copies or leftovers.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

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
    Screenshots,
    Empty,
}

impl Kind {
    pub const ALL: [Kind; 11] = [
        Kind::Trash,
        Kind::Temp,
        Kind::Thumbs,
        Kind::Duplicates,
        Kind::Large,
        Kind::OldDownloads,
        Kind::Installers,
        Kind::Leftovers,
        Kind::RawJpg,
        Kind::Screenshots,
        Kind::Empty,
    ];

    /// Can go for good without looking at each item. The other groups are
    /// reviewed, and go to the Recycle Bin.
    pub fn safe(self) -> bool {
        matches!(self, Kind::Trash | Kind::Temp | Kind::Thumbs)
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
            Kind::RawJpg => tr!("JPGs next to raw photos"),
            Kind::Screenshots => tr!("Old screenshots"),
            Kind::Empty => tr!("Empty folders"),
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Kind::Trash => tr!("Everything you deleted earlier. It can't be brought back after this."),
            Kind::Temp => tr!("Left behind by programs and not touched for a day or more"),
            Kind::Thumbs => tr!("They are made again when needed"),
            Kind::Duplicates => tr!("Extra copies of a file that stays. The contents were compared, not only the names."),
            Kind::Large => tr!("Files of 100 MB or more"),
            Kind::OldDownloads => tr!("In Downloads for more than 90 days"),
            Kind::Installers => tr!("Setup files and packages, usually not needed after installing"),
            Kind::Leftovers => tr!("Parts of downloads and temporary files, older than a week"),
            Kind::RawJpg => tr!("A raw photo with the same name is in the same folder"),
            Kind::Screenshots => tr!("Screenshots and screen recordings older than 30 days"),
            Kind::Empty => tr!("Folders with nothing in them, at any depth"),
        }
    }
}

/// The file that stays when a copy goes.
#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    pub path: PathBuf,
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

    /// Of a set of copies, keep the one at `path` instead.
    pub fn keep_instead(&mut self, path: &Path) {
        let Some(g) = self.group_mut(Kind::Duplicates) else { return };
        let Some(new) = g.items.iter().find(|i| i.path == path).map(|i| Kept { path: i.path.clone(), modified: i.modified }) else { return };
        let Some(old) = g.items.iter().find(|i| i.path == path).and_then(|i| i.keep.clone()) else { return };
        for i in g.items.iter_mut().filter(|i| i.keep.as_ref() == Some(&old)) {
            if i.path == path {
                i.path = old.path.clone();
                i.name = file_name(&old.path);
                i.modified = old.modified;
            }
            i.keep = Some(new.clone());
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Phase {
    /// Going through the folders.
    #[default]
    Listing,
    /// Comparing files of the same size.
    Comparing,
}

/// What a running scan shows, and how to stop it.
#[derive(Default)]
pub struct Progress {
    pub files: AtomicUsize,
    /// Bytes of possible copies: all, and compared so far.
    pub total: AtomicU64,
    pub done: AtomicU64,
    comparing: AtomicBool,
    pub stop: AtomicBool,
    pub folder: Mutex<PathBuf>,
}

impl Progress {
    pub fn phase(&self) -> Phase {
        if self.comparing.load(Ordering::Relaxed) { Phase::Comparing } else { Phase::Listing }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Where to look.
#[derive(Clone, Debug, Default)]
pub struct Places {
    /// The chosen drives.
    pub roots: Vec<PathBuf>,
    /// Every drive: one mounted inside another is only entered when chosen.
    pub drives: Vec<PathBuf>,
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

    /// Whether `p` is on one of the chosen drives.
    fn covers(&self, p: &Path) -> bool {
        self.drive_of(p).is_some_and(|d| self.roots.contains(d))
    }
}

struct File {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    /// The later of changed and created: a file unpacked or copied today can
    /// carry an old date.
    touched: Option<SystemTime>,
    managed: bool,
    downloads: bool,
    shots: bool,
    /// A JPG beside a raw photo of the same name.
    raw_twin: bool,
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
/// Folders of games and programs, wherever they are.
const PROGRAM_DIRS: [&str; 9] =
    ["steamapps", "steamlibrary", "xboxgames", "epic games", "gog games", "gog galaxy", "riot games", "node_modules", "__pycache__"];
/// A folder with one of these inside is a project.
const PROJECT_MARKS: [&str; 6] = [".git", ".svn", ".hg", "cargo.toml", "package.json", "cmakelists.txt"];
/// Folders that are one document to their program (photo libraries, catalogs).
const BUNDLES: [&str; 8] = ["lrdata", "lrlibrary", "photoslibrary", "app", "sparsebundle", "fcpbundle", "cocatalog", "cosessiondb"];
const RAW: [&str; 14] = ["dng", "raf", "cr2", "cr3", "nef", "arw", "orf", "rw2", "pef", "srw", "x3f", "3fr", "nrw", "raw"];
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
fn online_only(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    m.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

#[cfg(not(windows))]
fn online_only(_m: &std::fs::Metadata) -> bool {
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
    root: PathBuf,
    /// The drive holds a Linux system.
    linux: bool,
    files: Vec<File>,
    empty: Vec<(PathBuf, Option<SystemTime>)>,
    unread: usize,
}

impl Walk<'_> {
    fn enters(&self, path: &Path, name: &str, depth: usize) -> bool {
        let n = name.to_lowercase();
        let top = depth == 0 && (WINDOWS_TOP.contains(&n.as_str()) || self.linux && LINUX_TOP.contains(&n.as_str()));
        // "var" holds the home folders on some systems: see `scan`.
        let var = depth == 0 && self.linux && n == "var";
        !top && !var && n != "appdata" && !self.apart.contains(path)
    }

    /// Goes through `dir`. True when there is nothing in it but empty folders.
    fn dir(&mut self, dir: &Path, mut at: Inside) -> bool {
        if self.progress.stopped() {
            return false;
        }
        let Ok(list) = std::fs::read_dir(dir) else {
            self.unread += 1;
            return false;
        };
        if let Ok(mut f) = self.progress.folder.try_lock() {
            dir.clone_into(&mut f);
        }
        let place = Some(dir) == self.places.home.as_deref() || self.places.known.iter().any(|k| k == dir);
        at.downloads |= self.places.downloads.as_deref() == Some(dir);
        let mut empty = true;
        let (mut dirs, mut files) = (Vec::new(), Vec::new());
        let mut raws: HashSet<String> = HashSet::new();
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
            if RAW.contains(&ext.as_str())
                && let Some((stem, _)) = lower.rsplit_once('.')
            {
                raws.insert(stem.to_owned());
            }
            files.push((e.path(), lower, ext, meta));
        }
        for (path, lower, ext, meta) in files {
            let modified = meta.modified().ok();
            let raw_twin = matches!(ext.as_str(), "jpg" | "jpeg") && lower.rsplit_once('.').is_some_and(|(stem, _)| raws.contains(stem));
            let shots = at.shots && SHOT_EXT.contains(&ext.as_str());
            // Only what a group could want: drives hold millions of files.
            let wanted = meta.len() >= DUPE_MIN
                || at.downloads
                || shots
                || raw_twin
                || LEFTOVER.contains(&ext.as_str())
                || PACKAGES.contains(&ext.as_str())
                || ext == "exe";
            if wanted {
                self.files.push(File {
                    path,
                    size: meta.len(),
                    modified,
                    touched: modified.max(meta.created().ok()),
                    managed: at.managed,
                    downloads: at.downloads,
                    shots,
                    raw_twin,
                });
            }
        }
        let before = self.empty.len();
        for (path, lower) in dirs {
            let inside = Inside {
                depth: at.depth + 1,
                managed: at.managed || PROGRAM_DIRS.contains(&lower.as_str()) || BUNDLES.contains(&ext_of(&lower).as_str()),
                downloads: at.downloads,
                shots: at.shots || SHOT_DIRS.contains(&lower.as_str()),
            };
            empty &= self.dir(&path, inside);
        }
        // Folders right on a drive or in the home folder are there for a reason.
        let parent_is_place = dir.parent().is_some_and(|p| p == self.root || Some(p) == self.places.home.as_deref());
        if empty && !at.managed && !place && !parent_is_place && at.depth > 0 {
            // Only the outermost one is listed.
            self.empty.truncate(before);
            self.empty.push((dir.to_path_buf(), std::fs::metadata(dir).and_then(|m| m.modified()).ok()));
        }
        empty
    }
}

/// Where network file systems and other drives are mounted.
fn mounted_apart(places: &Places) -> HashSet<PathBuf> {
    let mut out: HashSet<PathBuf> = places.drives.iter().cloned().collect();
    out.extend(crate::index::network_mounts());
    out
}

pub fn scan(places: &Places, progress: &Progress, now: SystemTime) -> Report {
    let apart = mounted_apart(places);
    let mut files: Vec<File> = Vec::new();
    let mut empty = Vec::new();
    let mut unread = 0;
    // Each drive on its own thread, so a slow one doesn't hold up the others.
    let walked: Vec<Walk> = std::thread::scope(|s| {
        let running: Vec<_> = places
            .roots
            .iter()
            .filter_map(|root| {
                let apart = &apart;
                let walk = move || {
                    let linux = !cfg!(windows) && root.join("etc").is_dir() && root.join("usr").is_dir();
                    let mut w = Walk { places, apart, progress, root: root.clone(), linux, files: Vec::new(), empty: Vec::new(), unread: 0 };
                    w.dir(root, Inside::default());
                    // Fedora's image-based editions keep the home folders in /var/home.
                    let homes = root.join("var/home");
                    if linux && homes.is_dir() {
                        w.dir(&homes, Inside { depth: 1, ..Inside::default() });
                    }
                    w
                };
                // Folders can be nested very deep.
                std::thread::Builder::new().name("cleanup-walk".into()).stack_size(64 << 20).spawn_scoped(s, walk).ok()
            })
            .collect();
        running.into_iter().filter_map(|t| t.join().ok()).collect()
    });
    for w in walked {
        files.extend(w.files);
        empty.extend(w.empty);
        unread += w.unread;
    }

    let mut report = Report { files: progress.files.load(Ordering::Relaxed), unread, ..Report::default() };
    if places.trash {
        report.set(Kind::Trash, trash_items(places));
    }
    if let Some(t) = places.temp.as_ref().filter(|t| places.covers(t)) {
        report.set(Kind::Temp, temp_items(t, now, progress));
    }
    if let Some(t) = places.thumbs.as_ref().filter(|t| places.covers(t)) {
        let bytes = size_of(t);
        if bytes > 0 {
            report.set(Kind::Thumbs, vec![folder_item(t, None, bytes, true)]);
        }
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
    let raw = claim(&files, &mut taken, |f| f.raw_twin && !f.managed);
    report.set(Kind::Leftovers, leftovers);
    report.set(Kind::Installers, installers);
    report.set(Kind::RawJpg, raw);

    let pool: Vec<usize> = (0..files.len()).filter(|&k| !taken[k] && !files[k].managed && files[k].size >= DUPE_MIN).collect();
    let copies = duplicates(&files, pool, places, progress);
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
    report.set(Kind::Empty, empty.into_iter().map(|(p, m)| folder_item(&p, m, 0, false)).collect());
    report.stopped = progress.stopped();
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
    }
}

fn folder_item(p: &Path, modified: Option<SystemTime>, bytes: u64, ticked: bool) -> Item {
    Item { name: file_name(p), path: p.to_path_buf(), is_dir: true, bytes, modified, ticked, keep: None, managed: false, trash_id: None }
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
    Some((i.dwVolumeSerialNumber.into(), (i.nFileIndexHigh as u64) << 32 | i.nFileIndexLow as u64))
}

type Hash = [u8; 32];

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

/// All of a file, hashed. None when it can't be read, isn't `size` long (it is
/// being written) or the scan was stopped.
fn full_hash(p: &Path, size: u64, progress: &Progress, buf: &mut [u8]) -> Option<Hash> {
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
        progress.done.fetch_add(n as u64, Ordering::Relaxed);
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

/// Extra copies among `pool` (indexes into `files`): the same size, then the
/// same ends, then the same contents.
fn duplicates(files: &[File], pool: Vec<usize>, places: &Places, progress: &Progress) -> Vec<(usize, Item)> {
    progress.comparing.store(true, Ordering::Relaxed);
    let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    for k in pool {
        by_size.entry(files[k].size).or_default().push(k);
    }
    let mut same_ends: Vec<Vec<usize>> = Vec::new();
    for (size, group) in by_size.into_iter().filter(|(_, g)| g.len() > 1) {
        let mut seen = HashSet::new();
        let mut by_hash: HashMap<Hash, Vec<usize>> = HashMap::new();
        for k in group {
            if progress.stopped() {
                return Vec::new();
            }
            if let Some((id, h)) = sample_hash(&files[k].path, size)
                && id.is_none_or(|id| seen.insert(id))
            {
                by_hash.entry(h).or_default().push(k);
            }
        }
        same_ends.extend(by_hash.into_values().filter(|g| g.len() > 1));
    }
    let total = same_ends.iter().flatten().map(|&k| files[k].size).sum();
    progress.total.store(total, Ordering::Relaxed);
    // The big ones first: if it is stopped half way, those are the ones to have.
    same_ends.sort_by_key(|g| std::cmp::Reverse(files[g[0]].size * (g.len() as u64 - 1)));

    let casual = |p: &Path| [&places.downloads, &places.desktop].into_iter().flatten().any(|d| p.starts_with(d));
    let mut buf = vec![0u8; 1 << 20];
    let mut out = Vec::new();
    for group in same_ends {
        let mut by_hash: HashMap<Hash, Vec<usize>> = HashMap::new();
        for k in group {
            if let Some(h) = full_hash(&files[k].path, files[k].size, progress, &mut buf) {
                by_hash.entry(h).or_default().push(k);
            }
        }
        if progress.stopped() {
            break;
        }
        for mut same in by_hash.into_values().filter(|g| g.len() > 1) {
            // What stays: rather not the one lying in Downloads or on the
            // desktop or called "copy", then the oldest.
            same.sort_by_key(|&k| {
                let f = &files[k];
                (casual(&f.path), copy_name(&f.path), f.touched, f.path.clone())
            });
            let keep = &files[same[0]];
            for &k in &same[1..] {
                let f = &files[k];
                let mut i = file_item(f);
                // A copy elsewhere may well be a backup: that is for the user to say.
                i.ticked = casual(&f.path) || f.path.parent() == keep.path.parent();
                i.keep = Some(Kept { path: keep.path.clone(), modified: keep.modified });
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

/// Look at reviewed items once more before they go: the files may have changed
/// since the scan. Returns those that are still what the list said.
pub fn still_true(items: Vec<Item>) -> Vec<Item> {
    fn nothing_inside(p: &Path) -> bool {
        std::fs::read_dir(p).is_ok_and(|mut l| l.all(|e| e.is_ok_and(|e| e.file_type().is_ok_and(|t| t.is_dir()) && nothing_inside(&e.path()))))
    }
    fn same(p: &Path, bytes: u64, modified: Option<SystemTime>) -> bool {
        p.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == bytes && m.modified().ok() == modified)
    }
    let going: HashSet<PathBuf> = items.iter().map(|i| i.path.clone()).collect();
    items
        .into_iter()
        .filter(|i| {
            if i.is_dir {
                return i.path.is_dir() && nothing_inside(&i.path);
            }
            same(&i.path, i.bytes, i.modified)
                && i.keep.as_ref().is_none_or(|k| !going.contains(&k.path) && same(&k.path, i.bytes, k.modified))
        })
        .collect()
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
        scan(p, &Progress::default(), SystemTime::now() + DAY * days)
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
        // The oldest outside Downloads stays.
        fs::File::options().write(true).open(&backup).unwrap().set_modified(SystemTime::now() + DAY).unwrap();
        let r = run(&t.places(), 0);
        assert_eq!(paths(&r, Kind::Duplicates), {
            let mut v = vec![backup.clone(), down.clone()];
            v.sort();
            v
        });
        for i in &r.group(Kind::Duplicates).unwrap().items {
            assert_eq!(i.keep.as_ref().unwrap().path, keep);
            // A copy in Downloads is ticked, a possible backup is not.
            assert_eq!(i.ticked, i.path == down);
        }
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
        assert_eq!(still_true(r.group(Kind::Duplicates).unwrap().items.clone()).len(), 2);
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
    fn each_file_is_in_one_group() {
        let t = Tree::new("groups");
        let part = t.file("home/Downloads/film.mkv.part", 1, 10);
        // A part of a split archive is no leftover.
        t.file("home/Documents/x.part", 1, 10);
        let msi = t.file("home/Downloads/app.msi", 1, 10);
        let exe = t.file("home/Downloads/ToolSetup.exe", 1, 10);
        let tool = t.file("home/Downloads/tool.exe", 1, 10);
        let jpg = t.file("home/Pictures/IMG_1.JPG", 1, 10);
        t.file("home/Pictures/IMG_1.CR3", 1, 10);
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
        assert_eq!(still_true(copies.clone()).len(), 1);
        assert_eq!(still_true(empty.clone()).len(), 1);
        fs::write(dir.join("new.txt"), "x").unwrap();
        assert!(still_true(empty).is_empty());
        // The last copy never goes.
        fs::remove_file(&keep).unwrap();
        assert!(still_true(copies.clone()).is_empty());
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
        let r = scan(&p, &Progress::default(), now);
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
    fn a_stopped_scan_says_so() {
        let t = Tree::new("stop");
        t.file("home/a.bin", 1, BIG);
        let pr = Progress::default();
        pr.stop.store(true, Ordering::Relaxed);
        assert!(scan(&t.places(), &pr, SystemTime::now()).stopped);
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
        let at = std::time::Instant::now();
        let r = scan(&p, &Progress::default(), SystemTime::now());
        println!("{} files, {:.2} s", r.files, at.elapsed().as_secs_f32());
        for g in &r.groups {
            println!("{:?}: {} items, {} MB", g.kind, g.items.len(), g.bytes() / MB);
        }
    }
}
