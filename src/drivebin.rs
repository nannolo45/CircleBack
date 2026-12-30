//! CircleBack's own bin, for drives that have no Recycle Bin (network drives,
//! USB sticks). It is a hidden folder at the top of the drive, so putting
//! something in is a rename: quick, and nothing is copied.
//!
//! Each delete gets a folder of its own in there, with the items and a note
//! that says where they were and when they were deleted. The note is written
//! before anything moves, so a crash or a lost connection leaves nothing
//! without its origin. Places are noted from the top of the drive: they still
//! hold when the drive gets another letter or another computer looks.

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::fs;
use crate::recycle::no_bin;

pub const DIR: &str = ".CircleBack-Bin";
const NOTE: &str = "circleback-bin.json";

/// Use it at all (Settings > General).
pub static ON: AtomicBool = AtomicBool::new(true);
/// Goes up whenever something in a bin changed.
static CHANGES: AtomicU64 = AtomicU64::new(0);
/// Network folders without a drive letter that have a bin: no list of drives
/// shows them.
static SHARES: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

#[derive(Serialize, Deserialize)]
struct Note {
    /// Unix time, in seconds.
    deleted: i64,
    items: Vec<Noted>,
}

#[derive(Serialize, Deserialize)]
struct Noted {
    /// Its name in here.
    stored: String,
    /// Where it was, from the top of the drive, with "/" between the names.
    from: String,
}

/// Something in a bin.
#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    /// Where it is now.
    pub path: PathBuf,
    pub name: String,
    /// Where it was. None: the note is lost.
    pub from: Option<PathBuf>,
    /// The top of its drive.
    pub root: PathBuf,
    pub is_dir: bool,
    /// Of a file.
    pub size: u64,
    pub deleted: Option<SystemTime>,
}

impl Kept {
    /// Where it goes when it is put back.
    pub fn home(&self) -> PathBuf {
        self.from.clone().unwrap_or_else(|| self.root.join(&self.name))
    }

    /// Deleted more than `days` ago. What has no date, or one that is still to
    /// come (a wrong clock), never counts as old.
    pub fn older_than(&self, days: u32, now: SystemTime) -> bool {
        let age = self.deleted.and_then(|t| now.duration_since(t).ok());
        age.is_some_and(|a| a >= Duration::from_secs(u64::from(days) * 86_400))
    }
}

pub fn changes() -> u64 {
    CHANGES.load(Ordering::Relaxed)
}

fn changed() {
    CHANGES.fetch_add(1, Ordering::Relaxed);
}

pub fn shares() -> Vec<PathBuf> {
    SHARES.lock().map(|s| s.iter().cloned().collect()).unwrap_or_default()
}

pub fn remember_shares(all: &[PathBuf]) {
    if let Ok(mut s) = SHARES.lock() {
        s.extend(all.iter().cloned());
    }
}

#[cfg(test)]
thread_local! {
    /// Tests: this folder stands for a drive without a Recycle Bin.
    pub static DRIVE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub fn test_drive(p: &Path) -> Option<PathBuf> {
    DRIVE.with(|d| d.borrow().clone()).filter(|d| p.starts_with(d))
}

/// The top of the drive `p` is on, if that is one that gets a bin. Built-in
/// disks don't: they have a Recycle Bin, and where it is turned off or too
/// small the user is asked, as Windows does.
pub fn root_for(p: &Path) -> Option<PathBuf> {
    ON.load(Ordering::Relaxed).then(|| drive_top(p))?
}

fn drive_top(p: &Path) -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(d) = test_drive(p) {
        return Some(d);
    }
    if let Some(d) = std::env::var_os("CIRCLEBACK_BIN_ROOT").map(PathBuf::from).filter(|d| p.starts_with(d)) {
        return Some(d);
    }
    top_of(p)
}

#[cfg(windows)]
fn top_of(p: &Path) -> Option<PathBuf> {
    use std::path::Prefix;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    let mut parts = p.components();
    let Some(Component::Prefix(x)) = parts.next() else { return None };
    if !matches!(parts.next(), Some(Component::RootDir)) {
        return None;
    }
    let mut root = PathBuf::from(x.as_os_str());
    root.push("\\");
    match x.kind() {
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) => Some(root),
        Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
            let name = windows::core::HSTRING::from(format!("{}:\\", d as char));
            // DRIVE_REMOVABLE, DRIVE_REMOTE
            matches!(unsafe { GetDriveTypeW(&name) }, 2 | 4).then_some(root)
        }
        _ => None,
    }
}

#[cfg(unix)]
fn top_of(p: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let p = p.parent()?.canonicalize().ok()?;
    let dev = p.metadata().ok()?.dev();
    let top = p.ancestors().take_while(|a| a.metadata().is_ok_and(|m| m.dev() == dev)).last()?;
    // Not on the system's own disk.
    (top != Path::new("/")).then(|| top.to_path_buf())
}

