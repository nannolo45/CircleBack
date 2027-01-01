//! Filesystem helpers: directory listing, sorting, and file operations.
//! Everything here is blocking and is meant to run on worker threads.

use crate::i18n::Lang;
use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: String,
    /// Lowercased name, cached for filtering.
    pub name_lower: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub hidden: bool,
}

/// Orders two items by the folders they are in.
pub fn by_folder(a: &Path, b: &Path) -> std::cmp::Ordering {
    let dir = |p: &Path| p.parent().map(|d| d.to_string_lossy().to_lowercase()).unwrap_or_default();
    natural_cmp(&dir(a), &dir(b))
}

/// The list of drives, a place of its own: the empty path. On Windows it is
/// also the root above every drive.
pub fn drives_dir() -> PathBuf {
    PathBuf::new()
}

pub fn is_drives(p: &Path) -> bool {
    p.as_os_str().is_empty()
}

/// The virtual root. On Windows this is the list of drives, represented by
/// an empty path. Elsewhere it is "/".
pub fn root() -> PathBuf {
    if cfg!(windows) {
        PathBuf::new()
    } else {
        PathBuf::from("/")
    }
}

pub fn is_root(p: &Path) -> bool {
    p.as_os_str().is_empty() || (!cfg!(windows) && p == Path::new("/"))
}

/// Display name for a directory (used in column headers and breadcrumbs).
pub fn display_name(p: &Path) -> String {
    if p.as_os_str().is_empty() {
        return tr!("Drives").to_owned();
    }
    if let Some(name) = drive_name(p) {
        return name;
    }
    match p.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => {
            let s = p.to_string_lossy();
            let t = s.trim_end_matches(['\\', '/']);
            if t.is_empty() {
                s.into_owned()
            } else {
                t.to_owned()
            }
        }
    }
}

/// Parent in the virtual tree: drive roots ("C:\") have the virtual root as parent.
pub fn parent(p: &Path) -> Option<PathBuf> {
    if is_root(p) {
        return None;
    }
    // Network places: \\server\share's parent is \\server (its list of shares).
    if let Some(server) = unc_server(p) {
        if is_unc_server(p) {
            return None;
        }
        if p.parent().is_none() {
            return Some(PathBuf::from(format!(r"\\{server}")));
        }
    }
    match p.parent() {
        Some(par) => Some(par.to_path_buf()),
        None => Some(root()),
    }
}

/// Chain of directories from the virtual root down to `p` (inclusive).
pub fn ancestors_from_root(p: &Path) -> Vec<PathBuf> {
    let mut chain = vec![p.to_path_buf()];
    let mut cur = p.to_path_buf();
    while let Some(par) = parent(&cur) {
        chain.push(par.clone());
        cur = par;
    }
    chain.reverse();
    chain
}

/// The entry for one path (None when it no longer exists).
pub fn entry_of(path: &Path) -> Option<Entry> {
    let meta = fs::metadata(path).ok()?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    let is_dir = meta.is_dir();
    Some(Entry {
        name_lower: name.to_lowercase(),
        hidden: is_hidden(&name, Some(&meta)),
        name,
        path: path.to_path_buf(),
        is_dir,
        size: if is_dir { 0 } else { meta.len() },
        modified: meta.modified().ok(),
        created: meta.created().ok(),
    })
}

