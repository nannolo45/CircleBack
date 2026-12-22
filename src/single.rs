//! One window for what other programs open: `circleback <folder or file>`
//! hands the request to a CircleBack that is already running, which shows it
//! in a new tab and comes to the front. With none running, the request waits
//! in our own queue and becomes a new tab next to the restored ones.
//!
//! Starting CircleBack with nothing to open still gives a new window. With
//! several windows, the one used last gets the request.
//!
//! Windows: a message-only window and WM_COPYDATA (same desktop only, and
//! Windows itself keeps programs with fewer rights away from an elevated
//! one). Linux: a method on the session D-Bus. If either fails, the caller
//! opens its own window as before.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// What another program asked to open. Paths are absolute.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Open {
    /// The folder to show. None: only bring the window to the front.
    pub dir: Option<PathBuf>,
    /// A file in `dir` to select.
    pub select: Option<PathBuf>,
    /// Show the Extract window for `select`.
    pub extract: bool,
    /// Search everywhere for this.
    pub search: Option<String>,
}

impl Open {
    /// From the command line (without the program name). None when there is
    /// nothing on it.
    pub fn parse(args: &[OsString]) -> Option<Open> {
        let first = args.first()?;
        if first == "--search" {
            let q = args[1..].iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ").trim().to_owned();
            return Some(Open { search: Some(q).filter(|q| !q.is_empty()), ..Default::default() });
        }
        // `--extract <archive>`: the "Open with" entry for archives.
        let extract = first == "--extract";
        let Some(arg) = args.get(usize::from(extract)) else { return Some(Open::default()) };
        // "C:\" quoted by the shell arrives as C:" ; repair it.
        let t = arg.to_string_lossy().trim().trim_end_matches('"').to_owned();
        let p = if t.len() == 2 && t.ends_with(':') { PathBuf::from(format!("{t}\\")) } else { PathBuf::from(t) };
        // Relative to where this process was started, not the running one.
        let p = uri_to_path(p);
        let p = std::path::absolute(&p).unwrap_or(p);
        if p.is_file() {
            // A file (e.g. "show in folder"): its folder, with the file selected.
            return Some(Open {
                dir: p.parent().map(Path::to_path_buf),
                extract: extract && crate::archive::is_archive(&p),
                select: Some(p),
                search: None,
            });
        }
        // A drive root is kept even when it doesn't answer yet: a memory
        // card Windows just mounted (or offered to scan) can take a few
        // seconds, and the folder view keeps trying.
        let ok = p.is_dir() || crate::fs::drive_name(&p).is_some();
        Some(Open { dir: ok.then_some(p), ..Default::default() })
    }
}

/// Accept file:// URIs on the command line too (some launchers pass them).
fn uri_to_path(p: PathBuf) -> PathBuf {
    #[cfg(target_os = "linux")]
    if let Some(local) = p.to_str().and_then(crate::linux::uri_to_path) {
        return local;
    }
    p
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Open>,
    /// The window is closing: requests must go elsewhere.
    closed: bool,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue { waiting: VecDeque::new(), closed: false });
static CTX: OnceLock<egui::Context> = OnceLock::new();

/// Called first thing. True when a running CircleBack took the request and
/// this process should end.
pub fn start(open: Option<Open>) -> bool {
    let Some(open) = open else {
        // Listening is all that is needed; don't hold up the window for it.
        std::thread::spawn(|| imp::start(None));
        return false;
    };
    if imp::start(Some(&open)) {
        return true;
    }
    push(open);
    false
}

/// The window exists: requests wake it up from now on.
pub fn set_context(ctx: &egui::Context) {
    let _ = CTX.set(ctx.clone());
}

/// The next request to show.
pub fn next() -> Option<Open> {
    QUEUE.lock().unwrap().waiting.pop_front()
}

pub fn any_waiting() -> bool {
    !QUEUE.lock().unwrap().waiting.is_empty()
}

/// The window is closing: take no more requests.
pub fn close() {
    QUEUE.lock().unwrap().closed = true;
}

/// The window got the focus: it is now the one that gets requests.
pub fn focused() {
    #[cfg(target_os = "linux")]
    std::thread::spawn(imp::take_name);
}

fn push(open: Open) -> bool {
    let mut q = QUEUE.lock().unwrap();
    if q.closed {
        return false;
    }
    q.waiting.push_back(open);
    drop(q);
    if let Some(ctx) = CTX.get() {
        ctx.request_repaint();
    }
    true
}

