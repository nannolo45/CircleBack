//! Copy/move status on the app's taskbar button (Windows) or dock icon
//! (Linux docks that follow the Unity LauncherEntry API: Dash to Dock,
//! Dash to Panel, KDE Plasma, Plank), so a long job and a question waiting
//! on it can be seen from another app.

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Kind {
    #[default]
    Idle,
    /// Still counting what there is to do.
    Busy,
    Progress,
    /// Paused by the user.
    Paused,
    /// Waiting for an answer ("already exists").
    Waiting,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct State {
    pub kind: Kind,
    /// 0..=100
    pub pct: u8,
    /// Whether the window has the keyboard focus (Linux: urgent only when not).
    pub focused: bool,
}

#[cfg(windows)]
pub fn set(hwnd: Option<isize>, s: State) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::UI::Shell::{
        ITaskbarList3, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED, TaskbarList,
    };
    thread_local! {
        static LIST: std::cell::OnceCell<Option<ITaskbarList3>> = const { std::cell::OnceCell::new() };
    }
    let Some(hwnd) = hwnd else { return };
    let hwnd = HWND(hwnd as *mut std::ffi::c_void);
    LIST.with(|cell| {
        let list = cell.get_or_init(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let l: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok()?;
            l.HrInit().ok()?;
            Some(l)
        });
        let Some(l) = list else { return };
        unsafe {
            let _ = match s.kind {
                Kind::Idle => l.SetProgressState(hwnd, TBPF_NOPROGRESS),
                Kind::Busy => l.SetProgressState(hwnd, TBPF_INDETERMINATE),
                Kind::Progress | Kind::Paused | Kind::Waiting => {
                    let _ = l.SetProgressValue(hwnd, s.pct.max(1) as u64, 100);
                    l.SetProgressState(hwnd, if s.kind == Kind::Progress { TBPF_NORMAL } else { TBPF_PAUSED })
                }
            };
        }
    });
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn set(_hwnd: Option<isize>, s: State) {
    use std::sync::OnceLock;
    use std::sync::mpsc::{Sender, channel};
    // D-Bus off the UI thread; only the latest state matters.
    static TX: OnceLock<Option<std::sync::Mutex<Sender<State>>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel::<State>();
        std::thread::Builder::new()
            .name("launcher-entry".into())
            .spawn(move || {
                let Ok(conn) = zbus::blocking::Connection::session() else { return };
                while let Ok(mut s) = rx.recv() {
                    while let Ok(n) = rx.try_recv() {
                        s = n;
                    }
                    let _ = conn.emit_signal(
                        None::<&str>,
                        "/io/github/nannolo45/CircleBack/launcher",
                        "com.canonical.Unity.LauncherEntry",
                        "Update",
                        &("application://io.github.nannolo45.CircleBack.desktop", props(s)),
                    );
                }
            })
            .ok()?;
        Some(std::sync::Mutex::new(tx))
    });
    if let Some(tx) = tx {
        let _ = tx.lock().map(|t| t.send(s));
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn props(s: State) -> std::collections::HashMap<&'static str, zbus::zvariant::Value<'static>> {
    use zbus::zvariant::Value;
    let active = s.kind != Kind::Idle;
    let mut m = std::collections::HashMap::new();
    m.insert("progress-visible", Value::from(active && s.kind != Kind::Busy));
    m.insert("progress", Value::from(s.pct as f64 / 100.0));
    m.insert("urgent", Value::from(s.kind == Kind::Waiting && !s.focused));
    m
}

#[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
pub fn set(_hwnd: Option<isize>, _s: State) {}
