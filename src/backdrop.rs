//! What shows through the Glass design: your desktop wallpaper, blurred.
//!
//! The wallpaper is read off the UI thread, shrunk and blurred once, and drawn
//! as one stretched picture, so the glass costs nothing while you work and
//! needs no see-through window (which GNOME can't blur, and which some
//! graphics drivers handle badly). Without a readable wallpaper a painted
//! landscape of soft color takes its place.

use crossbeam_channel::Receiver;
use egui::{Color32, ColorImage, Rect, TextureHandle, pos2};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Width of the picture kept in memory; it is blurred, so more adds nothing.
const W: u32 = 160;
/// How often a window that comes back to the front looks for a new wallpaper.
const RECHECK: Duration = Duration::from_secs(15);

type Key = (Option<PathBuf>, Option<SystemTime>, bool);

#[derive(Default)]
pub struct Backdrop {
    tex: Option<TextureHandle>,
    /// Wallpaper, its date, and dark or light: what `tex` was made from.
    key: Option<Key>,
    dark: bool,
    job: Option<Receiver<(Key, Option<ColorImage>)>>,
    checked: Option<Instant>,
    focused: bool,
}

impl Backdrop {
    /// Keep the picture up to date. Call every frame while Glass is in use.
    pub fn update(&mut self, ctx: &egui::Context, dark: bool) {
        if let Some(rx) = &self.job {
            match rx.try_recv() {
                Ok((key, img)) => {
                    if let Some(img) = img {
                        self.tex = Some(ctx.load_texture("backdrop", img, egui::TextureOptions::LINEAR));
                    }
                    self.key = Some(key);
                    self.job = None;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                Err(crossbeam_channel::TryRecvError::Disconnected) => self.job = None,
            }
        }
        let focused = ctx.input(|i| i.focused);
        let came_back = focused && !self.focused;
        self.focused = focused;
        let due = match self.checked {
            None => true,
            Some(t) => dark != self.dark || (came_back && t.elapsed() > RECHECK),
        };
        if due && self.job.is_none() {
            self.checked = Some(Instant::now());
            self.dark = dark;
            let old = self.key.clone();
            let ctx = ctx.clone();
            let (tx, rx) = crossbeam_channel::bounded(1);
            self.job = Some(rx);
            std::thread::spawn(move || {
                let path = wallpaper(dark);
                let date = path.as_ref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok());
                let key = (path, date, dark);
                let img = (old.as_ref() != Some(&key)).then(|| {
                    let img = key.0.as_deref().and_then(load).unwrap_or_else(|| landscape(dark));
                    soften(img, dark)
                });
                let _ = tx.send((key, img));
                ctx.request_repaint();
            });
        }
    }

    /// Fill `rect` (the window). `at` is where the window is on its monitor,
    /// from 0 to 1 each way, where the system tells us.
    pub fn paint(&self, p: &egui::Painter, rect: Rect, at: Option<Rect>, fallback: Color32) {
        p.rect_filled(rect, 0.0, fallback);
        if let Some(t) = &self.tex {
            let [w, h] = t.resolution();
            let img = w as f32 / h as f32;
            let screen = at.map_or(rect.aspect_ratio(), |s| {
                // Points a screen unit covers each way give the screen's shape.
                (rect.width() / s.width().max(0.01)) / (rect.height() / s.height().max(0.01))
            });
            p.image(t.id(), rect, cover(img, screen, at.unwrap_or(Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)))), Color32::WHITE);
        }
    }
}

/// The part of a picture (shape `img`, width over height) seen behind `at` when
/// the picture fills a screen of shape `screen` and is cropped to fit.
fn cover(img: f32, screen: f32, at: Rect) -> Rect {
    let (sx, sy) = if img > screen { (screen / img, 1.0) } else { (1.0, img / screen) };
    let map = |x: f32, s: f32| (0.5 + (x - 0.5) * s).clamp(0.0, 1.0);
    Rect::from_min_max(pos2(map(at.min.x, sx), map(at.min.y, sy)), pos2(map(at.max.x, sx), map(at.max.y, sy)))
}