/// All drives that may have a bin. Doesn't ask the drives anything.
pub fn roots() -> Vec<PathBuf> {
    #[cfg(windows)]
    let mut out = fs::drives_where(|t| t == 2 || t == 4);
    #[cfg(target_os = "linux")]
    let mut out: Vec<PathBuf> = crate::linux::mounts().into_iter().map(|m| m.path).filter(|p| p != Path::new("/")).collect();
    #[cfg(not(any(windows, target_os = "linux")))]
    let mut out: Vec<PathBuf> = Vec::new();
    out.extend(shares());
    // For tests and screenshots: a folder that stands for a drive.
    out.extend(std::env::var_os("CIRCLEBACK_BIN_ROOT").map(PathBuf::from));
    out
}

/// `p` from the top of the drive. None: it can't be written down as text, or
/// it is not below `root`.
fn place(root: &Path, p: &Path) -> Option<String> {
    let mut names = Vec::new();
    for c in p.strip_prefix(root).ok()?.components() {
        let Component::Normal(n) = c else { return None };
        names.push(n.to_str()?);
    }
    (!names.is_empty()).then(|| names.join("/"))
}

/// The other way round. The note is on a drive others may write to, so it
/// must not lead out of the drive.
fn from_place(root: &Path, s: &str) -> Option<PathBuf> {
    let mut out = root.to_path_buf();
    for n in s.split('/') {
        let mut c = Path::new(n).components();
        match (c.next(), c.next()) {
            (Some(Component::Normal(x)), None) if x == n && !(cfg!(windows) && n.contains(':')) => out.push(n),
            _ => return None,
        }
    }
    Some(out)
}

/// A name of its own in the bin: "3-photo.jpg", cut if it would be too long.
fn stored_name(k: usize, name: &str) -> String {
    let full = format!("{k}-{name}");
    if full.len() <= 200 {
        return full;
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).filter(|e| e.len() <= 16);
    let mut cut = 150;
    while !full.is_char_boundary(cut) {
        cut -= 1;
    }
    match ext {
        Some(e) => format!("{}.{e}", &full[..cut]),
        None => full[..cut].trim_end_matches([' ', '.']).to_owned(),
    }
}

/// The bin's folder, made if it is not there.
fn bin_dir(root: &Path) -> io::Result<PathBuf> {
    let dir = root.join(DIR);
    match std::fs::create_dir(&dir) {
        Ok(()) => hide(&dir),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            // A link would lead somewhere else.
            if !dir.symlink_metadata()?.is_dir() {
                return Err(e);
            }
        }
        Err(e) => return Err(e),
    }
    Ok(dir)
}

#[cfg(windows)]
fn hide(dir: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW};
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let _ = unsafe { SetFileAttributesW(windows::core::PCWSTR(wide.as_ptr()), FILE_ATTRIBUTE_HIDDEN) };
}

#[cfg(not(windows))]
fn hide(_: &Path) {}

/// A new folder in the bin with the note in it.
fn new_batch(root: &Path, items: Vec<Noted>) -> io::Result<PathBuf> {
    static N: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let name = format!("{}-{}-{}", now.as_millis(), std::process::id(), N.fetch_add(1, Ordering::Relaxed));
    let dir = bin_dir(root)?.join(name);
    std::fs::create_dir(&dir)?;
    let write = || {
        let mut f = std::fs::File::create_new(dir.join(NOTE))?;
        serde_json::to_writer(&mut f, &Note { deleted: now.as_secs() as i64, items })?;
        f.sync_all()
    };
    if let Err(e) = write() {
        tidy(&dir);
        return Err(e);
    }
    Ok(dir)
}

/// Remove the folder of a delete once nothing is left in it.
fn tidy(batch: &Path) {
    // Nothing of the storage's own bin.
    if batch.parent().and_then(Path::file_name).is_none_or(|n| n != DIR) {
        return;
    }
    let only_note = std::fs::read_dir(batch).is_ok_and(|mut d| d.all(|e| e.is_ok_and(|e| e.file_name() == NOTE)));
    if only_note {
        let _ = std::fs::remove_file(batch.join(NOTE));
        let _ = std::fs::remove_dir(batch);
    }
}

/// In a bin, or around it: that can't go in there. What is in the storage's bin
/// was deleted before.
fn is_bin(root: &Path, p: &Path) -> bool {
    let first = p.strip_prefix(root).ok().and_then(|r| r.components().next());
    first.is_none_or(|c| {
        let n = c.as_os_str().to_string_lossy();
        n.eq_ignore_ascii_case(DIR) || is_network(root) && STORAGE_BINS.iter().any(|b| n.eq_ignore_ascii_case(b))
    })
}

/// What network storage calls its own bin, at the top of a share: Synology,
/// QNAP, Unraid, and others with Samba.
const STORAGE_BINS: [&str; 4] = ["#recycle", "@Recycle", ".Recycle.Bin", ".recycle"];

