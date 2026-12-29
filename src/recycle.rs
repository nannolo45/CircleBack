//! Sending things to the Recycle Bin (the Trash on Linux), with an answer for
//! each of them. Where the Recycle Bin can't take something, it stays where it
//! is: Windows would otherwise delete it for good without a word, and with it
//! others in the same operation. For a file larger than the whole Recycle Bin,
//! Windows puts up its own question.

use std::io;
use std::path::{Path, PathBuf};

/// Why something can't go to the Recycle Bin although nothing else is wrong
/// with it: the drive has none, it is turned off, or the file is too large.
#[derive(Debug)]
struct NoBin;

impl std::fmt::Display for NoBin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr!("the Recycle Bin can't take it"))
    }
}

impl std::error::Error for NoBin {}

#[cfg(windows)]
fn no_bin() -> io::Error {
    io::Error::other(NoBin)
}

/// Whether deleting for good is the only way left. On Windows it says so; on
/// Linux everything but a refusal means that the drive has no usable Trash.
pub fn can_only_delete(e: &io::Error) -> bool {
    if cfg!(windows) {
        e.get_ref().is_some_and(|e| e.is::<NoBin>())
    } else {
        !matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy | io::ErrorKind::NotFound)
    }
}

pub fn one(p: &Path) -> io::Result<()> {
    recycle(&[p.to_path_buf()]).pop().unwrap_or(Ok(()))
}

/// The drive `p` is on, and whether that is a network drive.
#[cfg(windows)]
fn drive_of(p: &Path) -> (String, bool) {
    use std::path::{Component, Prefix};
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    const REMOTE: u32 = 4;
    let Some(Component::Prefix(x)) = p.components().next() else { return (String::new(), false) };
    let name = x.as_os_str().to_string_lossy().to_lowercase();
    let remote = match x.kind() {
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
        Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
            let root = windows::core::HSTRING::from(format!("{}:\\", d as char));
            unsafe { GetDriveTypeW(&root) == REMOTE }
        }
        _ => false,
    };
    (name, remote)
}

#[cfg(not(windows))]
fn drive_of(p: &Path) -> (String, bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (p.symlink_metadata().map_or(String::new(), |m| m.dev().to_string()), false)
    }
    #[cfg(not(unix))]
    (p.display().to_string(), false)
}

/// Splits a long list into parts, drive by drive, so that a drive without a
/// Recycle Bin is noticed at its first part and not at its last file.
pub struct Parts {
    drives: Vec<Drive>,
}

struct Drive {
    name: String,
    remote: bool,
    /// Something on it was tried.
    tried: bool,
    /// In reverse, to take from the end.
    left: Vec<PathBuf>,
}

const PART: usize = 32;

impl Parts {
    pub fn new(paths: Vec<PathBuf>) -> Self {
        Self::by(paths, drive_of)
    }

    fn by(paths: Vec<PathBuf>, drive_of: impl Fn(&Path) -> (String, bool)) -> Self {
        let mut drives: Vec<Drive> = Vec::new();
        for p in paths.into_iter().rev() {
            let (name, remote) = drive_of(&p);
            match drives.iter_mut().find(|d| d.name == name) {
                Some(d) => d.left.push(p),
                None => drives.push(Drive { name, remote, tried: false, left: vec![p] }),
            }
        }
        // Network drives last in the list: they are taken first, and are quick
        // to say no.
        drives.sort_by_key(|d| d.remote);
        Parts { drives }
    }

    /// What to try next. Of a network drive, one item to begin with.
    pub fn next(&mut self) -> Option<Vec<PathBuf>> {
        while self.drives.last().is_some_and(|d| d.left.is_empty()) {
            self.drives.pop();
        }
        let d = self.drives.last_mut()?;
        let n = if d.remote && !d.tried { 1 } else { PART };
        d.tried = true;
        let rest = d.left.len().saturating_sub(n);
        let mut part = d.left.split_off(rest);
        part.reverse();
        Some(part)
    }

    /// The Recycle Bin took none of the last part, which had `n` items. If that
    /// settles it for the drive, returns the rest of what is on it.
    pub fn none_taken(&mut self, n: usize) -> Vec<PathBuf> {
        match self.drives.last_mut() {
            // One file alone may have a reason of its own.
            Some(d) if d.remote || n >= PART => {
                let mut left = std::mem::take(&mut d.left);
                left.reverse();
                left
            }
            _ => Vec::new(),
        }
    }
}

