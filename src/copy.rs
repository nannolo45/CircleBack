//! The parts of a fast copy: what a tree holds (`plan`), one file copied by
//! the system itself (`copy_file`), and how many files to copy at once
//! (`threads`). `ops` runs them with progress, pause, cancel and undo.
//!
//! The approach (system copies, several files at once, fewer on slow disks)
//! follows RustyFiles' copy engine, github.com/gelenmedya/rustyfiles (MIT).

use std::io;
use std::path::{Path, PathBuf};

/// Before a move removes an original on another drive, its copy is read back
/// and compared. A setting.
pub static CHECK_MOVES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Files from this size on are started first: they set the pace, and the
/// small ones fill the gaps.
const BIG: u64 = 8 << 20;

pub struct Dir {
    pub src: PathBuf,
    pub dst: PathBuf,
    /// Reached through a link (see [`Tree::links`]).
    pub linked: bool,
}

pub struct File {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub size: u64,
    pub modified: Option<std::time::SystemTime>,
    pub linked: bool,
}

pub struct Link {
    pub src: PathBuf,
    /// Where to make the same link; None on Windows, where making links
    /// needs special rights, so what it points to is copied instead.
    pub dst: Option<PathBuf>,
}

/// Everything under one copied item.
#[derive(Default)]
pub struct Tree {
    /// Parents before their children.
    pub dirs: Vec<Dir>,
    pub files: Vec<File>,
    pub links: Vec<Link>,
    /// What can't be copied, and why.
    pub problems: Vec<(PathBuf, io::Error)>,
}

impl Tree {
    pub fn items(&self) -> u64 {
        (self.dirs.len() + self.files.len() + self.links.iter().filter(|l| l.dst.is_some()).count()) as u64
    }
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

/// List what copying `src` to `dst` takes. `check` stops it with an error.
pub fn plan(src: &Path, dst: &Path, check: &dyn Fn() -> io::Result<()>) -> io::Result<Tree> {
    let mut tree = Tree::default();
    visit(&mut tree, src, dst, false, check)?;
    Ok(tree)
}

fn visit(tree: &mut Tree, src: &Path, dst: &Path, linked: bool, check: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
    check()?;
    let mut meta = match std::fs::symlink_metadata(src) {
        Ok(m) => m,
        Err(e) => {
            tree.problems.push((src.to_path_buf(), e));
            return Ok(());
        }
    };
    let mut linked = linked;
    if meta.file_type().is_symlink() {
        if cfg!(not(windows)) {
            tree.links.push(Link { src: src.to_path_buf(), dst: Some(dst.to_path_buf()) });
            return Ok(());
        }
        meta = match std::fs::metadata(src) {
            Ok(m) => m,
            Err(e) => {
                tree.problems.push((src.to_path_buf(), e));
                return Ok(());
            }
        };
        if meta.is_dir() && leads_back(src) {
            let e = io::Error::other(tr!("the link leads back to a folder that holds it"));
            tree.problems.push((src.to_path_buf(), e));
            return Ok(());
        }
        if !linked {
            tree.links.push(Link { src: src.to_path_buf(), dst: None });
        }
        linked = true;
    }
    if meta.is_dir() {
        tree.dirs.push(Dir { src: src.to_path_buf(), dst: dst.to_path_buf(), linked });
        let entries = match std::fs::read_dir(src) {
            Ok(rd) => rd,
            Err(e) => {
                tree.problems.push((src.to_path_buf(), e));
                return Ok(());
            }
        };
        for e in entries {
            match e {
                Ok(e) => visit(tree, &e.path(), &dst.join(e.file_name()), linked, check)?,
                Err(e) => tree.problems.push((src.to_path_buf(), e)),
            }
        }
    } else if meta.is_file() {
        tree.files.push(File {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
            size: meta.len(),
            modified: meta.modified().ok(),
            linked,
        });
    } else {
        // Reading a pipe or a device could wait forever.
        let e = io::Error::other(tr!("it is a pipe, socket or device, not a file"));
        tree.problems.push((src.to_path_buf(), e));
    }
    Ok(())
}

/// Whether the folder link `p` points to a folder that holds `p` itself.
fn leads_back(p: &Path) -> bool {
    let Ok(target) = std::fs::canonicalize(p) else { return true };
    // Every folder on the way counts as spelled and as resolved, so a loop
    // through a second link is seen too.
    p.ancestors().skip(1).any(|a| std::fs::canonicalize(a).is_ok_and(|a| a == target))
}

/// The order to copy files in: big ones first, then the small ones from each
/// folder in turn (threads that write into one folder wait for each other).
/// `files` are (size, destination); returns their indexes.
pub fn order(files: &[(u64, &Path)]) -> Vec<usize> {
    let mut big: Vec<usize> = (0..files.len()).filter(|&i| files[i].0 >= BIG).collect();
    big.sort_by_key(|&i| std::cmp::Reverse(files[i].0));
    let mut seen: std::collections::HashMap<Option<&Path>, usize> = Default::default();
    let mut small: Vec<(usize, usize)> = Vec::new();
    for (i, (size, dst)) in files.iter().enumerate() {
        if *size < BIG {
            let nth = seen.entry(dst.parent()).or_default();
            small.push((*nth, i));
            *nth += 1;
        }
    }
    small.sort();
    big.extend(small.into_iter().map(|(_, i)| i));
    big
}

/// What a disk is, as far as copying goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Disk {
    /// Spinning disks, USB sticks, memory cards: two files at once make them
    /// jump back and forth, which is slower than one after the other.
    OneByOne,
    /// A network share, or a disk that doesn't say what it is.
    Unknown,
    Ssd,
    Nvme,
}

fn threads_for(disk: Disk, cores: usize) -> usize {
    match disk {
        Disk::OneByOne => 1,
        Disk::Unknown => 2,
        Disk::Ssd => cores.clamp(4, 8),
        Disk::Nvme => cores.clamp(4, 16),
    }
}

/// What the disks of a job take.
#[derive(Clone, Copy, Debug)]
pub struct Route {
    /// How many files to copy at once: what the slowest disk involved takes.
    pub threads: usize,
    /// Of the disks that are read, the slowest kind.
    from: Disk,
    /// Only Windows copies large files in a way of its own.
    #[cfg_attr(not(windows), allow(dead_code))]
    to: Disk,
    /// Tells this pair of disks from others.
    #[cfg_attr(not(windows), allow(dead_code))]
    disks: u64,
}

/// Large enough for several threads to share.
pub const HUGE: u64 = 64 << 20;

impl Route {
    /// Reading files in the order they lie on the disk saves time there.
    pub fn in_order(&self) -> bool {
        self.from == Disk::OneByOne
    }

