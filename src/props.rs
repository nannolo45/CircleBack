//! The Properties dialog for platforms without a native one (Linux): what
//! an item is, its size (folders are counted in the background), dates,
//! owner and permissions, which can be changed here.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

/// A folder's total, counted on a worker thread.
#[derive(Default)]
pub struct Tally {
    pub bytes: AtomicU64,
    pub files: AtomicU64,
    pub folders: AtomicU64,
    pub done: AtomicBool,
    pub stop: AtomicBool,
}

pub struct Props {
    pub path: PathBuf,
    pub name: String,
    pub kind: String,
    pub is_dir: bool,
    pub link_target: Option<PathBuf>,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub owner: String,
    pub group: String,
    /// The permission bits (0o777), if the platform has them.
    pub mode: Option<u32>,
    /// Whether the user may change the mode (owns the item).
    pub can_chmod: bool,
    pub free: Option<(u64, u64)>,
    pub tally: Option<Arc<Tally>>,
    pub error: Option<String>,
}

impl Drop for Props {
    fn drop(&mut self) {
        if let Some(t) = &self.tally {
            t.stop.store(true, Ordering::Relaxed);
        }
    }
}

impl Props {
    pub fn load(path: &Path, ctx: &egui::Context) -> Props {
        let lmeta = std::fs::symlink_metadata(path).ok();
        let meta = std::fs::metadata(path).ok().or_else(|| lmeta.clone());
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let link_target = lmeta
            .as_ref()
            .filter(|m| m.file_type().is_symlink())
            .and_then(|_| std::fs::read_link(path).ok());
        let name = crate::fs::display_name(path);
        let kind = kind_of(path, is_dir);
        let (owner, group, mode, can_chmod) = ownership(meta.as_ref());
        let tally = is_dir.then(|| {
            let t = Arc::new(Tally::default());
            let (t2, root, ctx) = (t.clone(), path.to_path_buf(), ctx.clone());
            let _ = std::thread::Builder::new().name("props-size".into()).spawn(move || {
                count(&root, &t2, &ctx);
                t2.done.store(true, Ordering::Relaxed);
                ctx.request_repaint();
            });
            t
        });
        Props {
            path: path.to_path_buf(),
            name,
            kind,
            is_dir,
            link_target,
            size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
            modified: meta.as_ref().and_then(|m| m.modified().ok()),
            accessed: meta.as_ref().and_then(|m| m.accessed().ok()),
            created: meta.as_ref().and_then(|m| m.created().ok()),
            owner,
            group,
            mode,
            can_chmod,
            free: free_space(path),
            tally,
            error: meta.is_none().then(|| tr!("This item can't be read.").to_owned()),
        }
    }

    /// Set the permission bits; returns the error to show, if any.
    pub fn set_mode(&mut self, mode: u32) -> Result<(), String> {
        set_mode(&self.path, mode)?;
        self.mode = Some(mode);
        Ok(())
    }
}

fn count(root: &Path, t: &Tally, ctx: &egui::Context) {
    let mut stack = vec![root.to_path_buf()];
    let mut last = std::time::Instant::now();
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            if t.stop.load(Ordering::Relaxed) {
                return;
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                t.folders.fetch_add(1, Ordering::Relaxed);
                stack.push(e.path());
            } else {
                t.files.fetch_add(1, Ordering::Relaxed);
                if let Ok(m) = e.metadata() {
                    t.bytes.fetch_add(m.len(), Ordering::Relaxed);
                }
            }
        }
        if last.elapsed().as_millis() > 150 {
            last = std::time::Instant::now();
            ctx.request_repaint();
        }
    }
}

fn kind_of(path: &Path, is_dir: bool) -> String {
    #[cfg(target_os = "linux")]
    {
        let mime = crate::linux::mime_of(path, is_dir);
        return match crate::linux::mime_comment(&mime) {
            Some(c) => format!("{c} ({mime})"),
            None => mime,
        };
    }
    #[allow(unreachable_code)]
    if is_dir {
        tr!("Folder").to_owned()
    } else {
        match path.extension() {
            Some(e) => trf!("{} file", e.to_string_lossy().to_uppercase()),
            None => tr!("File").to_owned(),
        }
    }
}

fn free_space(path: &Path) -> Option<(u64, u64)> {
    #[cfg(target_os = "linux")]
    {
        let dir = if path.is_dir() { path } else { path.parent()? };
        return crate::linux::disk_space(dir);
    }
    #[allow(unreachable_code)]
    {
        let _ = path;
        None
    }
}

