//! Doing a file operation as administrator when Windows refuses it, the way
//! File Explorer does in Program Files and other protected folders.
//!
//! The app itself never runs elevated. When a copy, move, rename or delete
//! fails with "Access is denied", the file-operation thread starts a second
//! CircleBack with the "runas" verb (Windows shows its UAC prompt), and
//! hands it the refused steps one at a time over a private named pipe. The
//! helper has no window, does only these few plain steps (and reads a disk's
//! health, see `health`, and a drive's file table, see `mft`), and exits when
//! the job is over (when the pipe closes). One prompt covers a whole job.
//!
//! Before asking, a refused file is checked for a program holding it open
//! (Windows Restart Manager, as Explorer's "file in use" dialog does):
//! administrator rights don't help then, so the user is told which program
//! to close instead.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

/// One step for the elevated helper.
#[derive(Clone, Copy, Debug)]
pub enum Cmd<'a> {
    /// Copy one file to a name that doesn't exist yet, keeping its date.
    Copy(&'a Path, &'a Path),
    MakeDir(&'a Path),
    /// Create an empty file (fails if the name exists).
    MakeFile(&'a Path),
    Rename(&'a Path, &'a Path),
    /// Delete a file or a whole folder.
    Remove(&'a Path),
    /// Send to the Recycle Bin.
    Trash(&'a Path),
    /// Delete when Windows next starts (a set-aside exe that is still running).
    DeleteAtReboot(&'a Path),
}

impl Cmd<'_> {
    fn encode(&self) -> io::Result<String> {
        let (verb, a, b) = match *self {
            Cmd::Copy(a, b) => ("copy", a, Some(b)),
            Cmd::MakeDir(a) => ("mkdir", a, None),
            Cmd::MakeFile(a) => ("touch", a, None),
            Cmd::Rename(a, b) => ("rename", a, Some(b)),
            Cmd::Remove(a) => ("remove", a, None),
            Cmd::Trash(a) => ("trash", a, None),
            Cmd::DeleteAtReboot(a) => ("reboot-delete", a, None),
        };
        let text = |p: &Path| {
            p.to_str()
                .filter(|s| !s.contains(['\t', '\n', '\r']))
                .map(str::to_owned)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, tr!("this name can't be passed to the administrator helper")))
        };
        let mut line = format!("{verb}\t{}", text(a)?);
        if let Some(b) = b {
            line.push('\t');
            line.push_str(&text(b)?);
        }
        Ok(line)
    }
}

/// Whether administrator rights might get past this error.
pub fn is_denied(e: &io::Error) -> bool {
    if cfg!(windows) {
        // ERROR_ACCESS_DENIED, ERROR_ELEVATION_REQUIRED, ERROR_PRIVILEGE_NOT_HELD
        matches!(e.raw_os_error(), Some(5 | 740 | 1314))
    } else {
        cfg!(test) && e.kind() == io::ErrorKind::PermissionDenied
    }
}

/// Whether the user said No at the UAC prompt.
pub fn is_declined(e: &io::Error) -> bool {
    e.raw_os_error() == Some(1223) // ERROR_CANCELLED
}

/// A Recycle Bin error as an `io::Error`, keeping the Windows error code
/// when there is one, so that "access denied" and "in use" can be told apart.
pub fn trash_error(e: trash::Error) -> io::Error {
    #[cfg(windows)]
    if let trash::Error::Os { code, .. } = &e {
        let c = *code as u32;
        let win32 = match c {
            // COPYENGINE_E_REQUIRES_ELEVATION, _ACCESS_DENIED_SRC, _ACCESS_DENIED_DEST
            0x8027_0002 | 0x8027_0021 | 0x8027_0022 => Some(5),
            // COPYENGINE_E_SHARING_VIOLATION_SRC, _DEST
            0x8027_0027 | 0x8027_0028 => Some(32),
            c if c & 0xFFFF_0000 == 0x8007_0000 => Some((c & 0xFFFF) as i32),
            _ => None,
        };
        if let Some(w) = win32 {
            return io::Error::from_raw_os_error(w);
        }
    }
    io::Error::other(e.to_string())
}

/// The running elevated helper, for one job.
pub struct Helper {
    reader: BufReader<Box<dyn Read + Send>>,
    writer: Box<dyn Write + Send>,
    _keep: Box<dyn Send>,
}

impl Helper {
    /// Show the UAC prompt and start the helper. `Err` with
    /// [`is_declined`] when the user said No.
    pub fn start() -> io::Result<Helper> {
        imp::start()
    }

    /// A helper serving on a thread of this process, for tests.
    #[cfg(all(test, unix))]
    pub fn in_process() -> Helper {
        let (a, b) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let b2 = b.try_clone().expect("clone");
        std::thread::spawn(move || serve(b, b2));
        let a2 = a.try_clone().expect("clone");
        Helper {
            reader: BufReader::new(Box::new(a)),
            writer: Box::new(a2),
            _keep: Box::new(()),
        }
    }

    /// Run one step as administrator.
    pub fn call(&mut self, cmd: Cmd) -> io::Result<()> {
        self.ask(&cmd.encode()?).map(drop)
    }

    /// Read the health of the disk with this number.
    pub fn disk_health(&mut self, number: u32) -> io::Result<crate::health::Disk> {
        let answer = self.ask(&format!("disk-health\t{number}"))?;
        serde_json::from_str(&answer).map_err(io::Error::other)
    }

    /// Read how big all folders of a drive are from its file table.
    pub fn usage(&mut self, drive: char, progress: &crate::usage::Progress) -> io::Result<crate::usage::Tree> {
        use std::sync::atomic::Ordering::Relaxed;
        writeln!(self.writer, "usage\t{drive}")?;
        self.writer.flush()?;
        loop {
            if progress.stopped() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let answer = self.answer()?;
            let mut n = answer.split('\t').map(|n| n.parse::<u64>().unwrap_or(0));
            match (n.next(), n.next()) {
                (Some(done), Some(all)) => {
                    progress.table.0.store(done, Relaxed);
                    progress.table.1.store(all, Relaxed);
                }
                // The tree follows, this long.
                (Some(len), None) => {
                    let mut tree = Vec::new();
                    Read::by_ref(&mut self.reader).take(len).read_to_end(&mut tree)?;
                    return crate::usage::Tree::read(&tree[..]);
                }
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
    }

    /// Send a line, and get what comes after "ok" in the answer.
    fn ask(&mut self, line: &str) -> io::Result<String> {
        self.writer.write_all(line.as_bytes())?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()?;
        self.answer()
    }

    fn answer(&mut self) -> io::Result<String> {
        let mut reply = String::new();
        if self.reader.read_line(&mut reply)? == 0 {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, tr!("the administrator helper stopped")));
        }
        let reply = reply.trim_end_matches(['\r', '\n']);
        if let Some(answer) = reply.strip_prefix("ok") {
            return Ok(answer.trim_start_matches('\t').to_owned());
        }
        let mut parts = reply.splitn(3, '\t');
        let _ = parts.next();
        let code = parts.next().and_then(|c| c.parse::<i32>().ok());
        let msg = parts.next().unwrap_or("failed").to_owned();
        Err(match code {
            Some(c) if c >= 0 => io::Error::from_raw_os_error(c),
            _ => io::Error::other(msg),
        })
    }
}

/// The helper's loop: one step per line in, "ok" (with a tab
/// and the answer, for the step that has one) or "err\tcode\tmessage" out.
pub fn serve(input: impl Read, mut out: impl Write) {
    for line in BufReader::new(input).lines() {
        let Ok(line) = line else { break };
        if let Some(drive) = line.strip_prefix("usage\t") {
            if serve_usage(drive, &mut out).is_err() {
                break;
            }
            continue;
        }
        let reply = match execute(&line) {
            Ok(a) if a.is_empty() => "ok".to_owned(),
            // JSON on one line: tabs and line breaks in it are escaped.
            Ok(a) => format!("ok\t{a}"),
            Err(e) => failed(&e),
        };
        if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
            break;
        }
    }
}

