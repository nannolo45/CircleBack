//! Small facts fetched in the background: how many items a folder holds
//! (shown next to folders in the columns) and drive labels / free space.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};

const COUNT_TTL: Duration = Duration::from_secs(20);
const COUNT_CACHE_LIMIT: usize = 20_000;

/// Item counts for folders that are visible but not opened.
pub struct Counts {
    cache: HashMap<PathBuf, (Option<usize>, Instant)>,
    tx: Sender<PathBuf>,
    rx: Receiver<(PathBuf, Option<usize>)>,
}

impl Counts {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, req_rx) = unbounded::<PathBuf>();
        let (res_tx, rx) = unbounded();
        for i in 0..2 {
            let req_rx: Receiver<PathBuf> = req_rx.clone();
            let res_tx = res_tx.clone();
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name(format!("folder-count-{i}"))
                .spawn(move || {
                    for p in req_rx {
                        let n = std::fs::read_dir(&p).ok().map(|it| it.count());
                        if res_tx.send((p, n)).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                })
                .expect("spawn count thread");
        }
        Self {
            cache: HashMap::new(),
            tx,
            rx,
        }
    }

    /// The last known count; queues a (re)count when missing or stale.
    pub fn get(&mut self, p: &Path) -> Option<usize> {
        let now = Instant::now();
        match self.cache.get_mut(p) {
            Some((n, at)) => {
                if now.duration_since(*at) > COUNT_TTL {
                    *at = now;
                    let _ = self.tx.send(p.to_path_buf());
                }
                *n
            }
            None => {
                if self.cache.len() > COUNT_CACHE_LIMIT {
                    self.cache.clear();
                }
                self.cache.insert(p.to_path_buf(), (None, now));
                let _ = self.tx.send(p.to_path_buf());
                None
            }
        }
    }

    pub fn poll(&mut self) {
        while let Ok((p, n)) = self.rx.try_recv() {
            self.cache.insert(p, (n, Instant::now()));
        }
    }

    pub fn clear(&mut self) {
        self.cache.clear();
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DriveKind {
    #[default]
    Local,
    /// USB sticks and memory cards (USB hard drives count as local on Windows).
    Removable,
    Network,
    Disc,
}

impl DriveKind {
    pub fn label(self) -> &'static str {
        match self {
            DriveKind::Local => tr!("Local disk"),
            DriveKind::Removable => tr!("Removable drive"),
            DriveKind::Network => tr!("Network drive"),
            DriveKind::Disc => tr!("CD or DVD"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Drive {
    pub kind: DriveKind,
    /// The file system: "NTFS", "exFAT", "btrfs"; empty when not known.
    pub format: String,
    pub free: u64,
    pub total: u64,
    /// What leaves when this is ejected, itself first (see `eject::together`).
    /// Empty: it can't be.
    pub eject: Vec<PathBuf>,
}

impl Drive {
    /// How full it is, 0 to 1. None when the size is not known.
    pub fn used(&self) -> Option<f32> {
        (self.total > 0).then(|| (1.0 - self.free as f64 / self.total as f64).clamp(0.0, 1.0) as f32)
    }

    /// Little room left: shown in red.
    pub fn nearly_full(&self) -> bool {
        self.used().is_some_and(|u| u > 0.9)
    }
}

/// How long the numbers of a drive stay fresh.
pub const DRIVE_TTL: Duration = Duration::from_secs(10);

/// Kind and free space of drives, refreshed every few seconds off the UI
/// thread. Each drive is asked on its own, so a sleeping disk or a network
/// drive that takes a while to answer doesn't hold up the others.
pub struct Drives {
    info: HashMap<PathBuf, Option<Drive>>,
    /// When each drive was last asked.
    asked: HashMap<PathBuf, Instant>,
    /// Asked, and no answer yet.
    waiting: HashSet<PathBuf>,
    tx: Sender<(PathBuf, Option<Drive>)>,
    rx: Receiver<(PathBuf, Option<Drive>)>,
    ctx: egui::Context,
}

impl Drives {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = unbounded();
        Self {
            info: HashMap::new(),
            asked: HashMap::new(),
            waiting: HashSet::new(),
            tx,
            rx,
            ctx,
        }
    }

    /// Ask for fresh numbers for those of `roots` whose last ones are old.
    pub fn refresh(&mut self, roots: &[PathBuf]) {
        while let Ok((r, d)) = self.rx.try_recv() {
            self.waiting.remove(&r);
            self.info.insert(r, d);
        }
        for r in roots {
            if self.waiting.contains(r) || self.asked.get(r).is_some_and(|t| t.elapsed() < DRIVE_TTL) {
                continue;
            }
            self.asked.insert(r.clone(), Instant::now());
            let (tx, ctx, root) = (self.tx.clone(), self.ctx.clone(), r.clone());
            let started = std::thread::Builder::new().name("drive-info".into()).spawn(move || {
                let d = query(&root);
                let _ = tx.send((root, d));
                ctx.request_repaint();
            });
            if started.is_ok() {
                self.waiting.insert(r.clone());
            }
        }
    }

    /// Ask again at the next `refresh`, however fresh the numbers are.
    pub fn expire(&mut self) {
        self.asked.clear();
    }

    pub fn get(&self, root: &Path) -> Option<&Drive> {
        self.info.get(root)?.as_ref()
    }

    /// The drive has answered, even if only that it can't say.
    pub fn answered(&self, root: &Path) -> bool {
        self.info.contains_key(root)
    }

    /// The drive (volume root) that holds `p`.
    pub fn root_of(p: &Path) -> Option<PathBuf> {
        p.ancestors().last().map(Path::to_path_buf).filter(|r| !r.as_os_str().is_empty())
    }
}

#[cfg(windows)]
fn query(root: &Path) -> Option<Drive> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetVolumeInformationW};
    use windows::core::PCWSTR;
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut free, mut total) = (0u64, 0u64);
    unsafe {
        GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), Some(&mut total), None)
            .ok()?;
    }
    let mut name = [0u16; 261];
    let format = unsafe { GetVolumeInformationW(PCWSTR(wide.as_ptr()), None, None, None, None, Some(&mut name)) }
        .ok()
        .map(|_| {
            let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            String::from_utf16_lossy(&name[..n])
        })
        .unwrap_or_default();
    // DRIVE_REMOVABLE 2, REMOTE 4, CDROM 5
    let kind = match unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) } {
        2 => DriveKind::Removable,
        4 => DriveKind::Network,
        5 => DriveKind::Disc,
        _ => DriveKind::Local,
    };
    Some(Drive { kind, format, free, total, eject: crate::eject::together(root) })
}