/// The desktop wallpaper's file. CIRCLEBACK_WALLPAPER overrides it (screenshots, tests).
fn wallpaper(dark: bool) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CIRCLEBACK_WALLPAPER") {
        return Some(PathBuf::from(p)).filter(|p| p.is_file());
    }
    system_wallpaper(dark)
}

#[cfg(windows)]
fn system_wallpaper(_dark: bool) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::UI::WindowsAndMessaging::{SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
    let mut buf = [0u16; 1024];
    unsafe {
        SystemParametersInfoW(SPI_GETDESKWALLPAPER, buf.len() as u32, Some(buf.as_mut_ptr().cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).ok()?;
    }
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    if n == 0 {
        return None; // A plain color.
    }
    // Windows keeps a JPEG copy of whatever is shown, slideshows included.
    let copy = std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join(r"Microsoft\Windows\Themes\TranscodedWallpaper"));
    copy.filter(|p| p.is_file())
        .or_else(|| Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]))).filter(|p| p.is_file()))
}

#[cfg(target_os = "linux")]
fn system_wallpaper(dark: bool) -> Option<PathBuf> {
    let get = |key: &str| {
        let out = std::process::Command::new("gsettings").args(["get", "org.gnome.desktop.background", key]).output().ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_owned();
        crate::linux::uri_to_path(&s).filter(|p| p.is_file())
    };
    let p = if dark { get("picture-uri-dark").or_else(|| get("picture-uri")) } else { get("picture-uri") }?;
    if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml")) {
        // A wallpaper that changes over the day: take its first picture.
        return first_file(&std::fs::read_to_string(&p).ok()?).filter(|p| p.is_file());
    }
    Some(p)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn system_wallpaper(_dark: bool) -> Option<PathBuf> {
    None
}

/// The first picture named in a GNOME slideshow file.
#[cfg(target_os = "linux")]
fn first_file(xml: &str) -> Option<PathBuf> {
    ["file", "from"].iter().find_map(|tag| {
        let rest = xml.split_once(&format!("<{tag}>"))?.1;
        let s = rest.split('<').next()?.trim();
        s.starts_with('/').then(|| PathBuf::from(s))
    })
}

fn load(path: &Path) -> Option<image::RgbImage> {
    let img = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok();
    #[cfg(target_os = "linux")]
    let img = img.or_else(|| system_decode(path));
    let img = img?;
    let h = (W as f32 * img.height() as f32 / img.width().max(1) as f32).round().clamp(40.0, 400.0) as u32;
    Some(img.thumbnail_exact(W, h).to_rgb8())
}

/// Formats we don't read ourselves (Fedora's own wallpapers are JPEG XL):
/// the desktop's thumbnailer turns them into a PNG.
#[cfg(target_os = "linux")]
fn system_decode(path: &Path) -> Option<image::DynamicImage> {
    let out = std::env::temp_dir().join(format!("circleback-backdrop-{}.png", std::process::id()));
    let ok = std::process::Command::new("gdk-pixbuf-thumbnailer")
        .args(["-s", "512"])
        .arg(path)
        .arg(&out)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let img = ok.then(|| image::open(&out).ok()).flatten();
    let _ = std::fs::remove_file(&out);
    img
}

/// Soft color for desktops without a readable wallpaper: sky, haze and hills.
fn landscape(dark: bool) -> image::RgbImage {
    let c: [[f32; 3]; 4] = if dark {
        [[20.0, 27.0, 58.0], [90.0, 63.0, 107.0], [35.0, 49.0, 90.0], [13.0, 36.0, 48.0]]
    } else {
        [[127.0, 180.0, 214.0], [246.0, 211.0, 180.0], [110.0, 150.0, 180.0], [47.0, 127.0, 124.0]]
    };
    image::RgbImage::from_fn(W, 100, |x, y| {
        let (x, y) = (x as f32 / W as f32, y as f32 / 100.0);
        let ridge = 0.55 + 0.12 * (x * 7.0).sin();
        let hills = 0.82 + 0.05 * (x * 4.0 + 1.0).cos();
        let p = if y > hills {
            c[3]
        } else if y > ridge {
            c[2]
        } else {
            let t = y / ridge;
            std::array::from_fn(|k| c[0][k] + (c[1][k] - c[0][k]) * t)
        };
        image::Rgb(p.map(|v| v as u8))
    })
}