fn failed(e: &io::Error) -> String {
    format!("err\t{}\t{}", e.raw_os_error().unwrap_or(-1), e.to_string().replace(['\t', '\n', '\r'], " "))
}

/// Says "ok", how much is done and how much there is, now and then while it
/// reads; then "ok" with a length, and that many bytes. `Err`: nobody listens.
fn serve_usage(drive: &str, out: &mut impl Write) -> io::Result<()> {
    let mut told = std::time::Instant::now();
    let mut gone = false;
    let tree = crate::mft::read_drive(drive, |done, all| {
        if told.elapsed().as_millis() >= 100 {
            told = std::time::Instant::now();
            gone = writeln!(out, "ok\t{done}\t{all}").and_then(|_| out.flush()).is_err();
        }
        !gone
    });
    if gone {
        return Err(io::ErrorKind::BrokenPipe.into());
    }
    let mut bytes = Vec::new();
    match tree.and_then(|t| t.write(&mut bytes)) {
        Ok(()) => {
            writeln!(out, "ok\t{}", bytes.len())?;
            out.write_all(&bytes)?;
        }
        Err(e) => writeln!(out, "{}", failed(&e))?,
    }
    out.flush()
}

fn execute(line: &str) -> io::Result<String> {
    if let Some(n) = line.strip_prefix("disk-health\t") {
        let n = n.parse().map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        return serde_json::to_string(&crate::health::read_as_admin(n)?).map_err(io::Error::other);
    }
    run_step(line).map(|()| String::new())
}