/// The bin folder of the network storage itself, if there is one to see. That
/// doesn't mean that it is in use.
pub fn storage_folder(root: &Path) -> Option<PathBuf> {
    if !is_network(root) {
        return None;
    }
    STORAGE_BINS.iter().map(|n| root.join(n)).find(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()))
}

/// The folder in which to look for what the storage keeps: its bin, or our
/// folder in there if all that is in the bin is hidden. The storage keeps the
/// place of what it catches, so what is deleted from our bin is in a hidden
/// `.CircleBack-Bin` again (seen on a UGREEN, with 958 GB in a `#recycle` that
/// looked empty). None: there is nothing to see, which says nothing about the
/// space, because the storage may not let us see it.
pub fn seen_in(bin: &Path) -> Option<PathBuf> {
    let mut any = false;
    for e in std::fs::read_dir(bin).into_iter().flatten().flatten() {
        let name = e.file_name();
        if name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        if !name.to_string_lossy().starts_with('.') {
            return Some(bin.to_path_buf());
        }
        any = true;
    }
    any.then(|| ours_in(bin).unwrap_or_else(|| bin.to_path_buf()))
}

/// Where the storage keeps what was deleted from our bin.
pub fn ours_in(bin: &Path) -> Option<PathBuf> {
    Some(bin.join(DIR)).filter(|p| p.is_dir())
}

/// The top of the network drive where `p` is deleted for good: the storage may
/// keep it in a bin of its own. Not for what is in that bin already.
pub fn may_be_kept(p: &Path) -> Option<PathBuf> {
    let root = drive_top(p).filter(|r| is_network(r))?;
    (!is_bin(&root, p) || is_ours_somewhere(&root, p)).then_some(root)
}

/// The bin of the network storage that `p` is in.
fn storage_with(p: &Path) -> Option<PathBuf> {
    let root = drive_top(p).filter(|r| is_network(r))?;
    let mut inside = p.strip_prefix(&root).ok()?.components();
    let first = inside.next()?.as_os_str();
    inside.next()?;
    STORAGE_BINS.iter().any(|b| first.eq_ignore_ascii_case(b)).then(|| root.join(first))
}

/// By its name only, for texts: in a bin of a network storage.
pub fn by_storage(p: &Path) -> bool {
    p.ancestors().skip(1).filter_map(Path::file_name).any(|n| STORAGE_BINS.iter().any(|b| n.eq_ignore_ascii_case(b)))
}

/// What is in the storage's own bin, hidden folders too. The storage keeps the
/// place of each file, so a folder in there that still exists on the drive is
/// only the way to what was deleted, and is gone through; any other was deleted
/// itself. After `LONG` folders are shown as they are.
pub fn list_storage(root: &Path) -> io::Result<Vec<Kept>> {
    const LONG: Duration = Duration::from_secs(20);
    const MANY: usize = 50_000;
    let Some(bin) = storage_folder(root) else { return Ok(Vec::new()) };
    let start = Instant::now();
    let mut out = list_batches(root, &bin.join(DIR)).unwrap_or_default();
    let mut dirs = vec![(bin.clone(), root.to_path_buf())];
    while let Some((dir, was)) = dirs.pop() {
        let inside = match std::fs::read_dir(&dir) {
            Err(e) if dir == bin => return Err(e),
            Err(_) => {
                let name = fs::display_name(&dir);
                out.push(Kept { path: dir, name, from: Some(was), root: root.to_path_buf(), is_dir: true, size: 0, deleted: None });
                continue;
            }
            Ok(d) => d,
        };
        for e in inside.flatten() {
            let n = e.file_name();
            if dir == bin && (n == DIR || n.eq_ignore_ascii_case("desktop.ini")) {
                continue;
            }
            let Ok(m) = e.metadata() else { continue };
            let from = was.join(&n);
            if m.is_dir() && out.len() < MANY && start.elapsed() < LONG && from.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                dirs.push((e.path(), from));
                continue;
            }
            let size = if m.is_file() { m.len() } else { 0 };
            out.push(Kept { path: e.path(), name: n.to_string_lossy().into_owned(), from: Some(from), root: root.to_path_buf(), is_dir: m.is_dir(), size, deleted: None });
        }
    }
    out.sort_by(|a, b| b.deleted.cmp(&a.deleted).then_with(|| fs::natural_cmp(&a.name, &b.name)));
    Ok(out)
}

/// After `stored` left its bin: what was only there for it goes too.
fn tidy_after(stored: &Path) {
    let Some(bin) = storage_with(stored) else { return stored.parent().into_iter().for_each(tidy) };
    for d in stored.ancestors().skip(1).take_while(|d| *d != bin) {
        tidy(d);
        // Goes only if it is empty.
        if std::fs::remove_dir(d).is_err() && d.symlink_metadata().is_ok() {
            break;
        }
    }
}