/// Like `entry_of`, but from the folder's own records: opening every file
/// just to learn its size is slow on Windows (virus scanners look at each).
#[cfg(windows)]
pub fn entry_listed(path: &Path) -> Option<Entry> {
    use std::os::windows::ffi::OsStrExt;
    use std::time::{Duration, UNIX_EPOCH};
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::Storage::FileSystem::{
        FIND_FIRST_EX_FLAGS, FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, WIN32_FIND_DATAW,
    };
    const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
    const DIRECTORY: u32 = 0x10;
    const REPARSE: u32 = 0x400;
    let w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut d = WIN32_FIND_DATAW::default();
    let found = unsafe {
        FindFirstFileExW(
            windows::core::PCWSTR(w.as_ptr()),
            FindExInfoBasic,
            &mut d as *mut _ as *mut _,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_FLAGS(0),
        )
    };
    // Links are followed, and very long paths need the standard library.
    let Ok(h) = found else { return entry_of(path) };
    unsafe {
        let _ = FindClose(h);
    }
    if d.dwFileAttributes & REPARSE != 0 {
        return entry_of(path);
    }
    let time = |t: FILETIME| {
        // 100 ns steps since 1601.
        let since = ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64).checked_sub(116_444_736_000_000_000)?;
        Some(UNIX_EPOCH + Duration::from_nanos(since.checked_mul(100)?))
    };
    let name = path.file_name()?.to_string_lossy().into_owned();
    let is_dir = d.dwFileAttributes & DIRECTORY != 0;
    Some(Entry {
        name_lower: name.to_lowercase(),
        name,
        path: path.to_path_buf(),
        is_dir,
        size: if is_dir { 0 } else { (d.nFileSizeHigh as u64) << 32 | d.nFileSizeLow as u64 },
        modified: time(d.ftLastWriteTime),
        created: time(d.ftCreationTime),
        hidden: d.dwFileAttributes & HIDDEN_OR_SYSTEM != 0,
    })
}

#[cfg(not(windows))]
pub fn entry_listed(path: &Path) -> Option<Entry> {
    entry_of(path)
}

pub fn list_dir(path: &Path) -> io::Result<Vec<Entry>> {
    list_dir_at(path, true)
}

fn list_dir_at(path: &Path, follow: bool) -> io::Result<Vec<Entry>> {
    if path.as_os_str().is_empty() {
        return Ok(list_drives());
    }
    if is_unc_server(path) {
        return list_shares(path);
    }
    let mut out = Vec::new();
    let rd = match read_dir_patiently(path) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            // Old Windows compatibility junctions ("My Documents",
            // "Application Data", ...) refuse listing but point at a real
            // folder: show that folder instead.
            if let Some(target) = fs::read_link(path).ok().filter(|_| follow) {
                let target = if target.is_relative() { path.parent().map(|p| p.join(&target)).unwrap_or(target) } else { target };
                if target != path {
                    if let Ok(v) = list_dir_at(&target, false) {
                        return Ok(v);
                    }
                }
            }
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr!("Access denied: this folder is protected by Windows (it needs administrator rights)"),
            ));
        }
        Err(e) => return Err(io::Error::new(e.kind(), describe_error(&e))),
    };
    for de in rd {
        let Ok(de) = de else { continue };
        let name = de.file_name().to_string_lossy().into_owned();
        let ft = de.file_type().ok();
        let mut meta = de.metadata().ok();
        // Hidden/system flags belong to the link itself, not its target.
        let own_hidden = is_hidden(&name, meta.as_ref());
        if is_protected(meta.as_ref()) {
            // Hidden system junctions: Explorer never shows them either.
            continue;
        }
        let is_symlink = ft.map(|t| t.is_symlink()).unwrap_or(false);
        if is_symlink {
            // Follow links so symlinked/junction directories behave like directories.
            if let Ok(m) = fs::metadata(de.path()) {
                meta = Some(m);
            }
        }
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = if is_dir {
            0
        } else {
            meta.as_ref().map(|m| m.len()).unwrap_or(0)
        };
        let modified = meta.as_ref().and_then(|m| m.modified().ok());
        let created = meta.as_ref().and_then(|m| m.created().ok());
        let hidden = own_hidden || is_hidden(&name, meta.as_ref());
        out.push(Entry {
            name_lower: name.to_lowercase(),
            name,
            path: de.path(),
            is_dir,
            size,
            modified,
            created,
            hidden,
        });
    }
    sort_entries(&mut out);
    Ok(out)
}