fn run_step(line: &str) -> io::Result<()> {
    let mut parts = line.split('\t');
    let verb = parts.next().unwrap_or_default();
    let a = parts.next().map(Path::new);
    let b = parts.next().map(Path::new);
    match (verb, a, b) {
        ("copy", Some(a), Some(b)) => copy_file(a, b),
        ("mkdir", Some(a), None) => std::fs::create_dir(a),
        ("touch", Some(a), None) => std::fs::OpenOptions::new().write(true).create_new(true).open(a).map(drop),
        ("rename", Some(a), Some(b)) => std::fs::rename(a, b),
        ("remove", Some(a), None) => {
            if std::fs::symlink_metadata(a)?.is_dir() {
                std::fs::remove_dir_all(a)
            } else {
                std::fs::remove_file(a)
            }
        }
        ("trash", Some(a), None) => crate::recycle::one(a),
        ("reboot-delete", Some(a), None) => imp::delete_at_reboot(a),
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "unknown step")),
    }
}

fn copy_file(src: &Path, dst: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(dst).is_ok() {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    // On Windows this is CopyFileEx: keeps the date and attributes.
    std::fs::copy(src, dst)?;
    if let Ok(t) = std::fs::metadata(src).and_then(|m| m.modified()) {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(dst) {
            let _ = f.set_modified(t);
        }
    }
    Ok(())
}

/// Programs that have `path` open, by their display names ("Notepad",
/// "CircleBack"). Empty when none, or when Windows can't tell.
pub fn in_use_by(path: &Path) -> Vec<String> {
    if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return imp::in_use_by(&[path.to_path_buf()]);
    }
    // Windows answers for files only: ask about those in the folder.
    let files = if cfg!(windows) { files_inside(path, 1000) } else { Vec::new() };
    if files.is_empty() { Vec::new() } else { imp::in_use_by(&files) }
}

