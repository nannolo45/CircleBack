//! The CircleBack mark (a folder with a "go into" chevron), drawn in the
//! style of the current design and in its accent color.
//!
//! One description of the shapes feeds three outputs: the egui painter (title
//! bar), a small anti-aliased rasterizer (window and taskbar icon) and SVG (the
//! Linux launcher icon, which GNOME reads from the icon theme).
//! Everything is on a 64-unit grid, like assets/icon/circleback.svg, which is
//! the Classic look with the teal accent and stays the installed icon.

use crate::theme::{Look, on_color};
use egui::{Color32, Rect, Stroke, vec2};

#[derive(Clone, Debug)]
enum Prim {
    /// x0, y0, x1, y1, corner radius.
    Rect([f32; 4], f32, Color32),
    /// A polyline with round joins and caps.
    Line(Vec<[f32; 2]>, f32, Color32),
}

/// The shapes of the mark for a design and accent, back to front.
fn prims(look: Look, accent: Color32) -> Vec<Prim> {
    let shade = |c: Color32, f: f32| {
        Color32::from_rgb((c.r() as f32 * f) as u8, (c.g() as f32 * f) as u8, (c.b() as f32 * f) as u8)
    };
    let back = shade(accent, 0.72);
    let mix = |c: Color32, t: f32| c.lerp_to_gamma(Color32::WHITE, t);
    let ink = on_color(accent);
    let chevron = |w: f32| Prim::Line(vec![[27.0, 27.0], [36.0, 36.0], [27.0, 45.0]], w, ink);
    match look {
        // Two-tone folder with soft corners, as in the original icon.
        Look::Classic => vec![
            Prim::Rect([4.0, 10.0, 27.0, 30.0], 5.0, back),
            Prim::Rect([4.0, 16.0, 60.0, 55.0], 5.0, back),
            Prim::Rect([4.0, 18.0, 60.0, 55.0], 5.0, accent),
            chevron(6.0),
        ],
        // International style: a white sheet, square corners, one flat
        // color and a heavy black rule.
        Look::Swiss => vec![
            Prim::Rect([2.0, 2.0, 62.0, 62.0], 2.0, Color32::WHITE),
            Prim::Rect([10.0, 13.0, 27.0, 22.0], 0.0, accent),
            Prim::Rect([10.0, 18.0, 54.0, 46.0], 0.0, accent),
            Prim::Rect([10.0, 49.0, 54.0, 53.0], 0.0, Color32::from_rgb(0x11, 0x11, 0x11)),
            Prim::Line(vec![[27.0, 25.0], [34.5, 32.0], [27.0, 39.0]], 5.0, ink),
        ],
        // Windows 11: generous rounding, a lighter front sheet, thinner stroke.
        Look::Fluent => vec![
            Prim::Rect([4.0, 9.0, 28.0, 30.0], 8.0, back),
            Prim::Rect([4.0, 15.0, 60.0, 56.0], 8.0, back),
            Prim::Rect([4.0, 20.0, 60.0, 56.0], 8.0, accent),
            Prim::Line(vec![[28.0, 29.5], [35.5, 37.5], [28.0, 45.5]], 4.5, ink),
        ],
        // Glass: rounded, with light along the top of the front sheet.
        Look::Glass => vec![
            Prim::Rect([4.0, 9.0, 28.0, 30.0], 7.0, back),
            Prim::Rect([4.0, 15.0, 60.0, 56.0], 9.0, back),
            Prim::Rect([4.0, 19.0, 60.0, 56.0], 9.0, mix(accent, 0.55)),
            Prim::Rect([4.0, 21.0, 60.0, 56.0], 9.0, accent),
            Prim::Line(vec![[28.0, 30.5], [35.5, 38.5], [28.0, 46.5]], 5.0, ink),
        ],
        // Bento: the folder sits on its own dark tile, like every panel.
        Look::Bento => vec![
            Prim::Rect([1.0, 1.0, 63.0, 63.0], 15.0, Color32::from_rgb(0x1b, 0x1d, 0x1b)),
            Prim::Rect([12.0, 16.0, 29.0, 30.0], 4.0, back),
            Prim::Rect([12.0, 20.0, 52.0, 49.0], 4.0, back),
            Prim::Rect([12.0, 23.0, 52.0, 49.0], 4.0, accent),
            Prim::Line(vec![[29.0, 30.0], [35.0, 36.0], [29.0, 42.0]], 5.0, ink),
        ],
    }
}