/// Blur, and pull very bright pictures down (dark theme) or very dark ones up
/// (light theme), so text on the glass stays readable on any wallpaper.
fn soften(img: image::RgbImage, dark: bool) -> ColorImage {
    let mut img = image::imageops::blur(&img, W as f32 / 26.0);
    for p in img.pixels_mut() {
        let l = (0.2126 * p.0[0] as f32 + 0.7152 * p.0[1] as f32 + 0.0722 * p.0[2] as f32) / 255.0;
        if dark && l > DARK_MAX {
            let f = DARK_MAX / l;
            p.0 = p.0.map(|v| (v as f32 * f) as u8);
        } else if !dark && l < LIGHT_MIN {
            // Mix with white until it is bright enough.
            let t = (LIGHT_MIN - l) / (1.0 - l);
            p.0 = p.0.map(|v| (v as f32 + (255.0 - v as f32) * t) as u8);
        }
    }
    ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw())
}

const DARK_MAX: f32 = 0.42;
const LIGHT_MIN: f32 = 0.45;

/// Where the window sits on its monitor, 0 to 1 each way.
#[cfg(windows)]
pub fn place_on_monitor(hwnd: Option<isize>) -> Option<Rect> {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let hwnd = HWND(hwnd? as *mut std::ffi::c_void);
    let mut r = RECT::default();
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        GetWindowRect(hwnd, &mut r).ok()?;
        if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return None;
        }
    }
    let m = mi.rcMonitor;
    let (w, h) = ((m.right - m.left) as f32, (m.bottom - m.top) as f32);
    if w <= 0.0 || h <= 0.0 || r.right <= r.left || r.bottom <= r.top {
        return None;
    }
    Some(Rect::from_min_max(
        pos2((r.left - m.left) as f32 / w, (r.top - m.top) as f32 / h),
        pos2((r.right - m.left) as f32 / w, (r.bottom - m.top) as f32 / h),
    ))
}

/// Wayland doesn't tell windows where they are.
#[cfg(not(windows))]
pub fn place_on_monitor(_hwnd: Option<isize>) -> Option<Rect> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_like_a_wallpaper() {
        let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        assert_eq!(cover(1.6, 1.6, all), all);
        // A picture twice as wide as the screen: the middle half shows.
        assert_eq!(cover(2.0, 1.0, all), Rect::from_min_max(pos2(0.25, 0.0), pos2(0.75, 1.0)));
        // The left half of a screen shows the left half of what is visible.
        let left = Rect::from_min_max(pos2(0.0, 0.0), pos2(0.5, 1.0));
        assert_eq!(cover(2.0, 1.0, left), Rect::from_min_max(pos2(0.25, 0.0), pos2(0.5, 1.0)));
    }

    #[test]
    fn keeps_text_readable_on_any_wallpaper() {
        for (dark, v) in [(true, 255u8), (false, 0u8)] {
            let c = soften(image::RgbImage::from_pixel(W, 90, image::Rgb([v; 3])), dark).pixels()[0];
            let l = c.g() as f32 / 255.0;
            assert!(if dark { l <= DARK_MAX + 0.01 } else { l >= LIGHT_MIN - 0.01 }, "{l}");
        }
        // One in the middle keeps its colors.
        let c = soften(image::RgbImage::from_pixel(W, 90, image::Rgb([90, 90, 90])), true).pixels()[0];
        assert_eq!(c.g(), 90);
    }

    #[test]
    fn landscape_stands_in_without_a_wallpaper() {
        for dark in [false, true] {
            let img = soften(landscape(dark), dark);
            assert_eq!(img.resolution(), [W as usize, 100]);
        }
        assert!(load(Path::new("/no/such/wallpaper.png")).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_gnome_slideshows() {
        let xml = "<background><static><duration>3600</duration><file>/usr/share/a day.jpg</file></static></background>";
        assert_eq!(first_file(xml), Some(PathBuf::from("/usr/share/a day.jpg")));
        assert_eq!(first_file("<background/>"), None);
    }
}