/// Up to `most` files in a folder and its subfolders, the outer ones first.
fn files_inside(dir: &Path, most: usize) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut dirs = std::collections::VecDeque::from([dir.to_path_buf()]);
    // Not for long: a folder can be huge, or far away.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while let Some(d) = dirs.pop_front() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            if files.len() >= most || std::time::Instant::now() > end {
                return files;
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => dirs.push_back(e.path()),
                Ok(t) if t.is_file() => files.push(e.path()),
                _ => {}
            }
        }
    }
    files
}

/// Refused even with administrator rights: say so, and why if it can be told.
pub fn refused_for_good(path: Option<&Path>, e: io::Error) -> io::Error {
    if !is_denied(&e) {
        return e;
    }
    // Only a guess: Windows doesn't say who refused.
    let guarded = imp::folders_are_protected();
    let is_dir = path.is_some_and(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()));
    let why = if guarded && path.is_some_and(usually_protected) {
        tr!("Windows Security may be protecting this folder (Controlled folder access). Allow CircleBack there, then restart CircleBack")
    } else if is_dir {
        tr!("Windows refuses this even with administrator permission. Something in the folder may be open in another program")
    } else if guarded {
        tr!("Windows refuses this even with administrator permission. Windows Security may be the reason (Controlled folder access)")
    } else {
        tr!("Windows refuses this even with administrator permission")
    };
    io::Error::new(io::ErrorKind::PermissionDenied, why)
}

/// In one of the folders that Controlled folder access covers by itself.
fn usually_protected(p: &Path) -> bool {
    use crate::shell::Special;
    let p = crate::watches::key(p);
    [Special::Documents, Special::Pictures, Special::Music, Special::Videos]
        .into_iter()
        .filter_map(crate::shell::known_folder)
        .any(|d| p.starts_with(crate::watches::key(&d)))
}

/// A name to move a running exe aside to, next to it, so a new copy can
/// take its place ("CircleBack.exe" becomes "CircleBack.exe.old",
/// "CircleBack.exe.old2"...).
pub fn aside_name(p: &Path) -> PathBuf {
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut k = 1;
    loop {
        let cand = p.with_file_name(if k == 1 { format!("{name}.old") } else { format!("{name}.old{k}") });
        if std::fs::symlink_metadata(&cand).is_err() {
            return cand;
        }
        k += 1;
    }
}