#[cfg(unix)]
fn ownership(meta: Option<&std::fs::Metadata>) -> (String, String, Option<u32>, bool) {
    use std::os::unix::fs::MetadataExt;
    let Some(m) = meta else { return (String::new(), String::new(), None, false) };
    let me = unsafe { libc::geteuid() };
    (
        name_for("/etc/passwd", m.uid()),
        name_for("/etc/group", m.gid()),
        Some(m.mode() & 0o7777),
        me == 0 || me == m.uid(),
    )
}

#[cfg(not(unix))]
fn ownership(_meta: Option<&std::fs::Metadata>) -> (String, String, Option<u32>, bool) {
    (String::new(), String::new(), None, false)
}

/// The name for a numeric id in /etc/passwd or /etc/group, else the number.
#[cfg(unix)]
fn name_for(file: &str, id: u32) -> String {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|t| {
            t.lines().find_map(|l| {
                let mut f = l.split(':');
                let name = f.next()?;
                let _ = f.next();
                (f.next()?.parse::<u32>().ok()? == id).then(|| name.to_owned())
            })
        })
        .unwrap_or_else(|| id.to_string())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), String> {
    Err(tr!("not available on this platform").into())
}

/// "rwxr-xr-x" for 0o755.
pub fn mode_string(mode: u32) -> String {
    let mut s = String::new();
    for shift in [6, 3, 0] {
        let b = (mode >> shift) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        s.push(if b & 1 != 0 { 'x' } else { '-' });
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_read_well() {
        assert_eq!(mode_string(0o755), "rwxr-xr-x");
        assert_eq!(mode_string(0o640), "rw-r-----");
    }

    #[cfg(unix)]
    #[test]
    fn folder_total_is_counted() {
        let d = std::env::temp_dir().join(format!("cb-props-{}", std::process::id()));
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("a.txt"), b"hello").unwrap();
        std::fs::write(d.join("sub/b.txt"), b"world!").unwrap();
        let ctx = egui::Context::default();
        let p = Props::load(&d, &ctx);
        let t = p.tally.clone().unwrap();
        for _ in 0..200 {
            if t.done.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(t.bytes.load(Ordering::Relaxed), 11);
        assert_eq!(t.files.load(Ordering::Relaxed), 2);
        assert_eq!(t.folders.load(Ordering::Relaxed), 1);
        assert!(p.mode.is_some());
        std::fs::remove_dir_all(&d).unwrap();
    }
}

/// What kind of program a file is, if it can be run.
#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Runnable {
    /// A compiled program or an AppImage.
    Binary,
    /// A text file with a #! line.
    Script,
}

/// Whether double-click or Enter should run `path` instead of opening it:
/// it must be executable and start like a program (ELF or #!).
#[cfg(unix)]
pub fn runnable(path: &Path) -> Option<Runnable> {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    let m = std::fs::metadata(path).ok()?;
    if !m.is_file() || m.permissions().mode() & 0o111 == 0 {
        return None;
    }
    let mut head = [0u8; 4];
    let n = std::fs::File::open(path).ok()?.read(&mut head).ok()?;
    if n >= 4 && head == *b"\x7fELF" {
        Some(Runnable::Binary)
    } else if n >= 2 && head[..2] == *b"#!" {
        Some(Runnable::Script)
    } else {
        None
    }
}

/// Start a program in its own folder, detached from CircleBack.
#[cfg(unix)]
pub fn run(path: &Path) -> Result<(), String> {
    let mut cmd = std::process::Command::new(path);
    if let Some(dir) = path.parent() {
        cmd.current_dir(dir);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(all(test, unix))]
mod run_tests {
    use super::*;

    #[test]
    fn programs_are_told_from_documents() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("cb-run-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let script = d.join("go.sh");
        std::fs::write(&script, "#!/bin/sh\ntrue\n").unwrap();
        let doc = d.join("notes.txt");
        std::fs::write(&doc, "hello").unwrap();
        assert_eq!(runnable(&script), None, "not executable yet");
        for p in [&script, &doc] {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(runnable(&script), Some(Runnable::Script));
        assert_eq!(runnable(&doc), None, "executable text without #! stays a document");
        assert_eq!(runnable(Path::new("/bin/sh")), Some(Runnable::Binary));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