/// Just the names in a folder, with what each one is: (name, folder, link,
/// hidden). Much cheaper than `list_dir`, for going through whole drives.
pub fn list_names(path: &Path, mut each: impl FnMut(&std::ffi::OsStr, bool, bool, bool)) -> io::Result<()> {
    if is_unc_server(path) {
        for e in list_shares(path)? {
            each(e.name.as_ref(), e.is_dir, false, e.hidden);
        }
        return Ok(());
    }
    for de in fs::read_dir(path)? {
        let de = de?;
        let Ok(ft) = de.file_type() else { continue };
        // Part of the listing on Windows, an extra step elsewhere.
        let meta = if cfg!(windows) { de.metadata().ok() } else { None };
        if is_protected(meta.as_ref()) {
            continue;
        }
        let is_dir = if ft.is_symlink() { fs::metadata(de.path()).is_ok_and(|m| m.is_dir()) } else { ft.is_dir() };
        let name = de.file_name();
        let hidden = is_hidden(&name.to_string_lossy(), meta.as_ref());
        each(&name, is_dir, ft.is_symlink(), hidden);
    }
    Ok(())
}

/// Windows error codes a memory card, USB stick or network drive gives
/// while it is still waking up or settling: worth trying again shortly.
const TRANSIENT: [i32; 5] = [
    21,   // ERROR_NOT_READY: "The device is not ready" (card still mounting)
    31,   // ERROR_GEN_FAILURE: "A device attached to the system is not functioning"
    1006, // ERROR_FILE_INVALID: the volume changed under us (card swapped)
    1117, // ERROR_IO_DEVICE: an I/O device error (flaky reader or contact)
    23,   // ERROR_CRC: a read glitch, often fine on the next try
];

fn is_transient(e: &io::Error) -> bool {
    cfg!(windows) && e.raw_os_error().is_some_and(|c| TRANSIENT.contains(&c))
}

/// `read_dir`, tried a few more times over about four seconds when the
/// device answers "not ready" or a similar passing error. Memory cards and
/// USB sticks often do that for a moment after they are plugged in, while
/// they wake up, or when Windows is still mounting them.
fn read_dir_patiently(path: &Path) -> io::Result<fs::ReadDir> {
    let mut wait = [200u64, 500, 1000, 2000].into_iter();
    loop {
        match fs::read_dir(path) {
            Err(e) if is_transient(&e) => match wait.next() {
                Some(ms) => std::thread::sleep(std::time::Duration::from_millis(ms)),
                None => return Err(e),
            },
            r => return r,
        }
    }
}

/// A plain-words explanation of a listing error, with the Windows code kept
/// at the end for reference ("The device is not ready. (os error 21)" says
/// little about what to do).
pub fn describe_error(e: &io::Error) -> String {
    let what = match e.raw_os_error().filter(|_| cfg!(windows)) {
        Some(21) => tr!("The drive is not ready. If it is a memory card or USB stick, check that it is pushed all the way in; CircleBack keeps trying for a while"),
        Some(2 | 3) => tr!("This folder no longer exists (the card or drive may have been removed, or the folder renamed)"),
        Some(15 | 1167 | 55) => tr!("The drive is not connected (was the card or stick removed?)"),
        Some(19) => tr!("The card is write-protected (check the lock switch on its side)"),
        Some(23) => tr!("Windows could not read the card (data error). Try again; if it keeps failing, the card may need checking (Properties > Tools > Check)"),
        Some(31 | 1117 | 483) => tr!("The card reader or drive reported a hardware error. Take the card out, put it back in and try again"),
        Some(1005 | 1785) => tr!("Windows does not recognize the file system on this drive (it may need formatting, or use a format Windows can't read)"),
        Some(1006) => tr!("The card or drive changed while it was being read. Try again"),
        Some(1392) => tr!("The file system on this drive is damaged. Windows can repair it: Properties > Tools > Check"),
        Some(5) => tr!("Access denied"),
        Some(206) => tr!("The path is too long for this drive"),
        _ => return e.to_string(),
    };
    match e.raw_os_error() {
        Some(c) => trf!("{what}. (Windows error {c})"),
        None => format!("{what}."),
    }
}