/// One answer for each of `paths`, in their order.
#[cfg(not(windows))]
pub fn recycle(paths: &[PathBuf]) -> Vec<io::Result<()>> {
    if trash::delete_all(paths).is_ok() {
        return paths.iter().map(|_| Ok(())).collect();
    }
    // One can sink the whole batch, with some of it done.
    paths
        .iter()
        .map(|p| match trash::delete(p) {
            Err(_) if p.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) => Ok(()),
            r => r.map_err(crate::elevate::trash_error),
        })
        .collect()
}

#[cfg(windows)]
pub use imp::recycle;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};
    use std::rc::Rc;
    use windows::Win32::Foundation::E_ABORT;
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::UI::Shell::*;
    use windows::core::{HRESULT, PCWSTR, Ref, Result as Win, implement};

    /// What Windows said about one item.
    #[derive(Default)]
    struct Said {
        /// It was about to be deleted for good, and was kept from it.
        no_bin: bool,
        /// The result, and whether it is in the Recycle Bin now.
        done: Option<(HRESULT, bool)>,
    }

    #[implement(IFileOperationProgressSink)]
    struct Sink(Rc<RefCell<Said>>);

    #[allow(non_snake_case)]
    impl IFileOperationProgressSink_Impl for Sink_Impl {
        fn PreDeleteItem(&self, flags: u32, _item: Ref<'_, IShellItem>) -> Win<()> {
            if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
                self.0.borrow_mut().no_bin = true;
                return Err(E_ABORT.into());
            }
            Ok(())
        }
        fn PostDeleteItem(&self, _: u32, _: Ref<'_, IShellItem>, result: HRESULT, new: Ref<'_, IShellItem>) -> Win<()> {
            self.0.borrow_mut().done = Some((result, new.is_some()));
            Ok(())
        }
        fn StartOperations(&self) -> Win<()> {
            Ok(())
        }
        fn FinishOperations(&self, _: HRESULT) -> Win<()> {
            Ok(())
        }
        fn PreRenameItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> Win<()> {
            Ok(())
        }
        fn PostRenameItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<'_, IShellItem>) -> Win<()> {
            Ok(())
        }
        fn PreMoveItem(&self, _: u32, _: Ref<'_, IShellItem>, _: Ref<'_, IShellItem>, _: &PCWSTR) -> Win<()> {
            Ok(())
        }
        fn PostMoveItem(&self, _: u32, _: Ref<'_, IShellItem>, _: Ref<'_, IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<'_, IShellItem>) -> Win<()> {
            Ok(())
        }
        fn PreCopyItem(&self, _: u32, _: Ref<'_, IShellItem>, _: Ref<'_, IShellItem>, _: &PCWSTR) -> Win<()> {
            Ok(())
        }
        fn PostCopyItem(&self, _: u32, _: Ref<'_, IShellItem>, _: Ref<'_, IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<'_, IShellItem>) -> Win<()> {
            Ok(())
        }
        fn PreNewItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> Win<()> {
            Ok(())
        }
        fn PostNewItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<'_, IShellItem>) -> Win<()> {
            Ok(())
        }
        fn UpdateProgress(&self, _: u32, _: u32) -> Win<()> {
            Ok(())
        }
        fn ResetTimer(&self) -> Win<()> {
            Ok(())
        }
        fn PauseTimer(&self) -> Win<()> {
            Ok(())
        }
        fn ResumeTimer(&self) -> Win<()> {
            Ok(())
        }
    }

    /// The path as the shell takes it: absolute, without `\\?\`.
    fn shell_name(p: &Path) -> io::Result<Vec<u16>> {
        let name = p.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let full = std::path::absolute(p.parent().ok_or(io::ErrorKind::InvalidInput)?)?.join(name);
        let mut out = OsString::new();
        let mut parts = full.components();
        match parts.next() {
            Some(Component::Prefix(x)) => match x.kind() {
                Prefix::VerbatimDisk(d) => out.push(format!("{}:", d as char)),
                Prefix::VerbatimUNC(host, share) => {
                    out.push(r"\\");
                    out.push(host);
                    out.push(r"\");
                    out.push(share);
                }
                _ => out.push(x.as_os_str()),
            },
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
        for c in parts.filter(|c| !matches!(c, Component::RootDir)) {
            out.push(r"\");
            out.push(c.as_os_str());
        }
        Ok(out.encode_wide().chain([0]).collect())
    }

    fn os_error(e: windows::core::Error) -> io::Error {
        crate::elevate::trash_error(trash::Error::Os { code: e.code().0, description: e.message() })
    }

    /// None: Windows said nothing about it (the operation ended before).
    fn batch(paths: &[PathBuf]) -> Win<Vec<Option<io::Result<()>>>> {
        let mut out: Vec<Option<io::Result<()>>> = Vec::new();
        let mut said = Vec::new();
        unsafe {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            op.SetOperationFlags(FOF_NO_UI | FOF_ALLOWUNDO | FOF_WANTNUKEWARNING | FOFX_RECYCLEONDELETE)?;
            for p in paths {
                let s = Rc::new(RefCell::new(Said::default()));
                let add = || -> io::Result<()> {
                    // What is gone, or can't be reached, is told apart from what is refused.
                    p.symlink_metadata()?;
                    let name = shell_name(p)?;
                    let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None).map_err(os_error)?;
                    let sink: IFileOperationProgressSink = Sink(s.clone()).into();
                    op.DeleteItem(&item, &sink).map_err(os_error)
                };
                out.push(add().err().map(Err));
                said.push(s);
            }
            if out.iter().any(Option::is_none) {
                // Each item has its own answer.
                let _ = op.PerformOperations();
            }
        }
        for ((o, s), p) in out.iter_mut().zip(said).zip(paths).filter(|((o, _), _)| o.is_none()) {
            let s = s.borrow();
            let there = p.symlink_metadata().is_ok();
            *o = match s.done {
                // One that can't be recycled makes Windows say so of others in the
                // same operation: only believe it of an item on its own.
                _ if s.no_bin && there => (paths.len() == 1).then(|| Err(no_bin())),
                Some((r, _)) if r.is_err() && there => Some(Err(os_error(r.into()))),
                Some((r, _)) if r.is_ok() && !there => Some(Ok(())),
                _ => None,
            };
        }
        Ok(out)
    }

    pub fn recycle(paths: &[PathBuf]) -> Vec<io::Result<()>> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let first = batch(paths).unwrap_or_else(|_| paths.iter().map(|_| None).collect());
        first
            .into_iter()
            .zip(paths)
            .map(|(r, p)| match r {
                Some(r) => r,
                None if p.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) => Ok(()),
                None => match batch(std::slice::from_ref(p)).map(|mut v| v.pop().flatten()) {
                    Ok(Some(r)) => r,
                    Ok(None) => Err(io::Error::other(tr!("Windows gave no reason"))),
                    Err(e) => Err(os_error(e)),
                },
            })
            .collect()
    }
}

