//! Sending things to the Recycle Bin (the Trash on Linux), with an answer for
//! each of them. Where the Recycle Bin can't take something, it stays where it
//! is: Windows would otherwise delete it for good without a word.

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
                _ if s.no_bin && there => Some(Err(no_bin())),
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

    /// Only on the build machines: it changes the settings of the Recycle Bin.
    #[test]
    #[ignore]
    fn probe() {
        let d = dir("probe");
        let unc = PathBuf::from(format!(r"\\localhost\{}", d.display().to_string().replacen(':', "$", 1)));
        println!("unc {} {:?}", unc.display(), fs::read_dir(&unc).map(|_| ()));
        for crate_way in [true, false] {
            let go = |p: &PathBuf| if crate_way { format!("{:?}", trash::delete(p)) } else { format!("{:?}", recycle(std::slice::from_ref(p))) };
            let t = if crate_way { "crate" } else { "ours" };
            let say = |what: &str, p: &PathBuf, r: String| {
                println!("{t} {what}: {r} there={} bin={}", p.exists(), in_bin(p));
            };
            let p = d.join(format!("{t}-plain.txt"));
            fs::write(&p, "x").unwrap();
            let r = go(&p);
            say("plain", &p, r);
            let p = unc.join(format!("{t}-unc.txt"));
            fs::write(&p, "x").unwrap();
            let r = go(&p);
            say("unc", &p, r);
            let p = unc.join(format!("{t}-uncdir"));
            fs::create_dir(&p).unwrap();
            fs::write(p.join("in.txt"), "x").unwrap();
            let r = go(&p);
            say("uncdir", &p, r);
            // Held open without sharing: refused.
            let p = d.join(format!("{t}-held.txt"));
            use std::os::windows::fs::OpenOptionsExt;
            let f = fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(&p).unwrap();
            let r = go(&p);
            say("held", &p, r);
            drop(f);
            let p = d.join(format!("{t}-readonly.txt"));
            fs::write(&p, "x").unwrap();
            let mut perm = fs::metadata(&p).unwrap().permissions();
            perm.set_readonly(true);
            fs::set_permissions(&p, perm).unwrap();
            let r = go(&p);
            say("readonly", &p, r);
            // A mixed batch.
            let ps: Vec<PathBuf> = (0..3).map(|k| if k == 1 { unc.join(format!("{t}-m1")) } else { d.join(format!("{t}-m{k}")) }).collect();
            ps.iter().for_each(|p| fs::write(p, "x").unwrap());
            let r = if crate_way { format!("{:?}", trash::delete_all(&ps)) } else { format!("{:?}", recycle(&ps)) };
            println!("{t} mixed: {r} {:?}", ps.iter().map(|p| (p.exists(), in_bin(p))).collect::<Vec<_>>());
        }
        // A small Recycle Bin, then none.
        let ps = |s: &str| {
            let o = std::process::Command::new("powershell").args(["-NoProfile", "-Command", s]).output().unwrap();
            println!("ps {} {}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        };
        for (what, set) in [("toobig", "MaxCapacity -Value 10; Set-ItemProperty $k NukeOnDelete 0"), ("off", "NukeOnDelete -Value 1")] {
            ps(&format!(
                "$g=(Get-Volume -DriveLetter C).UniqueId -replace '.*(\\{{.*\\}}).*','$1'; $k=\"HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\BitBucket\\Volume\\$g\"; New-Item $k -Force | Out-Null; Set-ItemProperty $k {set}; Get-ItemProperty $k | Out-String"
            ));
            for t in ["crate", "ours"] {
                let p = d.join(format!("{t}-{what}.bin"));
                fs::write(&p, vec![1u8; 60 << 20]).unwrap();
                // A process of its own reads the settings afresh.
                let o = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["recycle::tests::one", "--exact", "--ignored", "--nocapture"])
                    .env("CB_RECYCLE", &p)
                    .env("CB_RECYCLE_WAY", t)
                    .output()
                    .unwrap();
                println!("{t} {what}: there={} bin={} {}", p.exists(), in_bin(&p), String::from_utf8_lossy(&o.stdout));
            }
        }
    }

    #[test]
    #[ignore]
    fn one() {
        let p = PathBuf::from(std::env::var_os("CB_RECYCLE").unwrap());
        if std::env::var("CB_RECYCLE_WAY").unwrap() == "crate" {
            println!("{:?}", trash::delete(&p));
        } else {
            println!("{:?}", recycle(&[p]));
        }
    }
}