fn is_ours_somewhere(root: &Path, p: &Path) -> bool {
    p.strip_prefix(root).is_ok_and(|r| r.components().next().is_some_and(|c| c.as_os_str().eq_ignore_ascii_case(DIR)))
}

fn is_network(root: &Path) -> bool {
    #[cfg(test)]
    if test_drive(root).is_some() {
        return true;
    }
    crate::recycle::drive_of(root).1 || std::env::var_os("CIRCLEBACK_BIN_ROOT").is_some_and(|r| root == Path::new(&r))
}

/// Where the network storage puts what is deleted, if it does so: the folder
/// can be there with the bin turned off, and then nobody would ever empty it.
/// Found out with a small file, once an hour.
fn storage_bin(root: &Path) -> Option<PathBuf> {
    const AGAIN: Duration = Duration::from_secs(60 * 60);
    type Tried = HashMap<PathBuf, (Instant, Option<PathBuf>)>;
    static TRIED: Mutex<Option<Tried>> = Mutex::new(None);
    let folder = storage_folder(root)?;
    // Held meanwhile: one try is enough for jobs side by side.
    let mut tried = TRIED.lock().unwrap_or_else(|e| e.into_inner());
    let tried = tried.get_or_insert_default();
    if let Some((at, found)) = tried.get(root)
        && at.elapsed() < AGAIN
        && found.as_ref().is_none_or(|f| f.is_dir())
    {
        return found.clone();
    }
    let found = try_storage_bin(root, &folder);
    tried.insert(root.to_path_buf(), (Instant::now(), found.clone()));
    found
}

fn try_storage_bin(root: &Path, folder: &Path) -> Option<PathBuf> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let name = format!("CircleBack test {}-{}.txt", now.as_millis(), std::process::id());
    let file = root.join(&name);
    let text = "CircleBack looks where deleted files go. This file can be deleted.\r\n";
    let made = std::fs::File::create_new(&file).and_then(|mut f| io::Write::write_all(&mut f, text.as_bytes()));
    let gone = std::fs::remove_file(&file);
    if made.is_err() || gone.is_err() {
        return None;
    }
    #[cfg(test)]
    tests::storage_takes(&file, text);
    for wait in [0, 200, 800] {
        std::thread::sleep(Duration::from_millis(wait));
        // Some have a folder in there for each user.
        let users = std::fs::read_dir(folder).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).take(200);
        for d in std::iter::once(folder.to_path_buf()).chain(users) {
            let there = d.join(&name);
            if there.symlink_metadata().is_ok() {
                let _ = std::fs::remove_file(&there);
                return Some(d);
            }
        }
    }
    None
}

/// Where the storage would have put it: with the folders it was in.
fn into_storage_bin(root: &Path, bin: &Path, p: &Path, patience: &mut bool) -> io::Result<PathBuf> {
    if is_bin(root, p) {
        return Err(no_bin());
    }
    let to = bin.join(p.strip_prefix(root).map_err(|_| no_bin())?);
    let (dir, name) = to.parent().zip(to.file_name()).ok_or_else(no_bin)?;
    p.symlink_metadata()?;
    std::fs::create_dir_all(dir)?;
    let to = fs::unique_dest(dir, &name.to_string_lossy());
    rename_patiently(p, &to, patience)?;
    // Only what can be seen there can be put back later.
    if to.symlink_metadata().is_err() {
        rename_patiently(&to, p, patience)?;
        return Err(no_bin());
    }
    Ok(to)
}

/// In our own bin, not in that of the network storage.
pub fn is_ours(kept: &Path) -> bool {
    kept.ancestors().nth(2).and_then(Path::file_name).is_some_and(|n| n == DIR)
}

/// Move `paths`, all on the drive `root`, into its bin: the one the network
/// storage has of its own if that works, else ours. Always a rename on the same
/// drive, never a copy. One answer for each, in their order: where it is now.
/// What no bin can take stays where it is, with an error that
/// `recycle::can_only_delete` knows.
pub fn put(root: &Path, paths: &[PathBuf]) -> Vec<io::Result<PathBuf>> {
    // On Linux the drive is found by its real path.
    let real = |p: &PathBuf| match (p.parent().and_then(|d| d.canonicalize().ok()), p.file_name()) {
        (Some(d), Some(n)) if cfg!(unix) => d.join(n),
        _ => p.clone(),
    };
    let mut patience = true;
    let mut out: Vec<Option<io::Result<PathBuf>>> = paths.iter().map(|_| None).collect();
    if let Some(bin) = storage_bin(root) {
        for (p, o) in paths.iter().zip(&mut out) {
            match into_storage_bin(root, &bin, &real(p), &mut patience) {
                Ok(to) => *o = Some(Ok(to)),
                // Ours may still take it, unless it is out of sight now.
                Err(e) if real(p).symlink_metadata().is_err() => *o = Some(Err(e)),
                Err(_) => {}
            }
        }
        if out.iter().any(Option::is_some) {
            changed();
        }
    }
    let left: Vec<PathBuf> = paths.iter().zip(&out).filter(|(_, o)| o.is_none()).map(|(p, _)| p.clone()).collect();
    let mut ours = if left.is_empty() { Vec::new() } else { put_in_ours(root, &left, real, &mut patience) }.into_iter();
    out.into_iter().map(|o| o.or_else(|| ours.next()).unwrap_or_else(|| Err(no_bin()))).collect()
}