#[cfg(windows)]
fn is_hidden(_name: &str, meta: Option<&fs::Metadata>) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    meta.map(|m| m.file_attributes() & (HIDDEN | SYSTEM) != 0)
        .unwrap_or(false)
}

/// A hidden + system reparse point, like the old "My Documents" or
/// "Application Data" junctions Windows keeps for compatibility.
#[cfg(windows)]
fn is_protected(meta: Option<&fs::Metadata>) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    const REPARSE: u32 = 0x400;
    meta.is_some_and(|m| m.file_attributes() & (HIDDEN | SYSTEM | REPARSE) == HIDDEN | SYSTEM | REPARSE)
}

#[cfg(not(windows))]
fn is_protected(_meta: Option<&fs::Metadata>) -> bool {
    false
}

#[cfg(not(windows))]
fn is_hidden(name: &str, _meta: Option<&fs::Metadata>) -> bool {
    name.starts_with('.')
}

#[cfg(windows)]
fn logical_drives() -> u32 {
    unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() }
}

#[cfg(not(windows))]
fn logical_drives() -> u32 {
    0
}

/// Changes when a drive letter comes or goes, or a removable drive (memory
/// card, USB stick, CD) gets or loses its media. Cheap enough to poll every
/// couple of seconds: it never touches fixed or network drives.
pub fn drives_signature() -> u64 {
    #[cfg(windows)]
    {
        use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW};
        use windows::core::PCWSTR;
        let mask = logical_drives();
        let mut ready = 0u32;
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let root: Vec<u16> = format!("{}:\\", (b'A' + i as u8) as char).encode_utf16().chain(Some(0)).collect();
            let kind = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
            // DRIVE_REMOVABLE 2, DRIVE_CDROM 5
            if (kind == 2 || kind == 5) && unsafe { GetVolumeInformationW(PCWSTR(root.as_ptr()), None, None, None, None, None) }.is_ok() {
                ready |= 1 << i;
            }
        }
        (mask as u64) | ((ready as u64) << 32)
    }
    #[cfg(target_os = "linux")]
    {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for m in crate::linux::mounts() {
            m.path.hash(&mut h);
        }
        h.finish()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        0
    }
}

/// Stop Windows from showing its own "There is no disk in the drive" or
/// "insert a disk" boxes when CircleBack looks at an empty card reader:
/// the error comes back to us instead, and we show it in the folder.
pub fn quiet_drive_errors() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetErrorMode};
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
    }
}

/// Built-in (and USB hard) drives, by letter.
#[cfg(windows)]
pub fn fixed_drives() -> Vec<PathBuf> {
    drives_where(|kind| kind == 3)
}

/// Network drives with a letter.
#[cfg(windows)]
pub fn remote_drives() -> Vec<PathBuf> {
    drives_where(|kind| kind == 4)
}

#[cfg(windows)]
pub fn drives_where(want: impl Fn(u32) -> bool) -> Vec<PathBuf> {
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    let mask = logical_drives();
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("{}:\\", (b'A' + i) as char))
        .filter(|root| {
            let w: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
            want(unsafe { GetDriveTypeW(windows::core::PCWSTR(w.as_ptr())) })
        })
        .map(PathBuf::from)
        .collect()
}

fn list_drives() -> Vec<Entry> {
    let mut out = Vec::new();
    if cfg!(windows) {
        let mask = logical_drives();
        for letter in b'A'..=b'Z' {
            let root = format!("{}:\\", letter as char);
            let p = PathBuf::from(&root);
            // Letters Windows knows (local, mapped, network, virtual), that
            // answer: an empty card reader or a dead network drive is left out.
            let known = mask == 0 || mask & (1 << (letter - b'A')) != 0;
            if known && fs::metadata(&p).is_ok() {
                let name = drive_name(&p).unwrap_or_else(|| format!("{}:", letter as char));
                out.push(Entry {
                    name_lower: name.to_lowercase(),
                    name,
                    path: p,
                    is_dir: true,
                    size: 0,
                    modified: None,
                    created: None,
                    hidden: false,
                });
            }
        }
    }
    #[cfg(target_os = "linux")]
    for m in crate::linux::mounts() {
        let name = if m.path == Path::new("/") { crate::linux::os_name() } else { display_name(&m.path) };
        out.push(Entry {
            name_lower: name.to_lowercase(),
            name,
            path: m.path,
            is_dir: true,
            ..Entry::default()
        });
    }
    out
}