/// Delete old copies set aside by [`aside_name`] next to the running exe
/// (best effort: in Program Files they go away when Windows restarts).
pub fn clean_set_aside() {
    let Ok(me) = std::env::current_exe() else { return };
    let (Some(dir), Some(name)) = (me.parent(), me.file_name()) else { return };
    let prefix = format!("{}.old", name.to_string_lossy()).to_lowercase();
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().to_lowercase();
        if n.starts_with(&prefix) && n[prefix.len()..].chars().all(|c| c.is_ascii_digit()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// `CircleBack.exe --admin-helper <pipe> <pid>`: started elevated by
/// [`Helper::start`]. Serves the pipe until it closes.
pub fn helper_main(args: &[String]) {
    imp::helper_main(args)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Arc;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, HWND, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW, PIPE_ACCESS_DUPLEX,
        ReadFile, WriteFile,
    };
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
        PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows::Win32::System::RestartManager::{
        CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources, RmStartSession,
    };
    use windows::Win32::System::Threading::{CreateEventW, GetProcessId, WaitForMultipleObjects};
    use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, IsIconic, SW_HIDE, SW_RESTORE, SetForegroundWindow, ShowWindowAsync};
    use windows::core::{PCWSTR, PWSTR};

    fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
        s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
    }

    fn win_err(e: windows::core::Error) -> io::Error {
        let c = e.code().0 as u32;
        if c & 0xFFFF_0000 == 0x8007_0000 {
            io::Error::from_raw_os_error((c & 0xFFFF) as i32)
        } else {
            io::Error::other(e.message())
        }
    }

    /// The server end of the pipe, opened for overlapped I/O so that
    /// waiting for the helper can give up if it never comes.
    struct Pipe {
        h: HANDLE,
        ev: HANDLE,
        process: HANDLE,
    }
    // The handles are only used by one thread at a time (the job's).
    unsafe impl Send for Pipe {}
    unsafe impl Sync for Pipe {}

    impl Drop for Pipe {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.h);
                let _ = CloseHandle(self.ev);
                if !self.process.is_invalid() {
                    let _ = CloseHandle(self.process);
                }
            }
        }
    }

    impl Pipe {
        fn io(&self, buf: IoBuf) -> io::Result<usize> {
            let mut ov = OVERLAPPED { hEvent: self.ev, ..Default::default() };
            let started = unsafe {
                match buf {
                    IoBuf::Read(b) => ReadFile(self.h, Some(b), None, Some(&mut ov)),
                    IoBuf::Write(b) => WriteFile(self.h, Some(b), None, Some(&mut ov)),
                }
            };
            if let Err(e) = started {
                if e.code() != ERROR_IO_PENDING.to_hresult() {
                    return Err(win_err(e));
                }
            }
            let mut n = 0u32;
            match unsafe { GetOverlappedResult(self.h, &ov, &mut n, true) } {
                Ok(()) => Ok(n as usize),
                // ERROR_BROKEN_PIPE: the helper is gone; reads see the end.
                Err(e) if e.code() == windows::Win32::Foundation::ERROR_BROKEN_PIPE.to_hresult() => Ok(0),
                Err(e) => Err(win_err(e)),
            }
        }
    }

    enum IoBuf<'a> {
        Read(&'a mut [u8]),
        Write(&'a [u8]),
    }

    struct End(Arc<Pipe>);

    impl Read for End {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.io(IoBuf::Read(buf))
        }
    }

    impl Write for End {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            match self.0.io(IoBuf::Write(buf))? {
                0 if !buf.is_empty() => Err(io::Error::new(io::ErrorKind::BrokenPipe, tr!("the administrator helper stopped"))),
                n => Ok(n),
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The prompt has its own desktop. When it closes, the hidden helper is the
    /// one Windows puts in front, and CircleBack ends up behind or minimized.
    fn bring_back(w: HWND) {
        unsafe {
            if w.is_invalid() {
                return;
            }
            if IsIconic(w).as_bool() {
                let _ = ShowWindowAsync(w, SW_RESTORE);
            }
            let _ = SetForegroundWindow(w);
        }
    }

    /// "Controlled folder access" of Windows Security: it keeps programs it
    /// doesn't know from changing Documents, Pictures and so on, with
    /// administrator rights or without.
    pub fn folders_are_protected() -> bool {
        use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
        [
            r"SOFTWARE\Microsoft\Windows Defender\Windows Defender Exploit Guard\Controlled Folder Access",
            r"SOFTWARE\Policies\Microsoft\Windows Defender\Windows Defender Exploit Guard\Controlled Folder Access",
        ]
        .iter()
        .any(|key| {
            let (key, name) = (wide(key), wide("EnableControlledFolderAccess"));
            let (mut on, mut size) = (0u32, 4u32);
            let r = unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    PCWSTR(key.as_ptr()),
                    PCWSTR(name.as_ptr()),
                    RRF_RT_REG_DWORD,
                    None,
                    Some((&raw mut on).cast()),
                    Some(&mut size),
                )
            };
            // 2 and 4 only take notes, 3 is about disk sectors.
            r.is_ok() && on == 1
        })
    }

    pub fn start() -> io::Result<Helper> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id();
        let name = format!(r"\\.\pipe\circleback-admin-{pid}-{stamp:x}");
        let wname = wide(&name);
        // FIRST_PIPE_INSTANCE: nobody else can be already listening on it.
        let h = unsafe {
            CreateNamedPipeW(
                PCWSTR(wname.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64 * 1024,
                64 * 1024,
                0,
                None,
            )
        };
        if h.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        let ev = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
            Ok(ev) => ev,
            Err(e) => {
                unsafe {
                    let _ = CloseHandle(h);
                }
                return Err(win_err(e));
            }
        };
        let mut pipe = Pipe { h, ev, process: HANDLE::default() };
        let back;

        // The UAC prompt. ShellExecuteEx returns once it is answered.
        let exe = std::env::current_exe()?;
        let wexe = wide(&exe);
        let params = wide(format!("--admin-helper {name} {pid}"));
        let verb = wide("runas");
        let owner = crate::elevate::owner_window();
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            hwnd: HWND(owner as *mut std::ffi::c_void),
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(wexe.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        unsafe {
            use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let shown = !IsIconic(info.hwnd).as_bool();
            let asked = ShellExecuteExW(&mut info).map_err(win_err);
            if asked.is_err() && shown {
                bring_back(info.hwnd);
            }
            asked?;
            back = shown.then_some(info.hwnd);
        }
        pipe.process = info.hProcess;
        if pipe.process.is_invalid() {
            return Err(io::Error::other(tr!("the administrator helper did not start")));
        }

        // Wait for the helper to connect, or to die trying.
        let mut ov = OVERLAPPED { hEvent: pipe.ev, ..Default::default() };
        let connected = match unsafe { ConnectNamedPipe(pipe.h, Some(&mut ov)) } {
            Ok(()) => true,
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => false,
            Err(e) => return Err(win_err(e)),
        };
        if !connected {
            let w = unsafe { WaitForMultipleObjects(&[pipe.ev, pipe.process], false, 60_000) };
            if w != WAIT_OBJECT_0 {
                unsafe {
                    let _ = CancelIoEx(pipe.h, Some(&ov));
                }
                return Err(io::Error::other(if w == WAIT_TIMEOUT {
                    tr!("the administrator helper did not answer")
                } else {
                    tr!("the administrator helper stopped")
                }));
            }
            let mut n = 0u32;
            unsafe { GetOverlappedResult(pipe.h, &ov, &mut n, false) }.map_err(win_err)?;
        }
        // Only the process we started may give orders' answers.
        let mut client = 0u32;
        unsafe { GetNamedPipeClientProcessId(pipe.h, &mut client) }.map_err(win_err)?;
        if client != unsafe { GetProcessId(pipe.process) } {
            return Err(io::Error::other(tr!("an unexpected program answered on the administrator pipe")));
        }
        if let Some(w) = back {
            bring_back(w);
        }
        let pipe = Arc::new(pipe);
        Ok(Helper {
            reader: BufReader::new(Box::new(End(pipe.clone()))),
            writer: Box::new(End(pipe.clone())),
            _keep: Box::new(pipe),
        })
    }

    pub fn helper_main(args: &[String]) {
        let (Some(name), Some(parent)) = (args.first(), args.get(1).and_then(|p| p.parse::<u32>().ok())) else { return };
        if !name.starts_with(r"\\.\pipe\circleback-admin-") {
            return;
        }
        // The prompt made this process the one in front: hand that back.
        unsafe {
            let _ = AllowSetForegroundWindow(parent);
        }
        let Ok(pipe) = std::fs::OpenOptions::new().read(true).write(true).open(name) else { return };
        // Take orders only from the CircleBack that asked for us.
        let mut server = 0u32;
        {
            use std::os::windows::io::AsRawHandle;
            let h = HANDLE(pipe.as_raw_handle());
            if unsafe { GetNamedPipeServerProcessId(h, &mut server) }.is_err() || server != parent {
                return;
            }
        }
        let Ok(out) = pipe.try_clone() else { return };
        serve(pipe, out);
    }

    pub fn delete_at_reboot(p: &Path) -> io::Result<()> {
        let w = wide(p);
        unsafe { MoveFileExW(PCWSTR(w.as_ptr()), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT) }.map_err(win_err)
    }

    pub fn in_use_by(paths: &[PathBuf]) -> Vec<String> {
        let mut out = Vec::new();
        let mut session = 0u32;
        let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
        unsafe {
            if RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr())).0 != 0 {
                return out;
            }
            let names: Vec<_> = paths.iter().map(|p| wide(p)).collect();
            let files: Vec<PCWSTR> = names.iter().map(|w| PCWSTR(w.as_ptr())).collect();
            if RmRegisterResources(session, Some(&files), None, None).0 == 0 {
                let mut list = vec![RM_PROCESS_INFO::default(); 16];
                let (mut needed, mut n, mut reasons) = (0u32, list.len() as u32, 0u32);
                let mut r = RmGetList(session, &mut needed, &mut n, Some(list.as_mut_ptr()), &mut reasons);
                if r.0 == 234 {
                    // ERROR_MORE_DATA
                    list = vec![RM_PROCESS_INFO::default(); needed as usize + 4];
                    n = list.len() as u32;
                    r = RmGetList(session, &mut needed, &mut n, Some(list.as_mut_ptr()), &mut reasons);
                }
                if r.0 == 0 {
                    for info in &list[..n as usize] {
                        let len = info.strAppName.iter().position(|&c| c == 0).unwrap_or(info.strAppName.len());
                        let app = String::from_utf16_lossy(&info.strAppName[..len]);
                        if !app.is_empty() && !out.contains(&app) {
                            out.push(app);
                        }
                    }
                }
            }
            let _ = RmEndSession(session);
        }
        out
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn start() -> io::Result<Helper> {
        Err(io::Error::new(io::ErrorKind::Unsupported, tr!("asking for administrator rights works on Windows only")))
    }

    pub fn helper_main(_args: &[String]) {}

    pub fn delete_at_reboot(_p: &Path) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub fn folders_are_protected() -> bool {
        false
    }

    pub fn in_use_by(_paths: &[PathBuf]) -> Vec<String> {
        Vec::new()
    }
}