#[cfg(test)]
mod part_tests {
    use super::*;

    fn list(names: impl IntoIterator<Item = String>) -> Vec<PathBuf> {
        names.into_iter().map(PathBuf::from).collect()
    }

    fn parts(paths: Vec<PathBuf>) -> Parts {
        Parts::by(paths, |p| {
            let d = p.to_string_lossy()[..1].to_owned();
            let remote = d == "z";
            (d, remote)
        })
    }

    #[test]
    fn a_network_drive_says_no_after_one_file() {
        let mut p = parts(list((0..100).map(|k| format!("{}{k}", if k % 2 == 0 { "c" } else { "z" }))));
        assert_eq!(p.next().unwrap(), list(["z1".into()]));
        assert_eq!(p.none_taken(1), list((3..100).step_by(2).map(|k| format!("z{k}"))));
        // The other drive goes on as usual.
        assert_eq!(p.next().unwrap(), list((0..64).step_by(2).map(|k| format!("c{k}"))));
        assert_eq!(p.next().unwrap().len(), 18);
        assert!(p.next().is_none());
    }

    #[test]
    fn a_network_drive_with_a_bin_goes_on() {
        let mut p = parts(list((0..40).map(|k| format!("z{k}"))));
        assert_eq!([p.next().unwrap().len(), p.next().unwrap().len(), p.next().unwrap().len()], [1, 32, 7]);
        assert!(p.next().is_none());
    }