fn put_in_ours(root: &Path, paths: &[PathBuf], real: impl Fn(&PathBuf) -> PathBuf, patience: &mut bool) -> Vec<io::Result<PathBuf>> {
    let stored: Vec<Option<(String, String)>> = paths
        .iter()
        .enumerate()
        .map(|(k, p)| {
            let p = real(p);
            let from = place(root, &p).filter(|_| !is_bin(root, &p))?;
            Some((stored_name(k, p.file_name()?.to_str()?), from))
        })
        .collect();
    let items: Vec<Noted> = stored.iter().flatten().map(|(s, f)| Noted { stored: s.clone(), from: f.clone() }).collect();
    let batch = if items.is_empty() { None } else { new_batch(root, items).ok() };
    let Some(batch) = batch else { return paths.iter().map(|_| Err(no_bin())).collect() };
    let out: Vec<io::Result<PathBuf>> = paths
        .iter()
        .zip(&stored)
        .map(|(p, s)| {
            let to = batch.join(&s.as_ref().ok_or_else(no_bin)?.0);
            match rename_patiently(p, &to, patience) {
                Ok(()) => Ok(to),
                // Another disk is mounted in this folder.
                Err(e) if e.kind() == io::ErrorKind::CrossesDevices => Err(no_bin()),
                Err(e) => Err(e),
            }
        })
        .collect();
    if out.iter().any(Result::is_ok) {
        #[cfg(windows)]
        if matches!(root.components().next(), Some(Component::Prefix(x)) if matches!(x.kind(), std::path::Prefix::UNC(..))) {
            remember_shares(&[root.to_path_buf()]);
        }
        changed();
    } else {
        tidy(&batch);
    }
    out
}

/// Windows refuses to move a folder while anything in it is open, if only for
/// a moment (seen right after files were written over the network). `patience`
/// ends with the first folder that waiting didn't help.
fn rename_patiently(from: &Path, to: &Path, patience: &mut bool) -> io::Result<()> {
    let mut r = std::fs::rename(from, to);
    if !cfg!(windows) || r.is_ok() || !*patience || !from.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return r;
    }
    for ms in [100, 300, 700, 1500] {
        // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION
        if !matches!(&r, Err(e) if matches!(e.raw_os_error(), Some(5 | 32))) {
            return r;
        }
        std::thread::sleep(Duration::from_millis(ms));
        r = std::fs::rename(from, to);
    }
    *patience = r.is_ok();
    r
}

/// What is in the bin of a drive, newest first.
pub fn list(root: &Path) -> io::Result<Vec<Kept>> {
    list_batches(root, &root.join(DIR))
}

/// `at`: our bin, or what the storage caught of it.
fn list_batches(root: &Path, at: &Path) -> io::Result<Vec<Kept>> {
    let ours = at.parent() == Some(root);
    let mut out = Vec::new();
    let batches = match std::fs::read_dir(at) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        r => r?,
    };
    for b in batches.flatten() {
        if !b.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = b.path();
        // Of a delete that isn't all gone the note is still with the rest.
        let note = std::fs::read(dir.join(NOTE)).or_else(|e| if ours { Err(e) } else { std::fs::read(root.join(DIR).join(b.file_name()).join(NOTE)) });
        let note: Option<Note> = note.ok().and_then(|t| serde_json::from_slice(&t).ok());
        // The folder's name has the time too.
        let named = b.file_name().to_string_lossy().split('-').next().and_then(|t| t.parse::<u64>().ok());
        let secs = note.as_ref().and_then(|n| u64::try_from(n.deleted).ok()).or(named.map(|ms| ms / 1000));
        let deleted = secs.and_then(|s| UNIX_EPOCH.checked_add(Duration::from_secs(s)));
        let places: HashMap<String, String> = note.into_iter().flat_map(|n| n.items).map(|i| (i.stored, i.from)).collect();
        // One that can't be read must not look empty: it still takes up space.
        let inside = match std::fs::read_dir(&dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            // Shown as a whole, so that it isn't overlooked.
            Err(_) if !ours => {
                let name = b.file_name().to_string_lossy().into_owned();
                out.push(Kept { path: dir, name, from: None, root: root.to_path_buf(), is_dir: true, size: 0, deleted });
                continue;
            }
            r => r?,
        };
        for e in inside.flatten() {
            if e.file_name() == NOTE {
                continue;
            }
            let Ok(m) = e.metadata() else { continue };
            let stored = e.file_name().to_string_lossy().into_owned();
            let from = places.get(&stored).and_then(|p| from_place(root, p));
            let name = match from.as_ref().and_then(|p| p.file_name()) {
                Some(n) => n.to_string_lossy().into_owned(),
                None => match stored.split_once('-') {
                    Some((k, n)) if k.parse::<usize>().is_ok() && !n.is_empty() => n.to_owned(),
                    _ => stored,
                },
            };
            out.push(Kept { path: e.path(), name, from, root: root.to_path_buf(), is_dir: m.is_dir(), size: if m.is_file() { m.len() } else { 0 }, deleted });
        }
    }
    out.sort_by(|a, b| b.deleted.cmp(&a.deleted).then_with(|| fs::natural_cmp(&a.name, &b.name)));
    Ok(out)
}