    /// How many threads share a file of `size`, when `huge` of the job's files
    /// are [`HUGE`]. 1: the system copies it.
    #[cfg(any(windows, test))]
    fn ways(&self, size: u64, huge: usize) -> usize {
        // Files are copied side by side too; together they get eight.
        let ways = 8 / huge.clamp(1, self.threads.max(1));
        let fast = self.from == Disk::Nvme && self.to == Disk::Nvme;
        if fast && size >= HUGE && ways >= 2 && PACE.lock().is_ok_and(|p| p.get(&self.disks).is_some_and(Pace::share)) { ways } else { 1 }
    }
}

/// How fast large files went between two disks, in bytes per second: an NVMe
/// disk can also be a slow one, and there sharing a file makes it wait.
#[cfg(any(windows, test))]
#[derive(Default)]
struct Pace {
    system: f64,
    shared: f64,
}

#[cfg(any(windows, test))]
static PACE: std::sync::Mutex<std::collections::BTreeMap<u64, Pace>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(any(windows, test))]
impl Pace {
    /// Only disks this fast leave something to win.
    const FAST: f64 = 1e9;

    /// The system's copy goes first. If that was fast, sharing gets a try, and
    /// from then on the faster of the two.
    fn share(&self) -> bool {
        self.system >= Self::FAST && (self.shared == 0.0 || self.shared > self.system)
    }

    fn note(disks: u64, shared: bool, speed: f64) {
        if let Ok(mut all) = PACE.lock() {
            let p = all.entry(disks).or_default();
            *(if shared { &mut p.shared } else { &mut p.system }) = speed;
        }
    }
}

/// The disks between `sources` and `dest`.
pub fn route<'a>(sources: impl Iterator<Item = &'a Path>, dest: &Path) -> Route {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut folders: Vec<&Path> = sources.filter_map(|s| s.parent()).collect();
    folders.sort();
    folders.dedup();
    imp::route(&folders, dest, cores)
}

/// Copy one file to a name that doesn't exist yet, with its dates, its
/// attributes and what is attached to it (such as the mark Windows puts on
/// downloads). `tick` hears of the bytes copied, and can wait or stop it. A
/// copy that fails leaves nothing behind.
pub fn copy_file(src: &Path, dst: &Path, tick: &dyn Fn(u64) -> io::Result<()>) -> io::Result<()> {
    imp::copy_file(src, dst, tick)
}

/// The same, in the way that suits these disks. `huge`: see [`Route::ways`].
pub fn copy_on(route: &Route, huge: usize, f: &File, tick: &dyn Fn(u64) -> io::Result<()>) -> io::Result<()> {
    #[cfg(windows)]
    {
        let start = std::time::Instant::now();
        let paused = std::cell::Cell::new(std::time::Duration::ZERO);
        let tick = |n| {
            let t = std::time::Instant::now();
            let r = tick(n);
            paused.set(paused.get() + t.elapsed());
            r
        };
        let ways = route.ways(f.size, huge);
        let shared = if ways > 1 { imp::copy_large(&f.src, &f.dst, ways, &tick) } else { None };
        let by_us = shared.is_some();
        let r = shared.unwrap_or_else(|| copy_file(&f.src, &f.dst, &tick));
        // Several large ones at once say little about each. One that fell back
        // to the system took longer than that.
        if r.is_ok() && huge == 1 && f.size >= HUGE && by_us == (ways > 1) {
            let time = start.elapsed().saturating_sub(paused.get()).as_secs_f64();
            Pace::note(route.disks, by_us, f.size as f64 / time.max(0.001));
        }
        r
    }
    #[cfg(not(windows))]
    {
        let _ = (route, huge);
        copy_file(&f.src, &f.dst, tick)
    }
}

/// Sort `todo`, indexes of files, by where the files begin on their disk, so
/// that its head moves less. Asking takes a moment each: after a few seconds
/// the rest keeps its order.
pub fn by_position<'a>(todo: &mut [usize], path: impl Fn(usize) -> &'a Path) {
    const MOST: std::time::Duration = std::time::Duration::from_secs(3);
    let start = std::time::Instant::now();
    let mut at: Vec<(u64, usize)> = Vec::with_capacity(todo.len());
    for &i in todo.iter() {
        if start.elapsed() > MOST {
            break;
        }
        // Tiny ones have no place of their own: they come first.
        at.push((imp::position(path(i)).unwrap_or(0), i));
    }
    at.sort();
    for (slot, (_, i)) in todo.iter_mut().zip(at) {
        *slot = i;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Alike {
    Yes,
    No,
}

/// Memory that starts at a whole block, as reading past the system's memory
/// needs it.
struct Blocks {
    buf: Vec<u8>,
    at: usize,
}

impl Blocks {
    const LEN: usize = 1 << 20;
    const ALIGN: usize = 4096;

    fn new() -> Self {
        let buf = vec![0u8; Self::LEN + Self::ALIGN];
        let at = buf.as_ptr().align_offset(Self::ALIGN);
        Self { buf, at: if at < Self::ALIGN { at } else { 0 } }
    }
    fn space(&mut self) -> &mut [u8] {
        &mut self.buf[self.at..self.at + Self::LEN]
    }
}

/// Fill `buf` as far as the file goes.
fn read_full(f: &mut std::fs::File, buf: &mut [u8]) -> io::Result<usize> {
    use std::io::Read;
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
        // Past the system's memory, reads start at whole blocks: a short one
        // was the end of the file.
        if n % Blocks::ALIGN != 0 {
            break;
        }
    }
    Ok(n)
}

/// Whether the copy `dst` holds what `src` does. The copy is read from its
/// drive, not from what the system still has in memory of it.
pub fn compare(src: &Path, dst: &Path, tick: &dyn Fn(u64) -> io::Result<()>) -> io::Result<Alike> {
    thread_local! {
        static SPACE: std::cell::RefCell<(Blocks, Blocks)> = std::cell::RefCell::new((Blocks::new(), Blocks::new()));
    }
    let mut a = std::fs::File::open(src)?;
    let mut b = imp::open_stored(dst)?;
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(Alike::No);
    }
    SPACE.with_borrow_mut(|(x, y)| {
        loop {
            let n = read_full(&mut a, x.space())?;
            let m = read_full(&mut b, y.space())?;
            if x.space()[..n] != y.space()[..m] {
                return Ok(Alike::No);
            }
            tick(n as u64)?;
            if n < Blocks::LEN {
                return Ok(Alike::Yes);
            }
        }
    })
}

/// Have the system start writing what it still holds for the drive of `dir`.
pub fn settle(dir: &Path) {
    imp::settle(dir);
}

/// Wait until the drive has stored the last of these copies, and with it what
/// was written before.
pub fn confirm<'a>(copies: impl DoubleEndedIterator<Item = &'a Path>) -> io::Result<()> {
    imp::confirm(copies)
}

/// Give a copied folder the attributes of the original, once it is filled.
pub fn finish_dir(src: &Path, dst: &Path) {
    imp::finish_dir(src, dst);
}