static OWNER: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The main window, so that the UAC prompt belongs to it.
pub fn set_owner_window(hwnd: isize) {
    OWNER.store(hwnd, std::sync::atomic::Ordering::Relaxed);
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn owner_window() -> isize {
    OWNER.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The in-process helper uses a Unix socket pair (see Helper::in_process).
    #[cfg(unix)]
    #[test]
    fn helper_steps_round_trip() {
        let dir = std::env::temp_dir().join(format!("cb-elev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        let mut h = Helper::in_process();
        h.call(Cmd::MakeDir(&dir.join("d"))).unwrap();
        h.call(Cmd::Copy(&dir.join("a.txt"), &dir.join("d/a.txt"))).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("d/a.txt")).unwrap(), "hello");
        // Never overwrites.
        assert!(h.call(Cmd::Copy(&dir.join("a.txt"), &dir.join("d/a.txt"))).is_err());
        h.call(Cmd::Rename(&dir.join("d/a.txt"), &dir.join("d/b.txt"))).unwrap();
        h.call(Cmd::MakeFile(&dir.join("d/c.txt"))).unwrap();
        assert!(dir.join("d/b.txt").exists() && dir.join("d/c.txt").exists());
        // There is no disk to read as administrator here, and it says so.
        assert!(h.disk_health(0).is_err());
        assert!(h.usage('C', &crate::usage::Progress::default()).is_err());
        // Errors come back with their code.
        let e = h.call(Cmd::Remove(&dir.join("nope"))).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        h.call(Cmd::Remove(&dir.join("d"))).unwrap();
        assert!(!dir.join("d").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn aside_names_count_up() {
        let dir = std::env::temp_dir().join(format!("cb-aside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("CircleBack.exe");
        assert_eq!(aside_name(&exe), dir.join("CircleBack.exe.old"));
        std::fs::write(dir.join("CircleBack.exe.old"), "").unwrap();
        assert_eq!(aside_name(&exe), dir.join("CircleBack.exe.old2"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