/// A request that came from another process.
fn receive(json: &str) -> bool {
    match serde_json::from_str::<Open>(json) {
        Ok(open) => {
            crate::crash::log("opening a request from another program in this window");
            push(open)
        }
        Err(_) => false,
    }
}

#[cfg(windows)]
mod imp {
    use super::Open;
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows, FindWindowExW, GetMessageW,
        GetWindowThreadProcessId, HWND_MESSAGE, IsIconic, IsWindowVisible, MSG, RegisterClassW, ReplyMessage, SMTO_ABORTIFHUNG,
        SMTO_BLOCK, SW_RESTORE, SendMessageTimeoutW, SetForegroundWindow, ShowWindowAsync, WINDOW_EX_STYLE, WINDOW_STYLE,
        WM_COPYDATA, WNDCLASSW,
    };
    use windows::core::{BOOL, PCWSTR, w};

    const CLASS: PCWSTR = w!("CircleBackOpenRequests");
    /// Marks our WM_COPYDATA messages ("CBO1").
    const MAGIC: usize = 0x4342_4F31;

    /// Hand `open` to a running CircleBack (true), or start listening.
    pub fn start(open: Option<&Open>) -> bool {
        unsafe {
            // One process at a time looks and then listens, so that opening
            // several folders at once doesn't give several windows.
            let gate = CreateMutexW(None, false, w!("Local\\CircleBackOpenRequests")).ok();
            if let Some(g) = gate {
                WaitForSingleObject(g, 5000);
            }
            let taken = open.is_some_and(hand_over);
            if !taken {
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || listen(tx));
                let _ = rx.recv_timeout(std::time::Duration::from_secs(3));
            }
            if let Some(g) = gate {
                let _ = ReleaseMutex(g);
                let _ = CloseHandle(g);
            }
            taken
        }
    }

    fn pid_of(h: HWND) -> u32 {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        pid
    }

    /// The listening windows and their processes, the last used one first.
    fn listeners() -> Vec<(HWND, u32)> {
        unsafe extern "system" fn each(h: HWND, pids: LPARAM) -> BOOL {
            if unsafe { IsWindowVisible(h) }.as_bool() {
                unsafe { &mut *(pids.0 as *mut Vec<u32>) }.push(pid_of(h));
            }
            true.into()
        }
        let mut found = Vec::new();
        let mut last = None;
        while let Ok(h) = unsafe { FindWindowExW(Some(HWND_MESSAGE), last, CLASS, PCWSTR::null()) } {
            if h.is_invalid() || found.len() >= 64 {
                break;
            }
            found.push((h, pid_of(h)));
            last = Some(h);
        }
        // EnumWindows goes from the front window to the back.
        let mut order: Vec<u32> = Vec::new();
        let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut order as *mut Vec<u32> as isize)) };
        found.sort_by_key(|(_, pid)| order.iter().position(|p| p == pid).unwrap_or(usize::MAX));
        found
    }

    fn hand_over(open: &Open) -> bool {
        let Ok(json) = serde_json::to_string(open) else { return false };
        let data = COPYDATASTRUCT {
            dwData: MAGIC,
            cbData: json.len() as u32,
            lpData: json.as_ptr() as *mut _,
        };
        listeners().into_iter().any(|(h, pid)| unsafe {
            // We were just started by the program in front, so we may pass
            // on the right to come to the front.
            let _ = AllowSetForegroundWindow(pid);
            let mut answer = 0usize;
            let sent = SendMessageTimeoutW(
                h,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM(&data as *const _ as isize),
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                3000,
                Some(&mut answer),
            );
            sent.0 != 0 && answer == 1
        })
    }

    fn listen(ready: std::sync::mpsc::Sender<()>) {
        unsafe {
            let Ok(module) = GetModuleHandleW(None) else { return };
            let class = WNDCLASSW {
                lpfnWndProc: Some(on_message),
                hInstance: module.into(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&class);
            let made = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS,
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(module.into()),
                None,
            );
            if let Err(e) = made {
                crate::crash::log(&format!("can't listen for open requests: {e}"));
                return;
            }
            let _ = ready.send(());
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                DispatchMessageW(&msg);
            }
        }
    }

    unsafe extern "system" fn on_message(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg != WM_COPYDATA || lp.0 == 0 {
            return unsafe { DefWindowProcW(h, msg, wp, lp) };
        }
        // Safety: Windows copies the sender's data for the length of the message.
        let data = unsafe { &*(lp.0 as *const COPYDATASTRUCT) };
        if data.dwData != MAGIC || data.lpData.is_null() {
            return LRESULT(0);
        }
        let bytes = unsafe { std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize) };
        if !std::str::from_utf8(bytes).is_ok_and(super::receive) {
            return LRESULT(0);
        }
        unsafe {
            // Let the sender go before touching the main window, which may be busy.
            let _ = ReplyMessage(LRESULT(1));
            let main = HWND(crate::elevate::owner_window() as *mut std::ffi::c_void);
            if !main.is_invalid() {
                if IsIconic(main).as_bool() {
                    let _ = ShowWindowAsync(main, SW_RESTORE);
                }
                let _ = SetForegroundWindow(main);
            }
        }
        LRESULT(1)
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::Open;
    use std::sync::OnceLock;
    use zbus::blocking::{Connection, connection::Builder, fdo::DBusProxy};
    use zbus::fdo::{RequestNameFlags as Flags, RequestNameReply as Reply};
    use zbus::names::WellKnownName;

    const NAME: &str = "io.github.nannolo45.CircleBack.Window";
    const PATH: &str = "/io/github/nannolo45/CircleBack/Window";

    static CONN: OnceLock<Connection> = OnceLock::new();

    struct Window;
    #[zbus::interface(name = "io.github.nannolo45.CircleBack.Window")]
    impl Window {
        fn open(&self, request: &str, token: &str) -> bool {
            let ok = super::receive(request);
            if ok {
                // X11; Wayland needs the token of the click that led here.
                if let Some(ctx) = super::CTX.get() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                crate::wl_activate::activate(token);
            }
            ok
        }
    }

    fn request_name(conn: &Connection, flags: &[Flags]) -> Option<Reply> {
        let name = WellKnownName::try_from(NAME).ok()?;
        DBusProxy::new(conn).ok()?.request_name(name, flags.iter().copied().collect()).ok()
    }

    /// Hand `open` to a running CircleBack (true), or start listening. The
    /// bus gives the name to one process only, so opening several folders at
    /// once doesn't give several windows.
    pub fn start(open: Option<&Open>) -> bool {
        let conn = Builder::session()
            .and_then(|b| b.serve_at(PATH, Window))
            .map(|b| b.method_timeout(std::time::Duration::from_secs(3)))
            .and_then(|b| b.build());
        let Ok(conn) = conn else { return false };
        if let Some(open) = open
            && request_name(&conn, &[Flags::AllowReplacement, Flags::DoNotQueue]) == Some(Reply::Exists)
            && let Ok(json) = serde_json::to_string(open)
        {
            let token = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"]
                .iter()
                .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
                .unwrap_or_default();
            let taken = conn
                .call_method(Some(NAME), PATH, Some(NAME), "Open", &(json, token))
                .ok()
                .and_then(|m| m.body().deserialize::<bool>().ok());
            if taken == Some(true) {
                return true;
            }
        }
        // Own the name, or wait in line for it until the other window closes.
        request_name(&conn, &[Flags::AllowReplacement]);
        let _ = CONN.set(conn);
        false
    }

    /// The other windows go back in line for the name.
    pub fn take_name() {
        if let Some(conn) = CONN.get() {
            request_name(conn, &[Flags::AllowReplacement, Flags::ReplaceExisting]);
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    pub fn start(_open: Option<&super::Open>) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Option<Open> {
        Open::parse(&args.iter().map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn command_lines() {
        let dir = std::env::temp_dir().join(format!("cb-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("a b.zip");
        std::fs::write(&zip, "x").unwrap();
        let (d, z) = (dir.to_str().unwrap(), zip.to_str().unwrap());

        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&[d]), Some(Open { dir: Some(dir.clone()), ..Default::default() }));
        let shown = Open { dir: Some(dir.clone()), select: Some(zip.clone()), ..Default::default() };
        assert_eq!(parse(&[z]), Some(shown.clone()));
        assert_eq!(parse(&["--extract", z]), Some(Open { extract: true, ..shown.clone() }));
        assert_eq!(parse(&["--search", "tax", "2026"]).unwrap().search.as_deref(), Some("tax 2026"));
        // Gone by now: only brings the window to the front.
        assert_eq!(parse(&[&format!("{d}/nope.zip")]), Some(Open::default()));
        // Relative paths are resolved here, before they go to another process.
        assert!(parse(&["src"]).unwrap().dir.unwrap().is_absolute());

        let json = serde_json::to_string(&shown).unwrap();
        assert_eq!(serde_json::from_str::<Open>(&json).unwrap(), shown);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