/// Make the link `dst` point where the link `src` points.
pub fn copy_link(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(std::fs::read_link(src)?, dst);
    #[cfg(not(unix))]
    {
        let _ = (src, dst);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// Remove a link itself, never what it points to.
pub fn remove_link(p: &Path) -> io::Result<()> {
    // Windows removes links to folders as folders.
    if cfg!(windows) && std::fs::metadata(p).is_ok_and(|m| m.is_dir()) {
        std::fs::remove_dir(p)
    } else {
        std::fs::remove_file(p)
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        COPYPROGRESSROUTINE_PROGRESS, CopyFileExW, CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_INFO_BY_HANDLE_CLASS, FindClose, FindFirstStreamW,
        FindNextStreamW, FindStreamInfoStandard, SetFileInformationByHandle, WIN32_FIND_STREAM_DATA, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetDriveTypeW, GetFileAttributesW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, INVALID_FILE_ATTRIBUTES,
        LPPROGRESS_ROUTINE_CALLBACK_REASON, OPEN_EXISTING, SetFileAttributesW,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::core::PCWSTR;

    /// `p` for the Windows API, also when it is longer than 260 characters.
    fn wide(p: &Path) -> Vec<u16> {
        let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
        let s: Vec<u16> = abs.as_os_str().encode_wide().collect();
        let back = u16::from(b'\\');
        let mut out: Vec<u16> = Vec::with_capacity(s.len() + 8);
        if s.len() < 240 || s.starts_with(&[back, back, u16::from(b'?'), back]) {
            out.extend(&s);
        } else if s.starts_with(&[back, back]) {
            out.extend(r"\\?\UNC".encode_utf16());
            out.extend(&s[1..]);
        } else {
            out.extend(r"\\?\".encode_utf16());
            out.extend(&s);
        }
        out.push(0);
        out
    }

    fn win_err(e: windows::core::Error) -> io::Error {
        let c = e.code().0 as u32;
        if c & 0xFFFF_0000 == 0x8007_0000 {
            io::Error::from_raw_os_error((c & 0xFFFF) as i32)
        } else {
            io::Error::other(e.message())
        }
    }

    struct Watch<'a> {
        tick: &'a dyn Fn(u64) -> io::Result<()>,
        sent: Cell<i64>,
        stopped: RefCell<Option<io::Error>>,
    }

    unsafe extern "system" fn on_progress(
        _total: i64,
        done: i64,
        _stream_size: i64,
        _stream_done: i64,
        _stream: u32,
        _reason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
        _src: HANDLE,
        _dst: HANDLE,
        data: *const c_void,
    ) -> COPYPROGRESSROUTINE_PROGRESS {
        // SAFETY: `data` is the Watch on the stack of `copy_file`, which is
        // inside CopyFileExW on this very thread.
        let w = unsafe { &*(data as *const Watch) };
        let new = done - w.sent.replace(done);
        match (w.tick)(new.max(0) as u64) {
            Ok(()) => COPYPROGRESSROUTINE_PROGRESS(0), // PROGRESS_CONTINUE
            Err(e) => {
                *w.stopped.borrow_mut() = Some(e);
                COPYPROGRESSROUTINE_PROGRESS(1) // PROGRESS_CANCEL: Windows deletes the copy
            }
        }
    }

    pub fn copy_file(src: &Path, dst: &Path, tick: &dyn Fn(u64) -> io::Result<()>) -> io::Result<()> {
        const COPY_FILE_FAIL_IF_EXISTS: u32 = 1;
        // An encrypted (EFS) file can go to a disk without encryption.
        const COPY_FILE_ALLOW_DECRYPTED_DESTINATION: u32 = 8;
        let (s, d) = (wide(src), wide(dst));
        let w = Watch { tick, sent: Cell::new(0), stopped: RefCell::new(None) };
        // SAFETY: both names end in 0 and, like `w`, outlive the call.
        let r = unsafe {
            CopyFileExW(
                PCWSTR(s.as_ptr()),
                PCWSTR(d.as_ptr()),
                Some(on_progress),
                Some(&w as *const Watch as *const c_void),
                None,
                windows::Win32::Storage::FileSystem::COPYFILE_FLAGS(COPY_FILE_FAIL_IF_EXISTS | COPY_FILE_ALLOW_DECRYPTED_DESTINATION),
            )
        };
        match (r, w.stopped.into_inner()) {
            (Err(_), Some(e)) => Err(e),
            (r, _) => r.map_err(win_err),
        }
    }

    /// Files from this size on are written out one by one when they are
    /// checked; smaller ones together at the end.
    const FLUSH_FROM: u64 = 1 << 20;

    /// Opened to be read from the drive itself (FILE_FLAG_NO_BUFFERING). That
    /// also makes Windows write out first what it still holds of the file.
    pub fn open_stored(p: &Path) -> io::Result<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        const NO_BUFFERING: u32 = 0x2000_0000;
        const SEQUENTIAL: u32 = 0x0800_0000;
        if std::fs::metadata(p)?.len() >= FLUSH_FROM {
            flush(p)?;
        }
        let open = |flags| std::fs::OpenOptions::new().read(true).custom_flags(flags).open(p);
        match open(NO_BUFFERING | SEQUENTIAL) {
            // ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED: some drives can't.
            Err(e) if matches!(e.raw_os_error(), Some(87 | 50)) => {
                flush(p)?;
                open(SEQUENTIAL)
            }
            r => r,
        }
    }

    /// False: it can't be opened for that (it is read-only).
    fn flush(p: &Path) -> io::Result<bool> {
        match std::fs::OpenOptions::new().write(true).open(p) {
            Ok(f) => match f.sync_all() {
                // ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED: some network
                // drives don't know how to.
                Err(e) if !matches!(e.raw_os_error(), Some(1 | 50)) => Err(e),
                _ => Ok(true),
            },
            Err(_) => Ok(false),
        }
    }

    pub fn settle(_dir: &Path) {}

    pub fn confirm<'a>(copies: impl DoubleEndedIterator<Item = &'a Path>) -> io::Result<()> {
        // The log of the file system is in order, and the drive empties its
        // own memory: the last file brings along those before it.
        for p in copies.rev() {
            if flush(p)? {
                break;
            }
        }
        Ok(())
    }

    pub fn finish_dir(src: &Path, dst: &Path) {
        // Read-only, hidden, system and archive: what a folder with its own
        // icon needs, too.
        const KEPT: u32 = 0x1 | 0x2 | 0x4 | 0x20;
        let (s, d) = (wide(src), wide(dst));
        // SAFETY: names that end in 0.
        unsafe {
            let a = GetFileAttributesW(PCWSTR(s.as_ptr()));
            if a != INVALID_FILE_ATTRIBUTES && a & (KEPT & !0x20) != 0 {
                let _ = SetFileAttributesW(PCWSTR(d.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(a & KEPT));
            }
        }
    }

    pub fn route(sources: &[&Path], dest: &Path, cores: usize) -> Route {
        let mut roots: Vec<Vec<u16>> = sources.iter().filter_map(|p| volume_root(p)).collect();
        roots.sort();
        roots.dedup();
        let slowest = |disks: &mut dyn Iterator<Item = Disk>| disks.min_by_key(|d| threads_for(*d, cores)).unwrap_or(Disk::Unknown);
        let from = slowest(&mut roots.iter().map(|r| disk(r)));
        let to = slowest(&mut volume_root(dest).iter().map(|r| disk(r)));
        let disks = {
            use std::hash::{Hash, Hasher};
            let mut h = std::hash::DefaultHasher::new();
            (&roots, volume_root(dest)).hash(&mut h);
            h.finish()
        };
        Route { threads: threads_for(from, cores).min(threads_for(to, cores)), from, to, disks }
    }

    /// Where the file begins on its disk.
    pub fn position(p: &Path) -> Option<u64> {
        const FSCTL_GET_RETRIEVAL_POINTERS: u32 = 0x0009_0073;
        let f = std::fs::File::open(p).ok()?;
        let from = 0u64;
        // How many, where the first starts in the file; then where it ends
        // and its place on the disk.
        let mut out = [0u64; 4];
        let mut got = 0u32;
        // SAFETY: an open file; the buffers and their sizes match. There is
        // mostly more to tell, which makes this an error with a filled buffer.
        let r = unsafe {
            DeviceIoControl(
                HANDLE(f.as_raw_handle()),
                FSCTL_GET_RETRIEVAL_POINTERS,
                Some(&from as *const u64 as *const c_void),
                8,
                Some(out.as_mut_ptr() as *mut c_void),
                32,
                Some(&mut got),
                None,
            )
        };
        const ERROR_MORE_DATA: u32 = 0x8007_00EA;
        (r.is_ok() || r.is_err_and(|e| e.code().0 as u32 == ERROR_MORE_DATA)).then_some(())?;
        // All ones: a hole at the start.
        (out[0] as u32 > 0 && out[3] != u64::MAX).then_some(out[3])
    }

    /// Copy a large file piece by piece. None when that isn't possible here,
    /// with nothing left behind: then the system copies it.
    pub fn copy_large(src: &Path, dst: &Path, ways: usize, tick: &dyn Fn(u64) -> io::Result<()>) -> Option<io::Result<()>> {
        let told = Cell::new(false);
        let r = pieces(src, dst, ways, &|n| tick(n).inspect_err(|_| told.set(true)));
        match r {
            Ok(true) => Some(Ok(())),
            Ok(false) => None,
            // Cancelled, or no space: the system can't do any better.
            Err(e) if told.get() || matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::AlreadyExists) => Some(Err(e)),
            Err(e) => {
                crate::crash::log(&format!("large copy of {}: {e}", src.display()));
                None
            }
        }
    }

    /// Ok(false): not a file for this. After an error nothing is left.
    fn pieces(src: &Path, dst: &Path, ways: usize, tick: &dyn Fn(u64) -> io::Result<()>) -> io::Result<bool> {
        use crate::blocks::{self, SECTOR};
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const NO_BUFFERING: u32 = 0x2000_0000;
        const READ: u32 = 1; // FILE_SHARE_READ
        const DELETE: u32 = 4; // FILE_SHARE_DELETE
        const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
        // Sparse, link, compressed, offline, encrypted, only in the cloud.
        const SPECIAL: u32 = 0x200 | 0x400 | 0x800 | 0x1000 | 0x4000 | 0x4_0000 | 0x40_0000;
        // Nobody may write to it meanwhile.
        let open_src = || {
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(READ | DELETE)
                .custom_flags(NO_BUFFERING)
                .open(src)
        };
        let Ok(from) = open_src() else { return Ok(false) };
        let meta = from.metadata()?;
        let len = meta.len();
        if len == 0 || meta.file_attributes() & SPECIAL != 0 || has_extras(&from) {
            return Ok(false);
        }
        let Some(streams) = streams(src) else { return Ok(false) };
        let open_dst = |new: bool| {
            std::fs::OpenOptions::new()
                .access_mode(0xC001_0000) // GENERIC_READ | GENERIC_WRITE | DELETE
                .share_mode(READ | 2 | DELETE)
                .create_new(new)
                .write(true)
                .custom_flags(NO_BUFFERING)
                .open(dst)
        };
        let to = match open_dst(true) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
            Err(_) => return Ok(false),
        };
        let sparse = |on: bool| {
            let on = [u8::from(on)];
            // SAFETY: an open file, and a buffer with its size.
            unsafe { DeviceIoControl(HANDLE(to.as_raw_handle()), FSCTL_SET_SPARSE, Some(on.as_ptr() as *const c_void), 1, None, 0, None, None) }.map_err(win_err)
        };
        // While this is on, the file goes away when CircleBack does: half a
        // copy must not look like a whole one.
        let doomed = |on: bool| set_info(&to, 4, &[u8::from(on)]); // FileDispositionInfo
        let work = || -> io::Result<()> {
            for s in &streams {
                let with = |p: &Path| {
                    let mut n = p.as_os_str().to_owned();
                    n.push(s);
                    PathBuf::from(n)
                };
                io::copy(&mut std::fs::File::open(with(src))?, &mut std::fs::File::create(with(dst))?)?;
            }
            let pairs = (0..ways).map(|_| Ok((open_src()?, open_dst(false)?))).collect::<io::Result<Vec<_>>>()?;
            doomed(true)?;
            // Windows fills a file with zeros up to where something is
            // written, one writer at a time. A sparse file it doesn't: with
            // its last sector there, all of it can be written at once.
            sparse(true)?;
            to.set_len(len)?;
            let mut zeros = blocks::Space::new(SECTOR);
            std::os::windows::fs::FileExt::seek_write(&to, zeros.all(), (len - 1) / SECTOR as u64 * SECTOR as u64)?;
            blocks::pieces(&pairs, len, tick)?;
            drop(pairs);
            to.set_len(len)?;
            sparse(false)?;
            // FILE_BASIC_INFO: when it was created, read, written and changed
            // (0: leave it), and its attributes: read-only, hidden, system,
            // not indexed, and archive as for anything new.
            let mut info = [0u8; 40];
            info[16..24].copy_from_slice(&meta.last_write_time().to_le_bytes());
            info[32..36].copy_from_slice(&(meta.file_attributes() & (0x1 | 0x2 | 0x4 | 0x2000) | 0x20).to_le_bytes());
            set_info(&to, 0, &info)?;
            doomed(false)
        };
        let r = work();
        if r.is_err() {
            let _ = doomed(true);
        }
        drop(to);
        if r.is_err() && dst.symlink_metadata().is_ok() {
            let _ = std::fs::remove_file(dst);
        }
        r.map(|()| true)
    }

    fn set_info(f: &std::fs::File, class: i32, info: &[u8]) -> io::Result<()> {
        #[repr(C, align(8))]
        struct Aligned([u8; 40]);
        let mut a = Aligned([0; 40]);
        a.0[..info.len()].copy_from_slice(info);
        // SAFETY: an open file; the buffer is aligned and its size goes along.
        unsafe { SetFileInformationByHandle(HANDLE(f.as_raw_handle()), FILE_INFO_BY_HANDLE_CLASS(class), a.0.as_ptr() as *const c_void, info.len() as u32) }
            .map_err(win_err)
    }

    /// Extended attributes, which Linux on Windows (WSL) uses: rare, and the
    /// system's copy keeps them. Also true when it can't be told.
    fn has_extras(f: &std::fs::File) -> bool {
        #[link(name = "ntdll")]
        unsafe extern "system" {
            fn NtQueryInformationFile(file: *mut c_void, status: *mut [usize; 2], info: *mut c_void, len: u32, class: u32) -> i32;
        }
        let (mut status, mut size) = ([0usize; 2], 0u32);
        // SAFETY: an open file, and room for a FILE_EA_INFORMATION (class 7).
        let r = unsafe { NtQueryInformationFile(f.as_raw_handle(), &mut status, &mut size as *mut u32 as *mut c_void, 4, 7) };
        r != 0 || size != 0
    }

    /// What is attached to a file, as ":name:$DATA". None: not known.
    fn streams(p: &Path) -> Option<Vec<std::ffi::OsString>> {
        use std::os::windows::ffi::OsStringExt;
        let name = wide(p);
        let mut d = WIN32_FIND_STREAM_DATA::default();
        let data = &mut d as *mut WIN32_FIND_STREAM_DATA as *mut c_void;
        // ERROR_HANDLE_EOF: no (more) streams.
        let eof = |e: &windows::core::Error| e.code().0 as u32 == 0x8007_0026;
        // SAFETY: the name ends in 0, and `data` has room for the level asked for.
        let h = match unsafe { FindFirstStreamW(PCWSTR(name.as_ptr()), FindStreamInfoStandard, data, None) } {
            Ok(h) => h,
            Err(e) => return eof(&e).then(Vec::new),
        };
        let mut out = Vec::new();
        let ok = loop {
            let n = d.cStreamName.iter().position(|&c| c == 0).unwrap_or(d.cStreamName.len());
            let s = std::ffi::OsString::from_wide(&d.cStreamName[..n]);
            if s != "::$DATA" {
                out.push(s);
            }
            // SAFETY: as above, with a handle from there.
            if let Err(e) = unsafe { FindNextStreamW(h, data) } {
                break eof(&e);
            }
        };
        // SAFETY: opened above.
        let _ = unsafe { FindClose(h) };
        ok.then_some(out)
    }

    /// "C:\", "\\server\share\" or the folder a disk is mounted on.
    fn volume_root(p: &Path) -> Option<Vec<u16>> {
        let w = wide(p);
        let mut buf = vec![0u16; w.len().max(260) + 4];
        // SAFETY: `w` ends in 0; the length of `buf` goes along.
        unsafe { GetVolumePathNameW(PCWSTR(w.as_ptr()), &mut buf) }.ok()?;
        let n = buf.iter().position(|&c| c == 0)?;
        buf.truncate(n + 1);
        Some(buf)
    }

    fn disk(root: &[u16]) -> Disk {
        // SAFETY: `root` ends in 0.
        match unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } {
            2 => return Disk::OneByOne, // DRIVE_REMOVABLE
            3 => {}                     // DRIVE_FIXED
            _ => return Disk::Unknown,
        }
        let mut name = [0u16; 64];
        // SAFETY: as above.
        if unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(root.as_ptr()), &mut name) }.is_err() {
            return Disk::Unknown;
        }
        // "\\?\Volume{…}\" is the root folder; without the last \ it is the disk.
        let Some(end) = name.iter().position(|&c| c == 0).filter(|&n| n > 0) else { return Disk::Unknown };
        name[end - 1] = 0;
        // SAFETY: no access rights are asked for, which needs no administrator.
        let Ok(h) = (unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }) else {
            return Disk::Unknown;
        };
        // DEVICE_SEEK_PENALTY_DESCRIPTOR: a flag at byte 8.
        let seeks = query(h, 7, 12).map(|d| d[8] != 0);
        // STORAGE_DEVICE_DESCRIPTOR: the bus at byte 28.
        let bus = query(h, 0, 1024).map(|d| u32::from_le_bytes([d[28], d[29], d[30], d[31]]));
        // SAFETY: opened above.
        let _ = unsafe { CloseHandle(h) };
        kind(seeks, bus)
    }

    pub(super) fn kind(seeks: Option<bool>, bus: Option<u32>) -> Disk {
        const USB: u32 = 7;
        const SD: u32 = 12;
        const MMC: u32 = 13;
        const NVME: u32 = 17;
        match (seeks, bus) {
            (Some(true), _) | (_, Some(SD | MMC)) => Disk::OneByOne,
            // Most likely a spinning disk in a case that doesn't say so.
            (None, Some(USB)) => Disk::OneByOne,
            (_, Some(NVME)) => Disk::Nvme,
            (Some(false), _) => Disk::Ssd,
            _ => Disk::Unknown,
        }
    }

    /// IOCTL_STORAGE_QUERY_PROPERTY for `property`; at least 32 bytes when
    /// more than that is asked for, else all of `len`.
    fn query(h: HANDLE, property: u32, len: usize) -> Option<Vec<u8>> {
        const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
        let ask = [property, 0, 0];
        let mut out = vec![0u8; len];
        let mut got = 0u32;
        // SAFETY: the buffers and their sizes match and outlive the call.
        unsafe {
            DeviceIoControl(
                h,
                IOCTL_STORAGE_QUERY_PROPERTY,
                Some(ask.as_ptr() as *const c_void),
                12,
                Some(out.as_mut_ptr() as *mut c_void),
                len as u32,
                Some(&mut got),
                None,
            )
        }
        .ok()?;
        (got as usize >= len.min(32)).then_some(out)
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;

    /// Between two looks at pause and cancel.
    const CHUNK: usize = 16 << 20;
    const BUF: usize = 1 << 20;

    pub fn copy_file(src: &Path, dst: &Path, tick: &dyn Fn(u64) -> io::Result<()>) -> io::Result<()> {
        let from = std::fs::File::open(src)?;
        let meta = from.metadata()?;
        // Only this user can read it until it has its own permissions.
        let to = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(dst)?;
        let r = fill(&from, &to, meta.len(), tick).and_then(|()| {
            keep_attached(&from, &to);
            // Some disks (FAT, some shares) keep no permissions.
            let _ = to.set_permissions(meta.permissions());
            set_times(&to, &meta);
            // A full disk or a lost share can show up only here.
            close(to)
        });
        if r.is_err() {
            let _ = std::fs::remove_file(dst);
        }
        r
    }

    /// Written out, and no longer in the system's memory, so that reading it
    /// reads the drive.
    pub fn open_stored(p: &Path) -> io::Result<std::fs::File> {
        let f = std::fs::File::open(p)?;
        match f.sync_all() {
            // Some file systems can't.
            Err(e) if !matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)) => return Err(e),
            _ => {}
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: an open file.
            unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        }
        Ok(f)
    }

    /// All at once is much faster than file by file.
    pub fn settle(dir: &Path) {
        #[cfg(target_os = "linux")]
        if let Ok(d) = std::fs::File::open(dir) {
            use std::os::fd::AsRawFd;
            // SAFETY: an open folder.
            unsafe { libc::syncfs(d.as_raw_fd()) };
        }
        let _ = dir;
    }

    pub fn confirm<'a>(_copies: impl DoubleEndedIterator<Item = &'a Path>) -> io::Result<()> {
        Ok(()) // `open_stored` waited for each of them.
    }

    fn close(f: std::fs::File) -> io::Result<()> {
        use std::os::fd::IntoRawFd;
        // SAFETY: the file gave up its descriptor, so it is closed once.
        match unsafe { libc::close(f.into_raw_fd()) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    fn set_times(f: &std::fs::File, meta: &std::fs::Metadata) {
        let mut t = std::fs::FileTimes::new();
        if let Ok(m) = meta.modified() {
            t = t.set_modified(m);
        }
        if let Ok(a) = meta.accessed() {
            t = t.set_accessed(a);
        }
        let _ = f.set_times(t);
    }

    fn fill(mut from: &std::fs::File, mut to: &std::fs::File, len: u64, tick: &dyn Fn(u64) -> io::Result<()>) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            // On Btrfs and XFS the copy can share the original's blocks until
            // one of them changes: done at once, whatever the size.
            // SAFETY: two open files.
            if len > 0 && unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE as _, from.as_raw_fd()) } == 0 {
                return tick(len);
            }
            // Else the kernel copies, without a detour through this program.
            let mut any = false;
            while len > 0 {
                // SAFETY: two open files, at their own positions.
                let n = unsafe {
                    libc::copy_file_range(from.as_raw_fd(), std::ptr::null_mut(), to.as_raw_fd(), std::ptr::null_mut(), CHUNK, 0)
                };
                match n {
                    1.. => {
                        any = true;
                        tick(n as u64)?;
                    }
                    0 if any => return Ok(()),
                    // Some file systems say 0 or refuse at the start.
                    0 => break,
                    _ => {
                        let e = io::Error::last_os_error();
                        match e.raw_os_error() {
                            Some(libc::EINTR) => {}
                            Some(libc::ENOSPC | libc::EDQUOT | libc::EFBIG) => return Err(e),
                            _ if any => return Err(e),
                            _ => break,
                        }
                    }
                }
            }
        }
        thread_local! {
            static SPACE: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let _ = (len, CHUNK);
        SPACE.with_borrow_mut(|buf| {
            buf.resize(BUF, 0);
            loop {
                let n = match from.read(buf) {
                    Ok(0) => return Ok(()),
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                };
                to.write_all(&buf[..n])?;
                tick(n as u64)?;
            }
        })
    }

    /// Extended attributes of the user's own (tags, where a download came from).
    #[cfg(target_os = "linux")]
    fn keep_attached(from: &std::fs::File, to: &std::fs::File) {
        use std::os::fd::AsRawFd;
        let (from, to) = (from.as_raw_fd(), to.as_raw_fd());
        // SAFETY (all calls): open files, names that end in 0, and buffers
        // whose length goes along.
        let size = unsafe { libc::flistxattr(from, std::ptr::null_mut(), 0) };
        if size <= 0 {
            return;
        }
        let mut names = vec![0u8; size as usize];
        let size = unsafe { libc::flistxattr(from, names.as_mut_ptr().cast(), names.len()) };
        if size <= 0 {
            return;
        }
        for name in names[..size as usize].split_inclusive(|&b| b == 0) {
            if !name.starts_with(b"user.") || !name.ends_with(&[0]) {
                continue;
            }
            let p = name.as_ptr().cast();
            let n = unsafe { libc::fgetxattr(from, p, std::ptr::null_mut(), 0) };
            if n < 0 {
                continue;
            }
            let mut value = vec![0u8; n as usize];
            let n = unsafe { libc::fgetxattr(from, p, value.as_mut_ptr().cast(), value.len()) };
            if n >= 0 {
                unsafe { libc::fsetxattr(to, p, value.as_ptr().cast(), n as usize, 0) };
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn keep_attached(_from: &std::fs::File, _to: &std::fs::File) {}

    pub fn finish_dir(src: &Path, dst: &Path) {
        let Ok(meta) = std::fs::metadata(src) else { return };
        if let Ok(d) = std::fs::File::open(dst) {
            set_times(&d, &meta);
        }
        let _ = std::fs::set_permissions(dst, meta.permissions());
    }

    /// Where the file begins on its disk.
    #[cfg(target_os = "linux")]
    pub fn position(p: &Path) -> Option<u64> {
        use std::os::fd::AsRawFd;
        const FS_IOC_FIEMAP: u64 = 0xC020_660B;
        let f = std::fs::File::open(p).ok()?;
        // struct fiemap with room for one extent: from 0 to the end, and how
        // many extents fit in the upper half of the fourth number.
        let mut map = [0u64; 11];
        map[1] = u64::MAX;
        // struct fields: start, length, (flags, found), (room, reserved).
        let room = |n: u32| u64::from_ne_bytes([n.to_ne_bytes(), [0; 4]].concat().try_into().unwrap_or_default());
        map[3] = room(1);
        // SAFETY: an open file, and a buffer as large as it says.
        let r = unsafe { libc::ioctl(f.as_raw_fd(), FS_IOC_FIEMAP as _, map.as_mut_ptr()) };
        let found = u32::from_ne_bytes(map[2].to_ne_bytes()[4..].try_into().ok()?);
        (r == 0 && found > 0).then_some(map[5])
    }
    #[cfg(not(target_os = "linux"))]
    pub fn position(_p: &Path) -> Option<u64> {
        None
    }

    pub fn route(sources: &[&Path], dest: &Path, cores: usize) -> Route {
        let table = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let mounts = mounts(&table);
        let find = |p: &Path| {
            let p = std::fs::canonicalize(p).ok()?;
            // The last one mounted on a folder hides those before it.
            mounts.iter().enumerate().filter(|(_, m)| p.starts_with(&m.at)).max_by_key(|(i, m)| (m.at.as_os_str().len(), *i)).map(|(_, m)| m)
        };
        let to = find(dest);
        // Sharing blocks within one Btrfs disk is done in order anyway;
        // threads only get in each other's way.
        if let Some(to) = to
            && to.fs == "btrfs"
            && sources.iter().all(|s| find(s).is_some_and(|m| m.fs == "btrfs" && m.from == to.from))
        {
            return Route { threads: 1, from: Disk::Ssd, to: Disk::Ssd, disks: 0 };
        }
        let mut disks: Vec<Disk> = Vec::new();
        let mut last: Option<PathBuf> = None;
        for m in sources.iter().map(|s| find(s)) {
            // Thousands of folders are mostly on one disk.
            if let Some(m) = m
                && last.as_ref() == Some(&m.at)
            {
                continue;
            }
            last = m.map(|m| m.at.clone());
            disks.push(m.map_or(Disk::Unknown, disk));
        }
        let to = to.map_or(Disk::Unknown, disk);
        let from = disks.iter().copied().min_by_key(|d| threads_for(*d, cores)).unwrap_or(to);
        Route { threads: threads_for(from, cores).min(threads_for(to, cores)), from, to, disks: 0 }
    }

    pub(super) struct Mount {
        pub at: PathBuf,
        pub fs: String,
        pub from: String,
    }

    /// The lines of /proc/self/mountinfo.
    pub(super) fn mounts(table: &str) -> Vec<Mount> {
        // Spaces and such are written as \040.
        fn plain(s: &str) -> Vec<u8> {
            let b = s.as_bytes();
            let mut out = Vec::with_capacity(b.len());
            let mut i = 0;
            while i < b.len() {
                let code = (b[i] == b'\\').then(|| s.get(i + 1..i + 4)).flatten().and_then(|o| u8::from_str_radix(o, 8).ok());
                out.push(code.unwrap_or(b[i]));
                i += if code.is_some() { 4 } else { 1 };
            }
            out
        }
        use std::os::unix::ffi::OsStringExt;
        table
            .lines()
            .filter_map(|l| {
                let (left, right) = l.split_once(" - ")?;
                let mut right = right.split(' ');
                Some(Mount {
                    at: std::ffi::OsString::from_vec(plain(left.split(' ').nth(4)?)).into(),
                    fs: right.next()?.to_owned(),
                    from: String::from_utf8_lossy(&plain(right.next()?)).into_owned(),
                })
            })
            .collect()
    }

    fn disk(m: &Mount) -> Disk {
        if matches!(m.fs.as_str(), "tmpfs" | "ramfs") {
            return Disk::Nvme;
        }
        let Some(name) = std::fs::canonicalize(&m.from).ok().filter(|p| p.starts_with("/dev")).and_then(|p| Some(p.file_name()?.to_owned()))
        else {
            return Disk::Unknown; // a network share, or a program's file system
        };
        // /sys/class/block/sda1 is inside its disk's folder, sda.
        let Ok(mut dir) = std::fs::canonicalize(Path::new("/sys/class/block").join(&name)) else { return Disk::Unknown };
        if dir.join("partition").exists() {
            dir.pop();
        }
        let flag = |f: &str| std::fs::read_to_string(dir.join(f)).ok().map(|s| s.trim() == "1");
        kind(&dir.file_name().unwrap_or_default().to_string_lossy(), flag("queue/rotational"), flag("removable"))
    }

    pub(super) fn kind(name: &str, spins: Option<bool>, removable: Option<bool>) -> Disk {
        match (spins, removable) {
            _ if name.starts_with("mmcblk") => Disk::OneByOne,
            (Some(true), _) | (_, Some(true)) => Disk::OneByOne,
            (Some(false), _) if name.starts_with("nvme") => Disk::Nvme,
            (Some(false), _) => Disk::Ssd,
            _ => Disk::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_files_are_shared_only_where_it_pays() {
        let r = |threads, from, to, disks| Route { threads, from, to, disks };
        let nvme = r(16, Disk::Nvme, Disk::Nvme, 901);
        assert_eq!(nvme.ways(HUGE, 1), 1, "the system goes first");
        Pace::note(901, false, 0.4e9);
        assert_eq!(nvme.ways(HUGE, 1), 1, "a slow disk");
        Pace::note(901, false, 2e9);
        assert_eq!([1, 2, 50].map(|huge| nvme.ways(HUGE, huge)), [8, 4, 1]);
        assert_eq!(nvme.ways(HUGE - 1, 1), 1);
        assert_eq!(r(16, Disk::Nvme, Disk::Nvme, 902).ways(HUGE, 1), 1, "other disks");
        assert_eq!(r(1, Disk::OneByOne, Disk::Nvme, 901).ways(HUGE, 1), 1);
        Pace::note(901, true, 1.5e9);
        assert_eq!(nvme.ways(HUGE, 1), 1, "it was slower");
        Pace::note(901, true, 3e9);
        assert_eq!(nvme.ways(HUGE, 1), 8);
    }

    #[test]
    fn files_are_put_in_the_order_of_the_disk() {
        let dir = std::env::temp_dir().join(format!("cb-order-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files: Vec<PathBuf> = (0..20).map(|i| dir.join(format!("{i}"))).collect();
        for f in &files {
            std::fs::write(f, vec![1u8; 200_000]).unwrap();
            std::fs::File::options().write(true).open(f).unwrap().sync_all().unwrap();
        }
        let mut todo: Vec<usize> = (0..20).rev().chain([20]).collect();
        let gone = dir.join("gone");
        by_position(&mut todo, |i| files.get(i).unwrap_or(&gone));
        let at: Vec<u64> = todo.iter().map(|&i| files.get(i).and_then(|f| imp::position(f)).unwrap_or(0)).collect();
        assert!(at.is_sorted(), "{at:?}");
        todo.sort();
        assert_eq!(todo, (0..21).collect::<Vec<_>>());
        // NTFS always knows.
        assert!(cfg!(not(windows)) || at[1] > 0, "{at:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Our own way of copying keeps what the system's copy does.
    #[cfg(windows)]
    #[test]
    fn large_copies_are_like_the_systems() {
        use crate::blocks::PIECE;
        use std::os::windows::fs::MetadataExt;
        let dir = std::env::temp_dir().join(format!("cb-large-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("one.raw"), dir.join("two.raw"));
        let data: Vec<u8> = (0..3 * PIECE + 12345).map(|i| (i * 31 + i / 4099) as u8).collect();
        std::fs::write(&a, &data).unwrap();
        std::fs::write(dir.join("one.raw:Zone.Identifier"), "ZoneId=3").unwrap();
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        std::fs::File::options().write(true).open(&a).unwrap().set_modified(t).unwrap();
        assert!(std::process::Command::new("attrib").arg("+h").arg(&a).status().unwrap().success());
        for how in [1, 4] {
            imp::copy_large(&a, &b, how, &|_| Ok(())).expect("possible here").unwrap();
            assert!(std::fs::read(&b).unwrap() == data);
            assert_eq!(std::fs::read_to_string(dir.join("two.raw:Zone.Identifier")).unwrap(), "ZoneId=3");
            let m = std::fs::metadata(&b).unwrap();
            assert_eq!(m.modified().unwrap(), t);
            assert_eq!(m.file_attributes() & 0x202, 0x2, "hidden, and no longer sparse");
            // Never over a file, and nothing is left of one that was stopped.
            assert!(imp::copy_large(&a, &b, how, &|_| Ok(())).unwrap().is_err());
            assert!(std::fs::read(&b).unwrap() == data);
            std::fs::remove_file(&b).unwrap();
            assert!(imp::copy_large(&a, &b, how, &|_| Err(io::Error::other("stop"))).unwrap().is_err());
            assert!(b.symlink_metadata().is_err());
        }
        // While a program writes to it, the system decides.
        let _open = std::fs::File::options().write(true).open(&a).unwrap();
        assert!(imp::copy_large(&a, &b, 4, &|_| Ok(())).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// By hand, on Windows: CB_COPY_BENCH=D:\folder cargo test large_speed -- --ignored --nocapture
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn large_speed() {
            let dir = PathBuf::from(std::env::var("CB_COPY_BENCH").unwrap()).join("cb-large-bench");
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        let r = route([a.as_path()].into_iter(), &b);
        println!("{r:?}");
        let mut x = 1u64;
        let part: Vec<u8> = (0..4 << 20).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect();
        for mb in [64, 1024] {
            let mut f = std::fs::File::create(&a).unwrap();
            (0..mb / 4).for_each(|_| std::io::Write::write_all(&mut f, &part).unwrap());
            f.sync_all().unwrap();
            drop(f);
            let mut rows: Vec<(usize, Vec<(f64, f64)>)> = [1, 2, 4, 8].map(|h| (h, vec![])).into();
            for _ in 0..5 {
                for (how, times) in &mut rows {
                    // 1 is the system's copy. Opened this way, Windows forgets what it holds of it.
                    drop(imp::open_stored(&a).unwrap());
                    let t = std::time::Instant::now();
                    if *how == 1 { copy_file(&a, &b, &|_| Ok(())).unwrap() } else { imp::copy_large(&a, &b, *how, &|_| Ok(())).unwrap().unwrap() }
                    let done = t.elapsed().as_secs_f64();
                    std::fs::File::options().write(true).open(&b).unwrap().sync_all().unwrap();
                    times.push((done, t.elapsed().as_secs_f64()));
                    std::fs::remove_file(&b).unwrap();
                }
            }
            for (how, mut t) in rows {
                t.sort_by(|a, b| a.1.total_cmp(&b.1));
                println!("{mb} MB, {how} at once: done {:.3} s, on the disk {:.3} s ({:.3} to {:.3})", t[2].0, t[2].1, t[0].1, t[4].1);
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copies_are_compared_to_the_last_byte() {
        let dir = std::env::temp_dir().join(format!("cb-compare-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        for len in [0, 1, 4095, 4096, 5000, Blocks::LEN, Blocks::LEN + 1, 3 * Blocks::LEN + 4096] {
            let data: Vec<u8> = (0..len).map(|i| (i * 7 + i / 251) as u8).collect();
            std::fs::write(&a, &data).unwrap();
            std::fs::write(&b, &data).unwrap();
            let seen = std::cell::Cell::new(0);
            let tick = |n| {
                seen.set(seen.get() + n);
                Ok(())
            };
            assert_eq!(compare(&a, &b, &tick).unwrap(), Alike::Yes, "{len}");
            assert_eq!(seen.get(), len as u64);
            confirm([b.as_path()].into_iter()).unwrap();
            if let Some(last) = len.checked_sub(1) {
                let mut other = data.clone();
                other[last] ^= 1;
                std::fs::write(&b, &other).unwrap();
                assert_eq!(compare(&a, &b, &tick).unwrap(), Alike::No, "{len}");
                std::fs::write(&b, &data[..last]).unwrap();
                assert_eq!(compare(&a, &b, &tick).unwrap(), Alike::No, "{len}, shorter");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn big_files_first_then_one_from_each_folder() {
        let p = ["a/1", "a/2", "b/1", "a/huge", "b/large"].map(Path::new);
        let files: Vec<(u64, &Path)> = [1, 1, 1, BIG * 2, BIG].into_iter().zip(p).collect();
        assert_eq!(order(&files), [3, 4, 0, 2, 1]);
    }

    #[test]
    fn slow_disks_get_one_file_at_a_time() {
        assert_eq!(threads_for(Disk::OneByOne, 16), 1);
        assert_eq!(threads_for(Disk::Unknown, 16), 2);
        assert_eq!(threads_for(Disk::Ssd, 16), 8);
        assert_eq!(threads_for(Disk::Nvme, 32), 16);
        assert_eq!(threads_for(Disk::Nvme, 2), 4);
        let tmp = std::env::temp_dir();
        let n = route([tmp.join("a"), tmp.join("b")].iter().map(PathBuf::as_path), &tmp).threads;
        println!("the temp folder's disk takes {n} at a time");
        assert!((1..=16).contains(&n));
    }

    #[cfg(windows)]
    #[test]
    fn what_windows_says_about_a_disk() {
        assert_eq!(imp::kind(Some(true), Some(11)), Disk::OneByOne);
        assert_eq!(imp::kind(None, Some(7)), Disk::OneByOne);
        assert_eq!(imp::kind(Some(false), Some(7)), Disk::Ssd);
        assert_eq!(imp::kind(Some(false), Some(17)), Disk::Nvme);
        assert_eq!(imp::kind(None, None), Disk::Unknown);
    }

    #[cfg(unix)]
    #[test]
    fn what_linux_says_about_a_disk() {
        assert_eq!(imp::kind("sda", Some(true), Some(false)), Disk::OneByOne);
        assert_eq!(imp::kind("sdb", Some(false), Some(true)), Disk::OneByOne);
        assert_eq!(imp::kind("mmcblk0", Some(false), Some(false)), Disk::OneByOne);
        assert_eq!(imp::kind("nvme0n1", Some(false), Some(false)), Disk::Nvme);
        assert_eq!(imp::kind("dm-0", Some(false), Some(false)), Disk::Ssd);
        let m = imp::mounts("36 35 0:31 /home /home rw shared:1 - btrfs /dev/nvme0n1p3 rw\n40 35 8:17 / /run/media/tom/My\\040Card rw - vfat /dev/sdb1 rw\n");
        assert_eq!((m[0].fs.as_str(), m[0].from.as_str()), ("btrfs", "/dev/nvme0n1p3"));
        assert_eq!(m[1].at, Path::new("/run/media/tom/My Card"));
    }

    /// Where a download came from (Firefox and others note it), and tags.
    #[cfg(target_os = "linux")]
    #[test]
    fn keeps_extended_attributes() {
        let dir = std::env::temp_dir().join(format!("cb-xattr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::write(&a, "x").unwrap();
        let c = |p: &Path| std::ffi::CString::new(p.to_str().unwrap()).unwrap();
        let name = c"user.xdg.origin.url";
        let url = b"https://example.org/";
        let set = unsafe { libc::setxattr(c(&a).as_ptr(), name.as_ptr(), url.as_ptr().cast(), url.len(), 0) };
        copy_file(&a, &b, &|_| Ok(())).unwrap();
        // Some test machines' temp folder can't keep them.
        if set == 0 {
            let mut buf = [0u8; 64];
            let n = unsafe { libc::getxattr(c(&b).as_ptr(), name.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
            assert_eq!(&buf[..n.max(0) as usize], url);
        }
        assert!(copy_file(&a, &b, &|_| Ok(())).is_err(), "never over an existing file");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "x");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