pub fn sort_entries(v: &mut [Entry]) {
    v.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| natural_cmp(&a.name_lower, &b.name_lower))
    });
}

/// Natural ("file2" < "file10") case-insensitive comparison on lowercased strings.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    loop {
        match (a.first(), b.first()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let na = a.iter().take_while(|c| c.is_ascii_digit()).count();
                let nb = b.iter().take_while(|c| c.is_ascii_digit()).count();
                let (da, db) = (&a[..na], &b[..nb]);
                let ta = trim_zeros(da);
                let tb = trim_zeros(db);
                let ord = ta
                    .len()
                    .cmp(&tb.len())
                    .then_with(|| ta.cmp(tb))
                    .then_with(|| na.cmp(&nb));
                if ord != Ordering::Equal {
                    return ord;
                }
                a = &a[na..];
                b = &b[nb..];
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(y);
                }
                a = &a[1..];
                b = &b[1..];
            }
        }
    }
}

fn trim_zeros(d: &[u8]) -> &[u8] {
    let n = d.iter().take_while(|c| **c == b'0').count();
    if n == d.len() {
        &d[d.len().saturating_sub(1)..]
    } else {
        &d[n..]
    }
}

pub fn format_size(bytes: u64) -> String {
    let units = ["B", tr!("KB"), tr!("MB"), tr!("GB"), tr!("TB")];
    if bytes < 1024 {
        return trf!("{bytes} B");
    }
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v < 10.0 {
        crate::i18n::decimal(format!("{v:.1} {}", units[i]))
    } else {
        format!("{v:.0} {}", units[i])
    }
}

/// Rename to a name that must be free. `std::fs::rename` replaces a file that
/// is there, even one that came a moment ago.
pub fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW};
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
        let (a, b) = (wide(from), wide(to));
        // SAFETY: names that end in 0 and outlive the call.
        let r = unsafe { MoveFileExW(windows::core::PCWSTR(a.as_ptr()), windows::core::PCWSTR(b.as_ptr()), MOVE_FILE_FLAGS(0)) };
        match r.map_err(|_| std::io::Error::last_os_error()) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(e),
            // Perhaps a path that is too long for this function.
            Err(_) => {}
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
        let (a, b) = (c(from)?, c(to)?);
        // SAFETY: names that end in 0 and outlive the call.
        if unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_NOREPLACE) } == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        // Not every kind of drive can do this.
        if !matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)) {
            return Err(e);
        }
    }
    if to.symlink_metadata().is_ok() {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(from, to)
}

pub fn format_time(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return String::new() };
    let Ok(ts) = jiff::Timestamp::try_from(t) else {
        return String::new();
    };
    ts.to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime(match crate::i18n::lang() {
            Lang::En => "%Y-%m-%d %H:%M",
            Lang::De | Lang::Ru => "%d.%m.%Y %H:%M",
            Lang::It => "%d/%m/%Y %H:%M",
        })
        .to_string()
}

/// Compact date for the Miller columns: a time today, "Yesterday",
/// "Dec 6" this year, "Mar 2024" before.
pub fn format_short_time(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return String::new() };
    let Ok(ts) = jiff::Timestamp::try_from(t) else {
        return String::new();
    };
    let tz = jiff::tz::TimeZone::system();
    let z = ts.to_zoned_datetime(tz.clone());
    let today = jiff::ZonedDateTime::now().with_time_zone(tz).date();
    let d = z.date();
    if d == today {
        z.strftime("%H:%M").to_string()
    } else if today.yesterday().ok() == Some(d) {
        tr!("Yesterday").to_owned()
    } else if d.year() == today.year() {
        trf!("{month} {day}", month = crate::i18n::month(d.month()), day = d.day())
    } else {
        format!("{} {}", crate::i18n::month(d.month()), d.year())
    }
}