/// Paints the mark into `r` (square, centered).
#[allow(dead_code)]
pub fn paint(p: &egui::Painter, r: Rect, look: Look, accent: Color32) {
    let s = r.width().min(r.height()) / 64.0;
    let o = r.center() - vec2(32.0, 32.0) * s;
    let pt = |x: f32, y: f32| o + vec2(x, y) * s;
    for prim in prims(look, accent) {
        match prim {
            Prim::Rect([x0, y0, x1, y1], rad, c) => {
                p.rect_filled(Rect::from_min_max(pt(x0, y0), pt(x1, y1)), rad * s, c);
            }
            Prim::Line(pts, w, c) => {
                let pts: Vec<_> = pts.iter().map(|q| pt(q[0], q[1])).collect();
                p.add(egui::Shape::line(pts.clone(), Stroke::new(w * s, c)));
                for q in pts {
                    p.circle_filled(q, w * s * 0.5, c);
                }
            }
        }
    }
}

/// Signed distance from (x, y) to a primitive (negative inside).
fn dist(prim: &Prim, x: f32, y: f32) -> f32 {
    match prim {
        Prim::Rect([x0, y0, x1, y1], rad, _) => {
            let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
            let (hx, hy) = ((x1 - x0) / 2.0 - rad, (y1 - y0) / 2.0 - rad);
            let (qx, qy) = ((x - cx).abs() - hx, (y - cy).abs() - hy);
            let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            out + qx.max(qy).min(0.0) - rad
        }
        Prim::Line(pts, w, _) => {
            let mut d = f32::MAX;
            for seg in pts.windows(2) {
                let ([ax, ay], [bx, by]) = (seg[0], seg[1]);
                let (dx, dy) = (bx - ax, by - ay);
                let t = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                d = d.min(((x - ax - t * dx).powi(2) + (y - ay - t * dy).powi(2)).sqrt());
            }
            d - w / 2.0
        }
    }
}

/// The mark as straight (non-premultiplied) RGBA pixels, `size` x `size`.
pub fn rgba(look: Look, accent: Color32, size: u32) -> Vec<u8> {
    let prims = prims(look, accent);
    let n = 4; // 4x4 samples a pixel
    let scale = 64.0 / size as f32;
    let mut out = vec![0u8; (size * size * 4) as usize];
    for py in 0..size {
        for px in 0..size {
            // Premultiplied sum over the samples.
            let mut acc = [0f32; 4];
            for sy in 0..n {
                for sx in 0..n {
                    let x = (px as f32 + (sx as f32 + 0.5) / n as f32) * scale;
                    let y = (py as f32 + (sy as f32 + 0.5) / n as f32) * scale;
                    let mut c = [0f32; 4];
                    for prim in &prims {
                        if dist(prim, x, y) <= 0.0 {
                            let col = match prim {
                                Prim::Rect(.., col) | Prim::Line(.., col) => *col,
                            };
                            c = [col.r() as f32, col.g() as f32, col.b() as f32, 255.0];
                        }
                    }
                    for k in 0..4 {
                        acc[k] += c[k];
                    }
                }
            }
            let a = acc[3] / (n * n) as f32;
            let i = ((py * size + px) * 4) as usize;
            if a > 0.0 {
                for k in 0..3 {
                    out[i + k] = (acc[k] / acc[3] * 255.0).round().min(255.0) as u8;
                }
            }
            out[i + 3] = a.round() as u8;
        }
    }
    out
}

/// The mark as an SVG document.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn svg(look: Look, accent: Color32) -> String {
    let hex = |c: Color32| format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
    let mut s = String::from(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\" viewBox=\"0 0 64 64\">\n",
    );
    for prim in prims(look, accent) {
        match prim {
            Prim::Rect([x0, y0, x1, y1], rad, c) => s += &format!(
                "  <rect x=\"{x0}\" y=\"{y0}\" width=\"{}\" height=\"{}\" rx=\"{rad}\" fill=\"{}\"/>\n",
                x1 - x0,
                y1 - y0,
                hex(c)
            ),
            Prim::Line(pts, w, c) => {
                let d: Vec<String> = pts.iter().map(|q| format!("{} {}", q[0], q[1])).collect();
                s += &format!(
                    "  <path d=\"M{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{w}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>\n",
                    d.join(" L"),
                    hex(c)
                );
            }
        }
    }
    s + "</svg>\n"
}

