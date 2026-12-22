//! The CircleBack mark: a folder with a return arrow ("let's circle back")
//! in a darker shade of the folder's color. Glass gets its own lit, frosted version; every
//! design colors it with its accent.
//!
//! One description of the shapes feeds three outputs: the egui painter (title
//! bar), a small anti-aliased rasterizer (window and taskbar icon) and SVG (the
//! Linux launcher icon, which GNOME reads from the icon theme).
//! Everything is on a 64-unit grid, like assets/icon/circleback.svg, which is
//! the Classic look with the teal accent and stays the installed icon.

use crate::theme::Look;
use egui::{Color32, Rect, Stroke, vec2};

#[derive(Clone, Debug)]
enum Prim {
    /// x0, y0, x1, y1, corner radius.
    Rect([f32; 4], f32, Color32),
    /// A see-through rectangle (Glass): x0, y0, x1, y1, radius, color, opacity.
    Tint([f32; 4], f32, Color32, f32),
    /// A filled convex polygon.
    Poly(Vec<[f32; 2]>, Color32),
    /// A polyline with round joins and caps.
    Line(Vec<[f32; 2]>, f32, Color32),
}

/// The "let's circle back" arrow: up the right, round the corner, then left
/// into an arrowhead, moved by (dx, dy). Returns the shaft and the head.
fn return_arrow(dx: f32, dy: f32, w: f32, ink: Color32) -> [Prim; 2] {
    let (cx, cy, r) = (34.0 + dx, 36.0 + dy, 9.0f32);
    let mut shaft = vec![[43.0 + dx, 40.5 + dy]];
    for k in 0..=12 {
        let t = std::f32::consts::FRAC_PI_2 * k as f32 / 12.0;
        shaft.push([cx + r * t.cos(), cy - r * t.sin()]);
    }
    shaft.push([21.0 + dx, 27.0 + dy]);
    let head = vec![[26.0 + dx, 19.5 + dy], [18.5 + dx, 27.0 + dy], [26.0 + dx, 34.5 + dy]];
    [Prim::Line(shaft, w, ink), Prim::Line(head, w, ink)]
}

/// The shapes of the mark for a design and accent, back to front: a folder
/// with a "let's circle back" return arrow, drawn a few shades darker than
/// the folder's own color (Tom, 2026-12-22: not black, and narrower).
fn prims(look: Look, accent: Color32) -> Vec<Prim> {
    let shade = |c: Color32, f: f32| {
        Color32::from_rgb((c.r() as f32 * f) as u8, (c.g() as f32 * f) as u8, (c.b() as f32 * f) as u8)
    };
    let back = shade(accent, 0.72);
    let ink = shade(accent, 0.45);
    if look == Look::Glass {
        // Glass: rounder, a lit top edge and a faint sheen on the upper half.
        // Kept mostly opaque so it reads on any wallpaper or taskbar.
        let lit = accent.lerp_to_gamma(Color32::WHITE, 0.5);
        let [shaft, head] = return_arrow(1.0, 8.5, 4.0, ink);
        // See-through, but only a little (Tom: it must stay easy to make out).
        // The back of the folder stays solid; the front sheet, most of the
        // icon, lets about a third of what is behind it through.
        vec![
            Prim::Rect([4.0, 9.0, 28.0, 22.0], 7.0, back),
            Prim::Rect([4.0, 15.0, 60.0, 22.0], 7.0, back),
            Prim::Tint([4.0, 19.0, 60.0, 56.0], 9.0, lit, 0.85),
            Prim::Tint([4.0, 21.0, 60.0, 56.0], 9.0, accent, 0.68),
            Prim::Tint([7.0, 22.5, 57.0, 36.0], 7.0, Color32::WHITE, 0.16),
            shaft,
            head,
        ]
    } else {
        let [shaft, head] = return_arrow(1.0, 6.5, 4.0, ink);
        vec![
            Prim::Rect([4.0, 10.0, 27.0, 30.0], 5.0, back),
            Prim::Rect([4.0, 16.0, 60.0, 55.0], 5.0, back),
            Prim::Rect([4.0, 18.0, 60.0, 55.0], 5.0, accent),
            shaft,
            head,
        ]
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
            Prim::Tint([x0, y0, x1, y1], rad, c, op) => {
                let c = Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (op * 255.0) as u8);
                p.rect_filled(Rect::from_min_max(pt(x0, y0), pt(x1, y1)), rad * s, c);
            }
            Prim::Poly(pts, c) => {
                p.add(egui::Shape::convex_polygon(pts.iter().map(|q| pt(q[0], q[1])).collect(), c, Stroke::NONE));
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
        Prim::Rect([x0, y0, x1, y1], rad, _) | Prim::Tint([x0, y0, x1, y1], rad, ..) => {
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
        Prim::Poly(pts, _) => {
            // Inside when on the same side of every edge (convex polygon).
            let mut sign = 0.0f32;
            for k in 0..pts.len() {
                let ([ax, ay], [bx, by]) = (pts[k], pts[(k + 1) % pts.len()]);
                let c = (bx - ax) * (y - ay) - (by - ay) * (x - ax);
                if sign == 0.0 {
                    sign = c.signum();
                } else if c * sign < 0.0 {
                    return 1.0;
                }
            }
            -1.0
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
                            let (col, op) = match prim {
                                Prim::Rect(.., col) | Prim::Poly(.., col) | Prim::Line(.., col) => (*col, 1.0),
                                Prim::Tint(.., col, op) => (*col, *op),
                            };
                            let src = [col.r() as f32, col.g() as f32, col.b() as f32, 255.0];
                            for k in 0..4 {
                                c[k] = c[k] * (1.0 - op) + src[k] * op;
                            }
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
            Prim::Tint([x0, y0, x1, y1], rad, c, op) => s += &format!(
                "  <rect x=\"{x0}\" y=\"{y0}\" width=\"{}\" height=\"{}\" rx=\"{rad}\" fill=\"{}\" fill-opacity=\"{op}\"/>\n",
                x1 - x0,
                y1 - y0,
                hex(c)
            ),
            Prim::Poly(pts, c) => {
                let d: Vec<String> = pts.iter().map(|q| format!("{},{}", q[0], q[1])).collect();
                s += &format!("  <polygon points=\"{}\" fill=\"{}\"/>\n", d.join(" "), hex(c));
            }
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