/// Put something back at `to`, which must be free.
pub fn take_out(stored: &Path, to: &Path) -> io::Result<()> {
    if to.symlink_metadata().is_ok() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, trf!("{} already exists", to.display())));
    }
    if stored.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return Err(io::Error::new(io::ErrorKind::NotFound, tr!("it is no longer in the bin")));
    }
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::rename(stored, to)?;
    tidy_after(stored);
    changed();
    Ok(())
}

/// Delete something in a bin for good.
/// `each` hears how it goes on, and can end it.
pub fn purge(stored: &Path, each: &mut crate::tally::Each) -> io::Result<()> {
    // Only ever what is in a bin: <drive>/DIR/<delete>/<item>, or in that of
    // the storage.
    let storage = storage_with(stored);
    if storage.is_none() && !is_ours(stored) || stored.file_name().is_none_or(|n| n == NOTE) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let r = match crate::tally::remove(stored, each) {
        Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied => {
            // Windows doesn't delete what is marked read-only.
            writable(stored);
            crate::tally::remove(stored, each)
        }
        r => r,
    };
    match r {
        // Gone already, unless its name is one that only the drive can find.
        Err(e) if e.kind() != io::ErrorKind::NotFound || listed(stored) => return Err(e),
        _ => {}
    }
    if let Some(bin) = &storage {
        // Not refused, but there all the same, or caught once more.
        let again = stored.strip_prefix(bin.parent().unwrap_or(bin)).is_ok_and(|r| bin.join(r).symlink_metadata().is_ok());
        if again || stored.symlink_metadata().is_ok() {
            return Err(io::Error::other(tr!("the network drive kept it: delete it on the drive's own web page")));
        }
    }
    tidy_after(stored);
    changed();
    Ok(())
}

fn listed(p: &Path) -> bool {
    let inside = p.parent().and_then(|d| std::fs::read_dir(d).ok());
    inside.into_iter().flatten().flatten().any(|e| Some(e.file_name().as_os_str()) == p.file_name())
}

