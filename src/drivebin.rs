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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
    if !ON.load(Ordering::Relaxed) {
        return None;
    }
    #[cfg(test)]
    if let Some(d) = test_drive(p) {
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
    let only_note = std::fs::read_dir(batch).is_ok_and(|mut d| d.all(|e| e.is_ok_and(|e| e.file_name() == NOTE)));
    if only_note {
        let _ = std::fs::remove_file(batch.join(NOTE));
        let _ = std::fs::remove_dir(batch);
    }
}

/// In the bin, or around it: that can't go in there.
fn is_bin(root: &Path, p: &Path) -> bool {
    let first = p.strip_prefix(root).ok().and_then(|r| r.components().next());
    first.is_none_or(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case(DIR))
}

/// Move `paths`, all on the drive `root`, into its bin. One answer for each,
/// in their order: where it is now. What the bin can't take stays where it is,
/// with an error that `recycle::can_only_delete` knows.
pub fn put(root: &Path, paths: &[PathBuf]) -> Vec<io::Result<PathBuf>> {
    // On Linux the drive is found by its real path.
    let real = |p: &PathBuf| match (p.parent().and_then(|d| d.canonicalize().ok()), p.file_name()) {
        (Some(d), Some(n)) if cfg!(unix) => d.join(n),
        _ => p.clone(),
    };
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
    let mut patience = true;
    let out: Vec<io::Result<PathBuf>> = paths
        .iter()
        .zip(&stored)
        .map(|(p, s)| {
            let to = batch.join(&s.as_ref().ok_or_else(no_bin)?.0);
            match rename_patiently(p, &to, &mut patience) {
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

/// Over the network Windows keeps files open for a moment after they were
/// closed, and refuses to move the folder around them meanwhile. `patience`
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
    let mut out = Vec::new();
    let batches = match std::fs::read_dir(root.join(DIR)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        r => r?,
    };
    for b in batches.flatten() {
        if !b.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = b.path();
        let note: Option<Note> = std::fs::read(dir.join(NOTE)).ok().and_then(|t| serde_json::from_slice(&t).ok());
        // The folder's name has the time too.
        let named = b.file_name().to_string_lossy().split('-').next().and_then(|t| t.parse::<u64>().ok());
        let secs = note.as_ref().and_then(|n| u64::try_from(n.deleted).ok()).or(named.map(|ms| ms / 1000));
        let deleted = secs.and_then(|s| UNIX_EPOCH.checked_add(Duration::from_secs(s)));
        let places: HashMap<String, String> = note.into_iter().flat_map(|n| n.items).map(|i| (i.stored, i.from)).collect();
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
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
        return Err(io::Error::new(io::ErrorKind::NotFound, tr!("it is no longer in the CircleBack bin")));
    }
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::rename(stored, to)?;
    stored.parent().into_iter().for_each(tidy);
    changed();
    Ok(())
}

/// Delete something in a bin for good.
pub fn purge(stored: &Path) -> io::Result<()> {
    // Only ever what is in a bin: <drive>/DIR/<delete>/<item>.
    let mut up = stored.ancestors().skip(1);
    let batch = up.next();
    if up.next().and_then(Path::file_name).is_none_or(|n| n != DIR) || stored.file_name().is_none_or(|n| n == NOTE) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let r = match crate::ops::remove_any(stored) {
        Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied => {
            // Windows doesn't delete what is marked read-only.
            writable(stored);
            crate::ops::remove_any(stored)
        }
        r => r,
    };
    match r {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    batch.into_iter().for_each(tidy);
    changed();
    Ok(())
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

/// The size of a folder with all that is in it.
pub fn folder_size(p: &Path) -> u64 {
    let (mut sum, mut stack) = (0, vec![p.to_path_buf()]);
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(e.path()),
                Ok(m) if m.is_file() => sum += m.len(),
                _ => {}
            }
        }
    }
    sum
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
        assert!(purge(&d.join("f")).is_err() && purge(kept.parent().unwrap()).is_err());
        purge(&kept).unwrap();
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

    /// What keeps a folder from moving over the network, and for how long.
    #[cfg(windows)]
    #[test]
    fn folders_over_the_network() {
        use std::io::Write;
        let d = drive("far");
        let far = d.display().to_string().trim_start_matches(r"\\?\").replacen(':', "$", 1);
        let far = PathBuf::from(format!(r"\\localhost\{far}"));
        for (name, near_write, list) in [("empty", false, false), ("written-far", false, false), ("written-near", true, false), ("written-near-listed", true, true)] {
            let sub = if near_write { d.join(name) } else { far.join(name) };
            std::fs::create_dir(&sub).unwrap();
            if name != "empty" {
                std::fs::write(sub.join("x.txt"), "x").unwrap();
            }
            if list {
                std::fs::read(far.join(name).join("x.txt")).unwrap();
            }
            let t = std::time::Instant::now();
            let mut n = 0;
            let r = loop {
                let r = std::fs::rename(far.join(name), far.join(format!("{name}-moved")));
                n += 1;
                if r.is_ok() || t.elapsed().as_secs() > 25 {
                    break r;
                }
                std::thread::sleep(Duration::from_millis(100));
            };
            let _ = writeln!(io::stderr(), "NETRENAME {name}: {r:?} after {n} tries, {:?}", t.elapsed());
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn drives_with_a_recycle_bin_have_none() {
        assert_eq!(top_of(Path::new(r"C:\Windows\x")), None);
        assert_eq!(top_of(Path::new(r"\\nas\share\a\b")), Some(PathBuf::from(r"\\nas\share\")));
    }
}