pub fn kind_label(e: &Entry) -> String {
    if e.is_dir {
        return tr!("Folder").to_owned();
    }
    match Path::new(&e.name).extension() {
        Some(ext) => trf!("{} file", ext.to_string_lossy().to_uppercase()),
        None => tr!("File").to_owned(),
    }
}

// ---------------------------------------------------------------------------
// File operations

/// Picks a destination name in `dir` that does not exist yet, Windows style:
/// "name - Copy.ext", "name - Copy (2).ext", ...
/// Splits a name where a copy's suffix goes: before the extension, which
/// for "x.tar.gz" is ".tar.gz". Folders and dotfiles keep their whole name.
pub fn split_ext(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    let lower = name.to_lowercase();
    for two in [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".tar.lz", ".tar.z"] {
        if lower.len() > two.len() && lower.ends_with(two) {
            return name.split_at(name.len() - two.len());
        }
    }
    match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    }
}

pub fn unique_dest(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = split_ext(name, candidate.is_dir());
    for i in 1.. {
        let n = if i == 1 {
            trf!("{stem} - Copy{ext}")
        } else {
            trf!("{stem} - Copy ({i}){ext}")
        };
        let c = dir.join(n);
        if !c.exists() {
            return c;
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn typed_slashes_work_either_way() {
        assert_eq!(typed_path("C:/Users/Tom").to_str(), Some(r"C:\Users\Tom"));
        assert_eq!(typed_path("//nas/photos").to_str(), Some(r"\\nas\photos"));
        let here = std::env::temp_dir().join(format!("circleback-slash-{}", std::process::id()));
        std::fs::create_dir_all(here.join("in").join("deep")).unwrap();
        // One slash in front: the open folder, then its drive.
        assert_eq!(typed_path_from("/", &here), here);
        assert_eq!(typed_path_from("/in/", &here), here.join("in"));
        assert_eq!(typed_path_from("/in/deep", &here).to_str(), here.join("in").join("deep").to_str());
        let top = here.ancestors().last().unwrap();
        assert_eq!(typed_path_from("/no-such-folder", &here), top.join("no-such-folder"));
        // Network paths and full paths are never looked for in the folder.
        for t in ["//", "//nas/photos", "C:/in"] {
            assert_eq!(typed_path_from(t, &here), typed_path(t));
        }
        std::fs::remove_dir_all(&here).unwrap();
    }

    #[test]
    #[cfg(not(windows))]
    fn typed_slashes_stay_on_linux() {
        assert_eq!(typed_path_from("/etc/x", Path::new("/usr")), Path::new("/etc/x"));
        assert_eq!(typed_path(r"/tmp/a\b"), Path::new(r"/tmp/a\b"));
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["file10", "file2", "file1", "a", "file02"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["a", "file1", "file2", "file02", "file10"]);
    }

    #[test]
    fn sizes() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(50 * 1024 * 1024), "50 MB");
    }

    #[test]
    fn unique_names() {
        let dir = std::env::temp_dir().join(format!("cb-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.txt"), b"x").unwrap();
        assert_eq!(unique_dest(&dir, "b.txt"), dir.join("b.txt"));
        assert_eq!(unique_dest(&dir, "a.txt"), dir.join("a - Copy.txt"));
        fs::write(dir.join("a - Copy.txt"), b"x").unwrap();
        assert_eq!(unique_dest(&dir, "a.txt"), dir.join("a - Copy (2).txt"));
        std::fs::write(dir.join("p.tar.gz"), "").unwrap();
        assert_eq!(unique_dest(&dir, "p.tar.gz"), dir.join("p - Copy.tar.gz"));
        std::fs::create_dir(dir.join("v1.2")).unwrap();
        assert_eq!(unique_dest(&dir, "v1.2"), dir.join("v1.2 - Copy"));
        std::fs::write(dir.join(".bashrc"), "").unwrap();
        assert_eq!(unique_dest(&dir, ".bashrc"), dir.join(".bashrc - Copy"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lists_folders_by_name() {
        let dir = std::env::temp_dir().join(format!("cb-test2-{}", std::process::id()));
        let src = dir.join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("sub/f.txt"), b"hello").unwrap();
        fs::create_dir(dir.join("moved")).unwrap();
        let listing = list_dir(&dir).unwrap();
        let names: Vec<_> = listing.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["moved", "src"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ancestors() {
        if !cfg!(windows) {
            let a = ancestors_from_root(Path::new("/usr/lib"));
            assert_eq!(
                a,
                [
                    PathBuf::from("/"),
                    PathBuf::from("/usr"),
                    PathBuf::from("/usr/lib")
                ]
            );
        }
    }
}

#[cfg(windows)]
static DRIVE_NAMES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<char, String>>> = std::sync::OnceLock::new();

/// Drop the cached drive labels (a different card may now sit in the reader).
pub fn forget_drive_names() {
    #[cfg(windows)]
    if let Some(Ok(mut m)) = DRIVE_NAMES.get().map(|m| m.lock()) {
        m.clear();
    }
}

/// "Windows (C:)" for a drive root on Windows, like Explorer: the volume
/// label, or the kind of drive when it has none. Cached (labels rarely change).
pub fn drive_name(p: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        use std::collections::HashMap;
        use std::sync::Mutex;
        let s = p.to_string_lossy();
        let b = s.as_bytes();
        let is_root = (b.len() == 3 && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')) || (b.len() == 2 && b[1] == b':');
        if !is_root || !b[0].is_ascii_alphabetic() {
            return None;
        }
        let letter = (b[0] as char).to_ascii_uppercase();
        let cache = DRIVE_NAMES.get_or_init(|| Mutex::new(HashMap::new()));
        if let Some(n) = cache.lock().ok()?.get(&letter) {
            return Some(n.clone());
        }
        let name = win_drive_name(letter);
        cache.lock().ok()?.insert(letter, name.clone());
        Some(name)
    }
    #[cfg(not(windows))]
    {
        let _ = p;
        None
    }
}

#[cfg(windows)]
fn win_drive_name(letter: char) -> String {
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW};
    use windows::core::PCWSTR;
    let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain(Some(0)).collect();
    let mut name = [0u16; 261];
    let label = unsafe { GetVolumeInformationW(PCWSTR(root.as_ptr()), Some(&mut name), None, None, None, None) }
        .ok()
        .map(|_| {
            let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            String::from_utf16_lossy(&name[..n])
        })
        .filter(|l| !l.trim().is_empty());
    let label = label.unwrap_or_else(|| {
        // DRIVE_REMOVABLE 2, FIXED 3, REMOTE 4, CDROM 5
        match unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } {
            2 => "USB Drive".to_owned(),
            4 => "Network Drive".to_owned(),
            5 => "CD Drive".to_owned(),
            _ => "Local Disk".to_owned(),
        }
    });
    format!("{label} ({letter}:)")
}

/// The server of a network path (\\server or \\server\share\...), on Windows.
pub fn unc_server(p: &Path) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    let s = p.to_string_lossy();
    let rest = s.strip_prefix(r"\\").or_else(|| s.strip_prefix("//"))?;
    if rest.starts_with('?') || rest.starts_with('.') {
        return None;
    }
    let server = rest.split(['\\', '/']).next().filter(|x| !x.is_empty())?;
    Some(server.to_owned())
}

/// Just a server (\\server): its listing is the shared folders.
pub fn is_unc_server(p: &Path) -> bool {
    let s = p.to_string_lossy();
    unc_server(p).is_some() && s.trim_end_matches(['\\', '/'])[2..].split(['\\', '/']).count() == 1
}

/// What was typed in the path bar, made into a path: smb://server/share
/// becomes \\server\share on Windows, and "/" works like "\" there.
pub fn typed_path(t: &str) -> PathBuf {
    let t = t.trim();
    if let Some(rest) = t.strip_prefix("smb://").or_else(|| t.strip_prefix("SMB://")) {
        if cfg!(windows) {
            return PathBuf::from(format!(r"\\{}", rest.trim_end_matches('/').replace('/', r"\")));
        }
        // Linux: a share mounted by the desktop (GVfs).
        let mut parts = rest.trim_end_matches('/').splitn(3, '/');
        let (server, share, sub) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next());
        let uid = std::env::var("UID").ok().or_else(|| {
            std::process::Command::new("id").arg("-u").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        });
        if let Some(uid) = uid {
            let mut p = PathBuf::from(format!("/run/user/{uid}/gvfs/smb-share:server={server},share={share}"));
            if let Some(sub) = sub {
                p.push(sub);
            }
            return p;
        }
    }
    PathBuf::from(own_slashes(t))
}

/// Typed text with this system's slashes: "/" becomes "\" on Windows.
pub fn own_slashes(t: &str) -> String {
    if cfg!(windows) { t.replace('/', r"\") } else { t.to_owned() }
}

/// `typed_path`, for text typed while the folder `here` is open. On Windows a
/// path with one slash in front and no drive (/Photos) is looked for in
/// `here`, then at the top of its drive. Elsewhere it is a full path already.
pub fn typed_path_from(t: &str, here: &Path) -> PathBuf {
    let p = typed_path(t);
    if !cfg!(windows) || here.as_os_str().is_empty() || !p.has_root() || p.is_absolute() || p.to_string_lossy().starts_with(r"\\") {
        return p;
    }
    let rest: PathBuf = p.components().skip(1).collect();
    if rest.as_os_str().is_empty() {
        return here.to_path_buf();
    }
    let inside = here.join(&rest);
    if inside.exists() {
        return inside;
    }
    here.ancestors().last().unwrap_or(here).join(rest)
}

/// The shared folders of a server.
#[cfg(windows)]
fn list_shares(p: &Path) -> io::Result<Vec<Entry>> {
    use windows::Win32::NetworkManagement::NetManagement::{MAX_PREFERRED_LENGTH, NetApiBufferFree};
    use windows::Win32::Storage::FileSystem::{NetShareEnum, SHARE_INFO_1, STYPE_SPECIAL};
    use windows::core::HSTRING;
    let server = unc_server(p).unwrap_or_default();
    let (mut buf, mut read, mut total) = (std::ptr::null_mut::<u8>(), 0u32, 0u32);
    let r = unsafe {
        NetShareEnum(&HSTRING::from(format!(r"\\{server}")), 1, &mut buf, MAX_PREFERRED_LENGTH, &mut read, &mut total, None)
    };
    if r != 0 {
        return Err(io::Error::other(format!("can't list the shares of {server} (error {r})")));
    }
    let mut out = Vec::new();
    unsafe {
        let items = std::slice::from_raw_parts(buf as *const SHARE_INFO_1, read as usize);
        for it in items {
            // Only folders; not hidden admin shares (C$, IPC$).
            if it.shi1_type.0 & !STYPE_SPECIAL.0 != 0 || it.shi1_type.0 & STYPE_SPECIAL.0 != 0 {
                continue;
            }
            let name = it.shi1_netname.to_string().unwrap_or_default();
            if name.ends_with('$') {
                continue;
            }
            out.push(Entry {
                name_lower: name.to_lowercase(),
                path: PathBuf::from(format!(r"\\{server}\{name}\")),
                name,
                is_dir: true,
                ..Entry::default()
            });
        }
        let _ = NetApiBufferFree(Some(buf as *const _));
    }
    sort_entries(&mut out);
    Ok(out)
}

#[cfg(not(windows))]
fn list_shares(_p: &Path) -> io::Result<Vec<Entry>> {
    Err(io::Error::other("network servers are listed on Windows only"))
}