/// An .ico file (PNG images at the usual sizes) of the mark.
#[cfg(windows)]
pub fn ico(look: Look, accent: Color32) -> Vec<u8> {
    let sizes = [16u32, 24, 32, 48, 64, 256];
    let pngs: Vec<Vec<u8>> = sizes.iter().map(|&px| png(look, accent, px)).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (px, data) in sizes.iter().zip(&pngs) {
        let d = if *px >= 256 { 0 } else { *px as u8 };
        out.extend_from_slice(&[d, d, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for d in pngs {
        out.extend_from_slice(&d);
    }
    out
}

/// A PNG of the mark (for the Windows icon handle).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn png(look: Look, accent: Color32, size: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let img = image::RgbaImage::from_raw(size, size, rgba(look, accent, size)).expect("size");
    let _ = img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png);
    out
}

/// Shows the mark for this design and accent as the window and taskbar icon,
/// and on Linux as the launcher icon too (GNOME takes the dock icon from the
/// icon theme, never from the window, so a user-level icon overrides the
/// installed one: it lives in ~/.local/share/icons/hicolor).
pub fn apply(ctx: &egui::Context, hwnd: Option<isize>, look: Look, accent: Color32) {
    #[cfg(windows)]
    if let Some(h) = hwnd {
        crate::shell::set_window_icons(h, &|px| png(look, accent, px));
        // A pinned taskbar button and the Start menu show the shortcut's
        // icon, not the window's: point CircleBack's shortcuts at an .ico in
        // these colors.
        let ico = ico(look, accent);
        std::thread::spawn(move || crate::install::set_shortcut_icons(&ico));
        return;
    }
    let _ = hwnd;
    let size = 64;
    ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(std::sync::Arc::new(egui::IconData {
        rgba: rgba(look, accent, size),
        width: size,
        height: size,
    }))));
    #[cfg(target_os = "linux")]
    write_theme_icon(&svg(look, accent));
}

/// Classic in teal: the installed icon (assets/icon/circleback.svg).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn default_svg() -> String {
    svg(Look::Classic, Color32::from_rgb(0x2e, 0xc4, 0xb6))
}

#[cfg(target_os = "linux")]
fn write_theme_icon(svg: &str) {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".local/share")));
    let Some(base) = base else { return };
    let hicolor = base.join("icons/hicolor");
    let dir = hicolor.join("scalable/apps");
    let file = dir.join("io.github.nannolo45.CircleBack.svg");
    match std::fs::read_to_string(&file) {
        Ok(old) if old == svg => return,
        // The default mark comes with the install; don't add a copy of it.
        Err(_) if svg == default_svg() => return,
        _ => {}
    }
    if std::fs::create_dir_all(&dir).is_err() || std::fs::write(&file, svg).is_err() {
        return;
    }
    // A newer directory than its icon cache makes GTK and GNOME Shell rescan.
    let now = std::fs::FileTimes::new().set_modified(std::time::SystemTime::now());
    if let Ok(f) = std::fs::File::open(&hicolor) {
        let _ = f.set_times(now);
    }
    // Refresh a cache only if there is one (install.sh may have made it).
    if !hicolor.join("icon-theme.cache").exists() {
        return;
    }
    let _ = std::process::Command::new("gtk-update-icon-cache")
        .args(["-q", "-t"])
        .arg(&hicolor)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The installed icons are generated from this module; regenerate them
    /// (CIRCLEBACK_WRITE_ICON=1 cargo test logo) if this fails.
    #[test]
    fn installed_svg_is_the_default_mark() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon/circleback.svg");
        if std::env::var_os("CIRCLEBACK_WRITE_ICON").is_some() {
            std::fs::write(path, default_svg()).unwrap();
        }
        // Git may check it out with CRLF line ends on Windows.
        assert_eq!(std::fs::read_to_string(path).unwrap().replace("\r\n", "\n"), default_svg());
    }

    /// Writes every design x accent as an SVG to the directory in
    /// CIRCLEBACK_LOGO_SHEET, for a contact sheet.
    #[test]
    fn sheet() {
        let Some(dir) = std::env::var_os("CIRCLEBACK_LOGO_SHEET") else { return };
        for look in Look::ALL {
            for (name, d, _) in crate::theme::ACCENTS {
                let c = Color32::from_rgb(d[0], d[1], d[2]);
                std::fs::write(std::path::Path::new(&dir).join(format!("{}-{name}.svg", look.label())), svg(look, c)).unwrap();
                let img = image::RgbaImage::from_raw(64, 64, rgba(look, c, 64)).unwrap();
                img.save(std::path::Path::new(&dir).join(format!("{}-{name}.png", look.label()))).unwrap();
            }
        }
    }

    #[test]
    fn classic_teal_matches_the_installed_icon() {
        let svg = svg(Look::Classic, Color32::from_rgb(0x2e, 0xc4, 0xb6));
        assert!(svg.contains("#2ec4b6"));
        let px = rgba(Look::Classic, Color32::from_rgb(0x2e, 0xc4, 0xb6), 64);
        // Middle of the front sheet, left of the chevron: teal and opaque.
        let i = ((40 * 64 + 12) * 4) as usize;
        assert_eq!(&px[i..i + 4], &[0x2e, 0xc4, 0xb6, 255]);
        // A corner outside the folder: transparent.
        assert_eq!(px[3], 0);
    }
}