fn writable(p: &Path) {
    let Ok(m) = p.symlink_metadata() else { return };
    if m.file_type().is_symlink() {
        return;
    }
    let mut perm = m.permissions();
    if perm.readonly() && m.is_file() {
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        let _ = std::fs::set_permissions(p, perm);
    }
    if m.is_dir() {
        std::fs::read_dir(p).into_iter().flatten().flatten().for_each(|e| writable(&e.path()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cb-bin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }

    thread_local! {
        /// The storage's bin of these tests: where it puts deleted files.
        static STORAGE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    }

    pub fn storage_takes(file: &Path, text: &str) {
        STORAGE.with(|s| {
            if let Some(d) = &*s.borrow() {
                std::fs::write(d.join(file.file_name().unwrap()), text).unwrap();
            }
        });
    }

    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }

    #[test]
    fn the_storages_own_bin_comes_first() {
        // Directly in there, or in a folder for the user.
        for user in ["", "tom"] {
            let d = drive(&format!("storage{user}"));
            DRIVE.with(|x| *x.borrow_mut() = Some(d.clone()));
            let bin = d.join("#recycle").join(user);
            std::fs::create_dir_all(&bin).unwrap();
            STORAGE.with(|s| *s.borrow_mut() = Some(bin.clone()));
            std::fs::create_dir_all(d.join("a/sub")).unwrap();
            std::fs::write(d.join("a/x.txt"), "one").unwrap();
            let first = put(&d, &[d.join("a/x.txt")]).pop().unwrap().unwrap();
            assert_eq!(first, bin.join("a/x.txt"));
            std::fs::write(d.join("a/x.txt"), "two").unwrap();
            let r: Vec<_> = put(&d, &[d.join("a/x.txt"), d.join("a/sub"), first.clone()]);
            let second = r[0].as_ref().unwrap();
            assert!(!is_ours(second) && second != &first);
            assert_eq!((std::fs::read_to_string(&first).unwrap(), std::fs::read_to_string(second).unwrap()), ("one".into(), "two".into()));
            assert_eq!(r[1].as_ref().unwrap(), &bin.join("a/sub"));
            // What is in there already isn't put in a bin again.
            assert!(crate::recycle::can_only_delete(r[2].as_ref().unwrap_err()));
            // Neither our bin nor the test file is left.
            assert_eq!((names(&d), names(&bin)), (vec!["#recycle".into(), "a".into()], vec!["a".into()]));
            take_out(second, &d.join("a/x.txt")).unwrap();
            assert_eq!(std::fs::read_to_string(d.join("a/x.txt")).unwrap(), "two");
            assert!(bin.is_dir());
            std::fs::remove_dir_all(&d).unwrap();
        }
    }

    #[test]
    fn the_storages_bin_can_be_seen_and_emptied() {
        let d = drive("storage-list");
        DRIVE.with(|x| *x.borrow_mut() = Some(d.clone()));
        let bin = d.join("#recycle");
        let batch = bin.join(DIR).join("86400000-1-1");
        std::fs::create_dir_all(batch.join("0-Foto")).unwrap();
        std::fs::write(batch.join("0-Foto/x.raf"), "raf").unwrap();
        std::fs::write(batch.join(NOTE), r#"{"deleted":86400,"items":[{"stored":"0-Foto","from":"a/Foto"}]}"#).unwrap();
        // "a" is still on the drive, "gone" and "a/old" are not.
        std::fs::create_dir(d.join("a")).unwrap();
        std::fs::create_dir_all(bin.join("a/old")).unwrap();
        std::fs::create_dir_all(bin.join("gone")).unwrap();
        std::fs::write(bin.join("a/f.txt"), "f").unwrap();
        std::fs::write(bin.join("Desktop.ini"), "").unwrap();
        let rows = list_storage(&d).unwrap();
        let was: Vec<_> = rows.iter().map(|k| (k.name.as_str(), k.home().strip_prefix(&d).unwrap().to_string_lossy().replace('\\', "/"), k.is_dir)).collect();
        assert_eq!(was, [("Foto", "a/Foto".into(), true), ("f.txt", "a/f.txt".into(), false), ("gone", "gone".into(), true), ("old", "a/old".into(), true)]);
        assert!(rows[0].deleted.is_some() && list(&d).unwrap().is_empty());
        purge(&rows[0].path, &mut |_| Ok(())).unwrap();
        assert!(!batch.exists());
        take_out(&rows[1].path, &rows[1].home()).unwrap();
        purge(&rows[2].path, &mut |_| Ok(())).unwrap();
        purge(&rows[3].path, &mut |_| Ok(())).unwrap();
        // The bin itself stays, and can't be purged.
        assert_eq!((names(&d.join("a")), names(&bin)), (vec!["f.txt".to_owned()], vec!["Desktop.ini".to_owned()]));
        std::fs::remove_file(bin.join("Desktop.ini")).unwrap();
        std::fs::write(bin.join("last"), "").unwrap();
        purge(&bin.join("last"), &mut |_| Ok(())).unwrap();
        assert!(bin.is_dir() && purge(&bin, &mut |_| Ok(())).is_err() && purge(&d.join("a/f.txt"), &mut |_| Ok(())).is_err());
        // Caught once more: no success.
        std::fs::write(bin.join("z"), "").unwrap();
        std::fs::create_dir(bin.join("#recycle")).unwrap();
        std::fs::write(bin.join("#recycle/z"), "").unwrap();
        assert!(purge(&bin.join("z"), &mut |_| Ok(())).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_storage_bin_that_is_off_is_not_used() {
        let d = drive("storage-off");
        DRIVE.with(|x| *x.borrow_mut() = Some(d.clone()));
        std::fs::create_dir(d.join("@Recycle")).unwrap();
        std::fs::write(d.join("x"), "x").unwrap();
        let kept = put(&d, &[d.join("x")]).pop().unwrap().unwrap();
        assert!(is_ours(&kept) && kept.exists());
        assert_eq!(may_be_kept(&kept), Some(d.clone()));
        assert_eq!(may_be_kept(&d.join("y")), Some(d.clone()));
        assert_eq!(may_be_kept(&d.join("@Recycle/y")), None);
        std::fs::write(d.join("@Recycle/Desktop.ini"), "").unwrap();
        assert_eq!(seen_in(&d.join("@Recycle")), None);
        let ours = d.join("@Recycle").join(DIR);
        std::fs::create_dir(&ours).unwrap();
        assert_eq!(seen_in(&d.join("@Recycle")), Some(ours.clone()));
        std::fs::write(d.join("@Recycle/y"), "").unwrap();
        assert_eq!(seen_in(&d.join("@Recycle")), Some(d.join("@Recycle")));
        std::fs::remove_dir(&ours).unwrap();
        std::fs::remove_file(d.join("@Recycle/Desktop.ini")).unwrap();
        std::fs::remove_file(d.join("@Recycle/y")).unwrap();
        assert_eq!((names(&d), names(&d.join("@Recycle")).len()), (vec![DIR.into(), "@Recycle".into()], 0));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn goes_in_and_comes_back() {
        let d = drive("roundtrip");
        std::fs::create_dir_all(d.join("a/sub")).unwrap();
        std::fs::write(d.join("a/sub/x.txt"), "x").unwrap();
        std::fs::write(d.join("a.txt"), "one").unwrap();
        let long = format!("{}.jpeg", "ü".repeat(120));
        std::fs::write(d.join(&long), "long").unwrap();
        let paths = [d.join("a"), d.join("a.txt"), d.join(&long), d.join("missing")];
        let r = put(&d, &paths);
        assert!(r[..3].iter().all(Result::is_ok) && r[3].as_ref().is_err_and(|e| e.kind() == io::ErrorKind::NotFound), "{r:?}");
        let kept = list(&d).unwrap();
        assert_eq!(kept.len(), 3);
        for (p, name) in paths[..3].iter().zip(["a", "a.txt", &long]) {
            assert!(!p.exists());
            let k = kept.iter().find(|k| k.name == name).unwrap();
            assert_eq!(k.from.as_ref(), Some(p));
            take_out(&k.path, &k.home()).unwrap();
        }
        assert_eq!(std::fs::read_to_string(d.join("a/sub/x.txt")).unwrap(), "x");
        assert_eq!(std::fs::read_to_string(d.join(&long)).unwrap(), "long");
        // Nothing is left behind.
        assert_eq!(std::fs::read_dir(d.join(DIR)).unwrap().count(), 0);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_bin_itself_stays_out_and_nothing_is_replaced() {
        let d = drive("self");
        std::fs::write(d.join("f"), "old").unwrap();
        let kept = put(&d, &[d.join("f")]).pop().unwrap().unwrap();
        for p in [d.join(DIR), kept.clone(), d.clone()] {
            let e = put(&d, &[p]).pop().unwrap().unwrap_err();
            assert!(crate::recycle::can_only_delete(&e));
        }
        std::fs::write(d.join("f"), "new").unwrap();
        assert!(take_out(&kept, &d.join("f")).is_err());
        assert_eq!(std::fs::read_to_string(d.join("f")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "old");
        // Only what is in a bin can be purged.
        assert!(purge(&d.join("f"), &mut |_| Ok(())).is_err() && purge(kept.parent().unwrap(), &mut |_| Ok(())).is_err());
        purge(&kept, &mut |_| Ok(())).unwrap();
        assert!(!kept.exists() && d.join("f").exists() && list(&d).unwrap().is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_lost_or_false_note_leads_nowhere_else() {
        let d = drive("note");
        for n in ["1", "2"] {
            std::fs::write(d.join(n), n).unwrap();
        }
        let r = put(&d, &[d.join("1"), d.join("2")]);
        let batch = r[0].as_ref().unwrap().parent().unwrap().to_path_buf();
        let note = r#"{"deleted":5,"items":[{"stored":"0-1","from":"../../evil"},{"stored":"1-2","from":"/etc/evil"}]}"#;
        std::fs::write(batch.join(NOTE), note).unwrap();
        let k = list(&d).unwrap();
        assert_eq!(k.iter().map(|k| (k.from.clone(), k.home())).collect::<Vec<_>>(), [(None, d.join("1")), (None, d.join("2"))]);
        std::fs::write(batch.join(NOTE), "{").unwrap();
        let k = list(&d).unwrap();
        assert!(k.len() == 2 && k[0].from.is_none() && !k[0].older_than(1, SystemTime::now()));
        std::fs::remove_dir_all(&d).unwrap();
        for bad in ["", "a//b", "a/../b", ".", "a/."] {
            assert!(from_place(Path::new("/r"), bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn old_is_counted_from_the_delete() {
        let now = UNIX_EPOCH + Duration::from_secs(100 * 86_400);
        let k = |deleted: Option<u64>| Kept {
            path: "p".into(),
            name: "n".into(),
            from: None,
            root: "r".into(),
            is_dir: false,
            size: 0,
            deleted: deleted.map(|d| UNIX_EPOCH + Duration::from_secs(d * 86_400)),
        };
        assert!(k(Some(70)).older_than(30, now) && !k(Some(71)).older_than(30, now));
        assert!(!k(Some(500)).older_than(30, now) && !k(None).older_than(30, now));
    }

    #[cfg(windows)]
    #[test]
    fn drives_with_a_recycle_bin_have_none() {
        assert_eq!(top_of(Path::new(r"C:\Windows\x")), None);
        assert_eq!(top_of(Path::new(r"\\nas\share\a\b")), Some(PathBuf::from(r"\\nas\share\")));
    }
}
