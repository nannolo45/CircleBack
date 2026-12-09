//! Small facts fetched in the background: how many items a folder holds
//! (shown next to folders in the columns) and drive labels / free space.

use std::collections::HashMap;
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

#[derive(Clone, Debug, Default)]
pub struct Drive {
    #[allow(dead_code)]
    pub label: String,
    pub free: u64,
    pub total: u64,
}

/// Drive labels and free space, refreshed every few seconds off the UI thread
/// (a sleeping disk or a network drive can take a while to answer).
pub struct Drives {
    info: HashMap<PathBuf, Drive>,
    asked: Option<Instant>,
    rx: Option<Receiver<HashMap<PathBuf, Drive>>>,
    ctx: egui::Context,
}

impl Drives {
    pub fn new(ctx: egui::Context) -> Self {
        Self {
            info: HashMap::new(),
            asked: None,
            rx: None,
            ctx,
        }
    }

    /// Ask for fresh numbers for `roots` if the last ones are older than 10 s.
    pub fn refresh(&mut self, roots: &[PathBuf]) {
        if let Some(rx) = &self.rx {
            if let Ok(m) = rx.try_recv() {
                self.info = m;
                self.rx = None;
            }
            return;
        }
        if self.asked.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) || roots.is_empty() {
            return;
        }
        self.asked = Some(Instant::now());
        let (tx, rx) = crossbeam_channel::bounded(1);
        let roots = roots.to_vec();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let m: HashMap<PathBuf, Drive> = roots
                .into_iter()
                .filter_map(|r| query(&r).map(|d| (r, d)))
                .collect();
            let _ = tx.send(m);
            ctx.request_repaint();
        });
        self.rx = Some(rx);
    }

    pub fn get(&self, root: &Path) -> Option<&Drive> {
        self.info.get(root)
    }

    /// The drive (volume root) that holds `p`.
    pub fn root_of(p: &Path) -> Option<PathBuf> {
        p.ancestors().last().map(Path::to_path_buf).filter(|r| !r.as_os_str().is_empty())
    }
}

#[cfg(windows)]
fn query(root: &Path) -> Option<Drive> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeInformationW};
    use windows::core::PCWSTR;
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut free, mut total) = (0u64, 0u64);
    unsafe {
        GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), Some(&mut total), None)
            .ok()?;
    }
    let mut name = [0u16; 261];
    let label = unsafe {
        GetVolumeInformationW(
            PCWSTR(wide.as_ptr()),
            Some(&mut name),
            None,
            None,
            None,
            None,
        )
    }
    .ok()
    .map(|_| {
        let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        String::from_utf16_lossy(&name[..n])
    })
    .unwrap_or_default();
    Some(Drive { label, free, total })
}

#[cfg(target_os = "linux")]
fn query(root: &Path) -> Option<Drive> {
    let (free, total) = crate::linux::disk_space(root)?;
    let label = if root == Path::new("/") {
        crate::linux::os_name()
    } else {
        String::new()
    };
    Some(Drive { label, free, total })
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
    Some(Drive {
        label: String::new(),
        free,
        total,
    })
}
