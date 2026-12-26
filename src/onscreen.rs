//! Keeps the window inside the screen (Windows).
//!
//! Windows picks where a new window goes without looking at how big it is, and
//! leaves a window's size alone when a monitor is unplugged. On a laptop the
//! window could reach past the right edge of the screen, and with it the
//! minimize, maximize and close buttons that CircleBack draws there.

/// Left, top, right, bottom, in pixels.
type Edges = [i32; 4];

/// `win` moved into `area` and, only if it is bigger, made as big as it.
#[cfg_attr(not(windows), allow(dead_code))]
fn fit(win: Edges, area: Edges) -> Edges {
    let axis = |a: usize| {
        let len = (win[a + 2] - win[a]).min(area[a + 2] - area[a]);
        let start = win[a].clamp(area[a], area[a + 2] - len);
        (start, start + len)
    };
    let ((l, r), (t, b)) = (axis(0), axis(1));
    [l, t, r, b]
}

/// Remembers the screens the window was last fitted to, so a window that is
/// moved partly off the screen on purpose stays there.
#[derive(Default)]
pub struct KeepOnScreen {
    #[cfg(windows)]
    screens: Vec<(Edges, Edges)>,
}

#[cfg(not(windows))]
impl KeepOnScreen {
    pub fn check(&mut self, _hwnd: Option<isize>) -> bool {
        false
    }
}

#[cfg(windows)]
impl KeepOnScreen {
    /// Call every frame: does something for a new window, and after screens
    /// were added, removed or changed. True if the window was moved.
    pub fn check(&mut self, hwnd: Option<isize>) -> bool {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowRect, IsIconic, IsZoomed, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
        };
        let Some(hwnd) = hwnd.map(|h| HWND(h as *mut std::ffi::c_void)) else {
            return false;
        };
        // Windows places these itself; look again once it is a normal window.
        if unsafe { IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() } {
            return false;
        }
        let now = imp::screens();
        if now.is_empty() || now == self.screens {
            return false;
        }
        self.screens = now;
        let mut r = Default::default();
        let (Ok(()), Some(area)) = (unsafe { GetWindowRect(hwnd, &mut r) }, imp::work_area(hwnd)) else {
            return false;
        };
        let win = [r.left, r.top, r.right, r.bottom];
        let [l, t, right, b] = fit(win, area);
        if [l, t, right, b] == win {
            return false;
        }
        crate::crash::log(&format!("window {win:?} moved into the screen {area:?}"));
        unsafe { SetWindowPos(hwnd, None, l, t, right - l, b - t, SWP_NOZORDER | SWP_NOACTIVATE) }.is_ok()
    }
}

#[cfg(windows)]
mod imp {
    use super::Edges;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows::core::BOOL;

    /// The whole screen, and the part the taskbar leaves free.
    fn info(m: HMONITOR) -> Option<(Edges, Edges)> {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let edges = |r: RECT| [r.left, r.top, r.right, r.bottom];
        unsafe { GetMonitorInfoW(m, &mut mi) }.as_bool().then(|| (edges(mi.rcMonitor), edges(mi.rcWork)))
    }

    pub fn work_area(hwnd: HWND) -> Option<Edges> {
        info(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }).map(|(_, work)| work)
    }

    pub fn screens() -> Vec<(Edges, Edges)> {
        unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
            let list = unsafe { &mut *(list.0 as *mut Vec<(Edges, Edges)>) };
            list.extend(info(m));
            true.into()
        }
        let mut list = Vec::new();
        let _ = unsafe { EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut list as isize)) };
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_the_window_into_the_screen() {
        // A 1920x1080 laptop at 150%, taskbar at the bottom.
        let area = [0, 0, 1920, 1008];
        // The first window (1200x760 points), where Windows put it.
        assert_eq!(fit([234, 234, 2034, 1314], area), [120, 0, 1920, 1008]);
        // Wider than the screen, as after unplugging a big monitor.
        assert_eq!(fit([-50, 20, 2500, 900], area), [0, 20, 1920, 900]);
        // One that fits stays where it is.
        assert_eq!(fit([100, 100, 1300, 860], area), [100, 100, 1300, 860]);
        // A screen to the left of the main one.
        assert_eq!(fit([-400, 0, 800, 760], [-1920, 0, 0, 1040]), [-1200, 0, 0, 760]);
    }

    /// With a real window, as Windows would place it on a small screen.
    #[cfg(windows)]
    #[test]
    fn moves_a_real_window_back() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetWindowRect, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WINDOW_EX_STYLE,
            WS_POPUP,
        };
        use windows::core::w;
        let rect = |h| {
            let mut r = Default::default();
            unsafe { GetWindowRect(h, &mut r) }.unwrap();
            [r.left, r.top, r.right, r.bottom]
        };
        unsafe {
            let h = CreateWindowExW(
                WINDOW_EX_STYLE(0), w!("STATIC"), w!("test"), WS_POPUP, 0, 0, 500, 400, None, None, None, None,
            )
            .unwrap();
            let area = imp::work_area(h).unwrap();
            let off = [area[2] - 300, area[1] + 10];
            let push = || SetWindowPos(h, None, off[0], off[1], 0, 0, SWP_NOSIZE | SWP_NOZORDER).unwrap();
            push();
            assert!(rect(h)[2] > area[2]);
            let mut keep = KeepOnScreen::default();
            assert!(keep.check(Some(h.0 as isize)));
            assert_eq!(rect(h), [area[2] - 500, off[1], area[2], off[1] + 400]);
            // Moved off the screen by hand later: left alone.
            push();
            assert!(!keep.check(Some(h.0 as isize)));
            assert_eq!(rect(h)[0], off[0]);
            // Bigger than the screen: as big as the screen.
            SetWindowPos(h, None, area[0] + 40, area[1], area[2] - area[0] + 200, 300, SWP_NOZORDER).unwrap();
            assert!(KeepOnScreen::default().check(Some(h.0 as isize)));
            assert_eq!([rect(h)[0], rect(h)[2]], [area[0], area[2]]);
            DestroyWindow(h).unwrap();
        }
    }
}