    #[test]
    fn another_drive_is_given_up_after_a_whole_part() {
        let mut p = parts(list((0..90).map(|k| format!("c{k}"))));
        assert_eq!(p.next().unwrap().len(), 32);
        assert_eq!(p.none_taken(32).len(), 58);
        assert!(p.next().is_none());
        // One file says nothing about the others.
        let mut p = parts(list(["c1".into()]));
        p.next();
        assert!(p.none_taken(1).is_empty());
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::fs;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap().join(format!("cb-recycle-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn in_bin(p: &Path) -> bool {
        trash::os_limited::list().unwrap().iter().any(|i| i.name == p.file_name().unwrap())
    }

    fn answers(paths: &[PathBuf]) -> Vec<&'static str> {
        recycle(paths)
            .into_iter()
            .map(|r| match r {
                Ok(()) => "ok",
                Err(e) if can_only_delete(&e) => "no bin",
                Err(e) if e.raw_os_error() == Some(32) => "in use",
                Err(_) => "error",
            })
            .collect()
    }

    /// Through the network name of the drive, as there is no Recycle Bin then.
    /// Skipped where the user may not use it.
    #[test]
    fn nothing_is_deleted_for_good() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = dir("mixed");
        let far = PathBuf::from(format!(r"\\localhost\{}", d.display().to_string().replacen(':', "$", 1)));
        let write = |p: PathBuf| {
            fs::write(&p, "x").unwrap();
            p
        };
        let tag = std::process::id();
        let a = write(d.join(format!("cb-a-{tag}.txt")));
        let b = write(d.join(format!("cb-b-{tag}.txt")));
        let held = d.join("held.txt");
        let _open = fs::OpenOptions::new().write(true).create_new(true).share_mode(0).open(&held).unwrap();
        if fs::read_dir(&far).is_ok() {
            let (f, sub) = (write(d.join("far.txt")), d.join("sub"));
            fs::create_dir(&sub).unwrap();
            write(sub.join("in.txt"));
            let list = [a.clone(), far.join("far.txt"), held.clone(), far.join("sub"), b.clone()];
            assert_eq!(answers(&list), ["ok", "no bin", "in use", "no bin", "ok"]);
            assert!(f.exists() && sub.join("in.txt").exists());
        } else {
            assert_eq!(answers(&[a.clone(), held.clone(), b.clone()]), ["ok", "in use", "ok"]);
        }
        assert!(held.exists() && !a.exists() && !b.exists());
        assert!(in_bin(&a) && in_bin(&b));
        drop(_open);
        let _ = fs::remove_dir_all(&d);
    }

    /// What keeps a folder from going.
    #[test]
    #[ignore]
    fn probe_open_inside() {
        use notify::Watcher;
        let base = dir("inside");
        let make = |n: &str| {
            let p = base.join(n);
            fs::create_dir_all(p.join("sub/deep")).unwrap();
            fs::write(p.join("sub/a.txt"), "x").unwrap();
            p
        };
        for how in ["free", "watch itself", "watch parent", "watch sub", "watch deep", "file open", "cwd"] {
            let p = make(&format!("r-{how}"));
            let q = make(&format!("n-{how}"));
            let mut w = notify::recommended_watcher(|_| {}).unwrap();
            let mut open = Vec::new();
            let mut kids = Vec::new();
            for d in [&p, &q] {
                let t = match how {
                    "watch itself" => Some(d.clone()),
                    "watch parent" => Some(base.clone()),
                    "watch sub" => Some(d.join("sub")),
                    "watch deep" => Some(d.join("sub/deep")),
                    _ => None,
                };
                if let Some(t) = t {
                    let _ = w.watch(&t, notify::RecursiveMode::NonRecursive);
                }
                if how == "file open" {
                    open.push(fs::File::open(d.join("sub/a.txt")).unwrap());
                }
                if how == "cwd" {
                    kids.push(std::process::Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).current_dir(d.join("sub")).spawn().unwrap());
                }
            }
            let r = recycle(std::slice::from_ref(&p));
            let n = fs::rename(&q, base.join(format!("moved-{how}")));
            println!("{how}: recycle {r:?} there={} bin={}; rename {n:?}", p.exists(), in_bin(&p));
            drop(w);
            for mut k in kids {
                let _ = k.kill();
            }
        }
    }
}