#[cfg(target_os = "linux")]
fn query(root: &Path) -> Option<Drive> {
    let (free, total) = crate::linux::disk_space(root)?;
    let format = crate::linux::mounts().into_iter().find(|m| m.path == root).map(|m| m.fstype).unwrap_or_default();
    let kind = linux_kind(root, &format);
    Some(Drive { kind, format, free, total, eject: crate::eject::together(root) })
}

#[cfg(target_os = "linux")]
fn linux_kind(root: &Path, format: &str) -> DriveKind {
    if matches!(format, "cifs" | "smb3" | "nfs" | "nfs4" | "9p" | "fuse.sshfs" | "fuse.rclone" | "davfs" | "fuse.davfs2")
        || root.starts_with("/run/user")
    {
        DriveKind::Network
    } else if matches!(format, "iso9660" | "udf") {
        DriveKind::Disc
    } else if crate::linux::is_removable_mount(root) {
        DriveKind::Removable
    } else {
        DriveKind::Local
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn query(root: &Path) -> Option<Drive> {
    // No statvfs without libc; `df` is good enough for the Linux dev build.
    let out = std::process::Command::new("df")
        .args(["-kP"])
        .arg(root)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let cols: Vec<&str> = text.lines().nth(1)?.split_whitespace().collect();
    let total = cols.get(1)?.parse::<u64>().ok()? * 1024;
    let free = cols.get(3)?.parse::<u64>().ok()? * 1024;
    Some(Drive { free, total, ..Drive::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_full_a_drive_is() {
        let d = |free, total| Drive { free, total, ..Drive::default() };
        assert_eq!(d(25, 100).used(), Some(0.75));
        assert!(!d(25, 100).nearly_full());
        assert!(d(5, 100).nearly_full());
        // Unknown size, and a quota that reports more free than total.
        assert_eq!(d(0, 0).used(), None);
        assert!(!d(0, 0).nearly_full());
        assert_eq!(d(200, 100).used(), Some(0.0));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn kinds_on_linux() {
        for (root, format, kind) in [
            ("/", "btrfs", DriveKind::Local),
            ("/run/media/tom/CARD", "exfat", DriveKind::Removable),
            ("/run/media/tom/DISC", "iso9660", DriveKind::Disc),
            ("/mnt/nas", "nfs4", DriveKind::Network),
            ("/run/user/1000/gvfs/smb-share:server=nas,share=a", "", DriveKind::Network),
        ] {
            assert_eq!(linux_kind(Path::new(root), format), kind, "{root}");
        }
    }

    #[test]
    fn every_drive_answers_on_its_own() {
        let root = if cfg!(windows) { PathBuf::from("C:\\") } else { PathBuf::from("/") };
        let missing = std::env::temp_dir().join("circleback-no-such-drive");
        let mut d = Drives::new(egui::Context::default());
        let roots = [root.clone(), missing.clone()];
        for _ in 0..200 {
            d.refresh(&roots);
            if d.answered(&root) && d.answered(&missing) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(d.get(&root).is_some_and(|x| x.total > 0));
        assert!(d.answered(&missing));
        // Asking for one drive keeps what is known of the others.
        d.refresh(std::slice::from_ref(&missing));
        assert!(d.get(&root).is_some());
    }
}
