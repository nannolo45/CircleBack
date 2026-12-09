//! Colors, fonts and painted glyphs for the CircleBack look.
//!
//! Everything is flat fills and 1 px strokes so it costs nothing to draw.
//! Dark and light palettes follow the approved mockups; the accent is a setting.

use egui::{Color32, Pos2, Rect, Stroke, Theme, vec2};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum ThemeChoice {
    #[default]
    System,
    Dark,
    Light,
}

impl ThemeChoice {
    pub const ALL: [ThemeChoice; 3] = [ThemeChoice::System, ThemeChoice::Dark, ThemeChoice::Light];

    pub fn label(self) -> &'static str {
        match self {
            ThemeChoice::System => "Match Windows",
            ThemeChoice::Dark => "Dark",
            ThemeChoice::Light => "Light",
        }
    }

    pub fn preference(self) -> egui::ThemePreference {
        match self {
            ThemeChoice::System => egui::ThemePreference::System,
            ThemeChoice::Dark => egui::ThemePreference::Dark,
            ThemeChoice::Light => egui::ThemePreference::Light,
        }
    }
}

/// Accent colors offered in the menu: (name, on dark, on light).
// One scale for the whole UI. Text sizes, in points:
/// Uppercase section labels and tiny badges.
pub const TEXT_XS: f32 = 10.5;
/// Hints, metadata, captions, key labels.
pub const TEXT_S: f32 = 11.5;
/// Everything else: rows, menus, buttons, labels.
pub const TEXT_M: f32 = 13.0;
/// Section headings.
pub const TEXT_L: f32 = 15.0;
/// Window and page titles.
pub const TEXT_XL: f32 = 18.0;

/// Spacing scale, in points: gaps between things and margins.
pub const SP_XS: f32 = 4.0;
pub const SP_S: f32 = 8.0;
pub const SP_M: f32 = 12.0;
pub const SP_L: f32 = 16.0;
pub const SP_XL: f32 = 24.0;

/// Corner radius of controls (buttons, fields, menu items) and of windows.
pub const RADIUS: u8 = 6;
pub const RADIUS_WINDOW: u8 = 10;

pub const ACCENTS: [(&str, [u8; 3], [u8; 3]); 4] = [
    ("Teal", [46, 196, 182], [15, 143, 131]),
    ("Amber", [245, 158, 66], [196, 104, 14]),
    ("Blue", [106, 169, 255], [43, 111, 214]),
    ("Violet", [192, 132, 252], [139, 79, 209]),
];

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub accent: Color32,
    /// Tab strip / title bar.
    pub tabbar: Color32,
    /// Toolbar, active tab.
    pub chrome: Color32,
    pub sidebar: Color32,
    /// Columns background.
    pub bg: Color32,
    /// Background of the column with keyboard focus.
    pub focus_bg: Color32,
    /// Text fields (breadcrumb, search).
    pub field: Color32,
    pub border: Color32,
    pub divider: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub hover: Color32,
    /// Text on the selected row of the focused column.
    pub sel_text: Color32,
}

impl Palette {
    pub fn new(dark: bool, accent_idx: usize) -> Self {
        let (_, d, l) = ACCENTS[accent_idx.min(ACCENTS.len() - 1)];
        let rgb = |c: [u8; 3]| Color32::from_rgb(c[0], c[1], c[2]);
        let hex = |v: u32| Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
        if dark {
            Self {
                dark,
                accent: rgb(d),
                tabbar: hex(0x0f1114),
                chrome: hex(0x1c1f24),
                sidebar: hex(0x131518),
                bg: hex(0x181a1e),
                focus_bg: hex(0x1b1e22),
                field: hex(0x14161a),
                border: hex(0x2a2d33),
                divider: hex(0x24272c),
                text: hex(0xe6e8eb),
                muted: hex(0x8b919a),
                faint: hex(0x5a6069),
                hover: Color32::from_white_alpha(10),
                sel_text: Color32::WHITE,
            }
        } else {
            Self {
                dark,
                accent: rgb(l),
                tabbar: hex(0xe8ebee),
                chrome: hex(0xf6f7f8),
                sidebar: hex(0xf3f4f6),
                bg: hex(0xffffff),
                focus_bg: hex(0xfbfcfc),
                field: hex(0xffffff),
                border: hex(0xdcdfe3),
                divider: hex(0xe6e8eb),
                text: hex(0x1d2025),
                muted: hex(0x5f6670),
                faint: hex(0xa3a9b1),
                hover: Color32::from_black_alpha(10),
                sel_text: hex(0x0d1514),
            }
        }
    }

    pub fn of(ctx: &egui::Context, accent_idx: usize) -> Self {
        Self::new(ctx.theme() == Theme::Dark, accent_idx)
    }

    /// The accent at some opacity, pre-blended for egui's premultiplied colors.
    pub fn tint(&self, alpha: f32) -> Color32 {
        let a = if self.dark { alpha } else { alpha * 0.75 };
        Color32::from_rgba_unmultiplied(
            self.accent.r(),
            self.accent.g(),
            self.accent.b(),
            (a * 255.0) as u8,
        )
    }

    /// Fill of the selected row in the focused column.
    pub fn sel_fill(&self) -> Color32 {
        self.tint(0.34)
    }

    /// Fill of the open folder in the other columns (the "lit-up path").
    pub fn path_fill(&self) -> Color32 {
        self.tint(0.15)
    }

    fn visuals(&self) -> egui::Visuals {
        let mut v = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        v.panel_fill = self.bg;
        v.window_fill = self.chrome;
        v.extreme_bg_color = self.field;
        v.faint_bg_color = self.chrome;
        v.hyperlink_color = self.accent;
        v.selection.bg_fill = self.tint(0.4);
        v.selection.stroke = Stroke::new(1.0, self.sel_text);
        v.window_stroke = Stroke::new(1.0, self.border);
        v.window_corner_radius = 8.into();
        v.menu_corner_radius = 8.into();
        v.override_text_color = None;
        let w = &mut v.widgets;
        w.noninteractive.bg_stroke = Stroke::new(1.0, self.border);
        w.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        w.noninteractive.bg_fill = self.bg;
        w.noninteractive.weak_bg_fill = self.chrome;
        for (wv, fill) in [
            (&mut w.inactive, self.field),
            (&mut w.hovered, self.hover_solid()),
            (&mut w.active, self.tint(0.3)),
            (&mut w.open, self.hover_solid()),
        ] {
            wv.corner_radius = 6.into();
            wv.bg_fill = fill;
            wv.weak_bg_fill = fill;
        }
        // Buttons look like buttons and checkboxes have a visible box;
        // menus take the fill and outline away again (egui's menu style).
        w.inactive.weak_bg_fill = self.hover_solid();
        w.inactive.bg_stroke = Stroke::new(1.0, self.border);
        w.inactive.fg_stroke = Stroke::new(1.0, self.text);
        w.hovered.bg_stroke = Stroke::new(1.0, self.faint);
        w.hovered.fg_stroke = Stroke::new(1.5, self.text);
        w.active.bg_stroke = Stroke::new(1.0, self.accent);
        for wv in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            wv.corner_radius = RADIUS.into();
            wv.expansion = 0.0;
        }
        v.window_corner_radius = RADIUS_WINDOW.into();
        v.menu_corner_radius = RADIUS_WINDOW.into();
        v.slider_trailing_fill = true;
        v
    }

    pub fn hover_solid(&self) -> Color32 {
        if self.dark {
            Color32::from_rgb(0x2a, 0x2e, 0x35)
        } else {
            Color32::from_rgb(0xe9, 0xec, 0xef)
        }
    }
}

/// Install both palettes so egui can follow the system theme by itself.
pub fn apply(ctx: &egui::Context, choice: ThemeChoice, accent_idx: usize) {
    ctx.set_visuals_of(Theme::Dark, Palette::new(true, accent_idx).visuals());
    ctx.set_visuals_of(Theme::Light, Palette::new(false, accent_idx).visuals());
    ctx.options_mut(|o| o.theme_preference = choice.preference());
}

/// Use Segoe UI (the Windows UI font) when it's there; egui's bundled fonts
/// stay as fallback for anything it lacks.
pub fn load_fonts(ctx: &egui::Context) {
    if !cfg!(windows) {
        return;
    }
    let dir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "C:\\Windows".into())
        .join("Fonts");
    let Ok(bytes) = std::fs::read(dir.join("segoeui.ttf")) else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "segoe".to_owned(),
        std::sync::Arc::new(egui::FontData::from_owned(bytes)),
    );
    if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        list.insert(0, "segoe".to_owned());
    }
    ctx.set_fonts(fonts);
}

/// Line-art glyphs drawn on a 16×16 grid, like the mockups' icons.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glyph {
    Back,
    Forward,
    Up,
    NewFolder,
    Cut,
    Copy,
    Paste,
    Rename,
    Delete,
    Columns,
    Details,
    Grid,
    Split,
    Preview,
    Search,
    More,
    Close,
    Plus,
    Home,
    Views,
    Drive,
    Chevron,
    ChevronDown,
    Minimize,
    Maximize,
    Restore,
    Desktop,
    Download,
    Document,
    Picture,
    Music,
    Video,
    Clock,
    Star,
    StarFilled,
    Check,
    Gear,
    ArrowUp,
    ArrowDown,
    Terminal,
    Info,
    Eye,
}

pub fn paint_glyph(p: &egui::Painter, rect: Rect, g: Glyph, color: Color32) {
    let s = rect.width().min(rect.height()) / 16.0;
    let o = rect.center() - vec2(8.0, 8.0) * s;
    let pt = |x: f32, y: f32| -> Pos2 { o + vec2(x, y) * s };
    let stroke = Stroke::new(1.4_f32.max(s * 1.25), color);
    let line = |pts: &[(f32, f32)]| {
        let v: Vec<Pos2> = pts.iter().map(|&(x, y)| pt(x, y)).collect();
        p.add(egui::Shape::line(v, stroke));
    };
    let rect_at = |x0: f32, y0: f32, x1: f32, y1: f32, r: f32| {
        p.rect_stroke(
            Rect::from_min_max(pt(x0, y0), pt(x1, y1)),
            r * s,
            stroke,
            egui::StrokeKind::Middle,
        );
    };
    match g {
        Glyph::Back => line(&[(10.0, 3.0), (5.0, 8.0), (10.0, 13.0)]),
        Glyph::Forward => line(&[(6.0, 3.0), (11.0, 8.0), (6.0, 13.0)]),
        Glyph::Up => line(&[(3.0, 10.5), (8.0, 5.5), (13.0, 10.5)]),
        Glyph::Chevron => line(&[(6.0, 4.0), (10.0, 8.0), (6.0, 12.0)]),
        Glyph::ChevronDown => line(&[(4.0, 6.0), (8.0, 10.0), (12.0, 6.0)]),
        Glyph::NewFolder => {
            line(&[
                (2.0, 4.5),
                (6.0, 4.5),
                (7.5, 6.0),
                (14.0, 6.0),
                (14.0, 12.5),
                (2.0, 12.5),
                (2.0, 4.5),
            ]);
            line(&[(8.0, 7.5), (8.0, 11.0)]);
            line(&[(6.25, 9.25), (9.75, 9.25)]);
        }
        Glyph::Cut => {
            p.circle_stroke(pt(5.0, 11.5), 1.8 * s, stroke);
            p.circle_stroke(pt(11.0, 11.5), 1.8 * s, stroke);
            line(&[(6.2, 10.0), (11.0, 2.0)]);
            line(&[(9.8, 10.0), (5.0, 2.0)]);
        }
        Glyph::Copy => {
            rect_at(5.0, 5.0, 13.0, 13.0, 1.5);
            line(&[(3.0, 11.0), (3.0, 3.0), (11.0, 3.0)]);
        }
        Glyph::Paste => {
            rect_at(3.5, 3.0, 12.5, 14.0, 1.5);
            rect_at(6.0, 2.0, 10.0, 4.5, 1.0);
        }
        Glyph::Rename => line(&[
            (3.0, 13.0),
            (3.8, 10.0),
            (11.0, 2.8),
            (13.2, 5.0),
            (6.0, 12.2),
            (3.0, 13.0),
        ]),
        Glyph::Delete => {
            line(&[(2.5, 4.0), (13.5, 4.0)]);
            line(&[(6.0, 4.0), (6.0, 2.5), (10.0, 2.5), (10.0, 4.0)]);
            line(&[(4.0, 4.0), (4.8, 13.5), (11.2, 13.5), (12.0, 4.0)]);
        }
        Glyph::Columns => {
            rect_at(1.5, 3.0, 5.5, 13.0, 1.0);
            rect_at(6.0, 3.0, 10.0, 13.0, 1.0);
            rect_at(10.5, 3.0, 14.5, 13.0, 1.0);
        }
        Glyph::Details => {
            for y in [4.0, 8.0, 12.0] {
                line(&[(2.0, y), (14.0, y)]);
            }
        }
        Glyph::Grid => {
            rect_at(2.0, 2.5, 7.0, 7.5, 1.0);
            rect_at(9.0, 2.5, 14.0, 7.5, 1.0);
            rect_at(2.0, 9.0, 7.0, 14.0, 1.0);
            rect_at(9.0, 9.0, 14.0, 14.0, 1.0);
        }
        Glyph::Split => {
            rect_at(1.5, 3.0, 14.5, 13.0, 1.5);
            line(&[(8.0, 3.0), (8.0, 13.0)]);
        }
        Glyph::Preview => {
            rect_at(1.5, 3.0, 14.5, 13.0, 1.5);
            line(&[(10.0, 3.0), (10.0, 13.0)]);
        }
        Glyph::Search => {
            p.circle_stroke(pt(7.0, 7.0), 4.5 * s, stroke);
            line(&[(10.5, 10.5), (14.0, 14.0)]);
        }
        Glyph::More => {
            for x in [3.5, 8.0, 12.5] {
                p.circle_filled(pt(x, 8.0), 1.3 * s, color);
            }
        }
        Glyph::Terminal => {
            rect_at(1.5, 2.5, 14.5, 13.5, 1.5);
            line(&[(4.0, 6.0), (6.5, 8.0), (4.0, 10.0)]);
            line(&[(8.0, 10.5), (11.5, 10.5)]);
        }
        Glyph::Info => {
            p.circle_stroke(pt(8.0, 8.0), 6.2 * s, stroke);
            line(&[(8.0, 7.0), (8.0, 11.5)]);
            p.circle_filled(pt(8.0, 4.8), 0.9 * s, color);
        }
        Glyph::Eye => {
            line(&[(1.5, 8.0), (4.0, 5.0), (8.0, 3.8), (12.0, 5.0), (14.5, 8.0), (12.0, 11.0), (8.0, 12.2), (4.0, 11.0), (1.5, 8.0)]);
            p.circle_stroke(pt(8.0, 8.0), 2.2 * s, stroke);
        }
        Glyph::Check => line(&[(3.0, 8.5), (6.5, 12.0), (13.0, 4.5)]),
        Glyph::ArrowUp => {
            line(&[(8.0, 13.5), (8.0, 2.5)]);
            line(&[(4.0, 6.5), (8.0, 2.5), (12.0, 6.5)]);
        }
        Glyph::ArrowDown => {
            line(&[(8.0, 2.5), (8.0, 13.5)]);
            line(&[(4.0, 9.5), (8.0, 13.5), (12.0, 9.5)]);
        }
        Glyph::Gear => {
            p.circle_stroke(pt(8.0, 8.0), 2.2 * s, stroke);
            p.circle_stroke(pt(8.0, 8.0), 4.6 * s, stroke);
            for k in 0..8 {
                let a = k as f32 * std::f32::consts::FRAC_PI_4;
                let (sx, sy) = (a.cos(), a.sin());
                p.line_segment(
                    [pt(8.0 + sx * 4.6, 8.0 + sy * 4.6), pt(8.0 + sx * 6.8, 8.0 + sy * 6.8)],
                    Stroke::new(stroke.width * 1.6, color),
                );
            }
        }
        Glyph::Close => {
            line(&[(4.0, 4.0), (12.0, 12.0)]);
            line(&[(12.0, 4.0), (4.0, 12.0)]);
        }
        Glyph::Plus => {
            line(&[(8.0, 3.0), (8.0, 13.0)]);
            line(&[(3.0, 8.0), (13.0, 8.0)]);
        }
        Glyph::Clock => {
            p.circle_stroke(pt(8.0, 8.0), 5.8 * s, stroke);
            line(&[(8.0, 4.8), (8.0, 8.0), (10.6, 9.6)]);
        }
        Glyph::Star | Glyph::StarFilled => {
            let pts: Vec<Pos2> = (0..10)
                .map(|k| {
                    let a = std::f32::consts::PI * (k as f32 / 5.0) - std::f32::consts::FRAC_PI_2;
                    let r = if k % 2 == 0 { 6.3 } else { 2.7 };
                    pt(8.0 + r * a.cos(), 8.6 + r * a.sin())
                })
                .collect();
            if g == Glyph::StarFilled {
                p.add(egui::Shape::convex_polygon(vec![pts[0], pts[1], pts[9]], color, Stroke::NONE));
                for k in [1usize, 3, 5, 7, 9] {
                    p.add(egui::Shape::convex_polygon(vec![pts[k], pts[(k + 1) % 10], pts[(k + 2) % 10]], color, Stroke::NONE));
                }
                p.add(egui::Shape::convex_polygon(vec![pts[1], pts[3], pts[5], pts[7], pts[9]], color, Stroke::NONE));
            } else {
                let mut v = pts.clone();
                v.push(pts[0]);
                p.add(egui::Shape::line(v, stroke));
            }
        }
        Glyph::Home => line(&[
            (2.5, 7.5),
            (8.0, 3.0),
            (13.5, 7.5),
            (13.5, 13.0),
            (2.5, 13.0),
            (2.5, 7.5),
        ]),
        Glyph::Views => {
            rect_at(2.0, 3.0, 7.0, 7.0, 1.0);
            rect_at(9.0, 3.0, 14.0, 7.0, 1.0);
            rect_at(2.0, 9.0, 7.0, 13.0, 1.0);
            rect_at(9.0, 9.0, 14.0, 13.0, 1.0);
        }
        Glyph::Drive => {
            rect_at(2.0, 5.0, 14.0, 11.0, 1.5);
            p.circle_filled(pt(11.5, 8.0), 0.9 * s, color);
        }
        Glyph::Minimize => line(&[(3.0, 8.0), (13.0, 8.0)]),
        Glyph::Maximize => rect_at(3.5, 3.5, 12.5, 12.5, 0.5),
        Glyph::Desktop => {
            rect_at(2.0, 3.0, 14.0, 11.0, 1.0);
            line(&[(8.0, 11.0), (8.0, 13.5)]);
            line(&[(5.0, 13.5), (11.0, 13.5)]);
        }
        Glyph::Download => {
            line(&[(8.0, 2.5), (8.0, 10.0)]);
            line(&[(4.5, 6.5), (8.0, 10.0), (11.5, 6.5)]);
            line(&[(3.0, 13.0), (13.0, 13.0)]);
        }
        Glyph::Document => {
            line(&[(4.0, 2.0), (10.0, 2.0), (12.5, 4.5), (12.5, 14.0), (4.0, 14.0), (4.0, 2.0)]);
            line(&[(6.0, 7.5), (10.5, 7.5)]);
            line(&[(6.0, 10.5), (10.5, 10.5)]);
        }
        Glyph::Picture => {
            rect_at(2.0, 3.0, 14.0, 13.0, 1.5);
            line(&[(2.5, 11.5), (6.0, 8.0), (9.0, 11.0), (11.0, 9.0), (13.5, 11.5)]);
            p.circle_filled(pt(10.5, 6.0), 1.2 * s, color);
        }
        Glyph::Music => {
            p.circle_stroke(pt(5.5, 12.0), 1.8 * s, stroke);
            p.circle_stroke(pt(11.0, 10.5), 1.8 * s, stroke);
            line(&[(7.3, 12.0), (7.3, 3.5), (12.8, 2.3), (12.8, 10.5)]);
        }
        Glyph::Video => {
            rect_at(2.0, 3.5, 14.0, 12.5, 1.5);
            p.add(egui::Shape::convex_polygon(
                vec![pt(6.5, 5.5), pt(10.8, 8.0), pt(6.5, 10.5)],
                color,
                Stroke::NONE,
            ));
        }
        Glyph::Restore => {
            rect_at(3.5, 5.5, 10.5, 12.5, 0.5);
            line(&[(5.5, 5.5), (5.5, 3.5), (12.5, 3.5), (12.5, 10.5), (10.5, 10.5)]);
        }
    }
}

/// Colors that can be given to folders: (name, color).
pub const FOLDER_COLORS: [(&str, [u8; 3]); 8] = [
    ("Red", [229, 83, 75]),
    ("Orange", [240, 136, 62]),
    ("Green", [63, 185, 80]),
    ("Teal", [46, 196, 182]),
    ("Blue", [79, 140, 255]),
    ("Purple", [163, 113, 247]),
    ("Pink", [247, 120, 186]),
    ("Gray", [139, 148, 158]),
];

pub fn folder_color(idx: Option<u8>) -> Color32 {
    match idx.and_then(|k| FOLDER_COLORS.get(k as usize)) {
        Some((_, c)) => Color32::from_rgb(c[0], c[1], c[2]),
        None => Color32::from_rgb(232, 184, 76),
    }
}

/// Glyph and color for a special folder in the sidebar.
pub fn special_glyph(s: crate::shell::Special) -> (Glyph, Color32) {
    use crate::shell::Special as S;
    match s {
        S::Home => (Glyph::Home, Color32::from_rgb(139, 148, 158)),
        S::Desktop => (Glyph::Desktop, Color32::from_rgb(79, 140, 255)),
        S::Documents => (Glyph::Document, Color32::from_rgb(86, 164, 224)),
        S::Downloads => (Glyph::Download, Color32::from_rgb(63, 185, 80)),
        S::Pictures => (Glyph::Picture, Color32::from_rgb(229, 115, 159)),
        S::Music => (Glyph::Music, Color32::from_rgb(240, 136, 62)),
        S::Videos => (Glyph::Video, Color32::from_rgb(163, 113, 247)),
    }
}

/// A folder shape in `color`, optionally with a small glyph on it.
pub fn paint_folder(p: &egui::Painter, r: Rect, color: Color32, emblem: Option<Glyph>, dim: bool) {
    let a = if dim { 0.5 } else { 1.0 };
    let col = color.gamma_multiply(a);
    let s = r.width() / 14.0;
    let tab = Rect::from_min_size(r.min + vec2(0.0, 1.5 * s), vec2(6.0 * s, 3.0 * s));
    p.rect_filled(tab, 1.5 * s, col);
    let body = Rect::from_min_max(r.min + vec2(0.0, 3.0 * s), r.max - vec2(0.0, 1.0 * s));
    p.rect_filled(body, 1.5 * s, col);
    if let Some(g) = emblem {
        let e = Rect::from_center_size(body.center() + vec2(0.0, 0.5 * s), vec2(body.height() * 0.78, body.height() * 0.78));
        paint_glyph(p, e, g, Color32::from_black_alpha((150.0 * a) as u8));
    }
}

/// The CircleBack logo (assets/icon/circleback.svg): a teal folder with a
/// "go into" chevron, painted on the svg's 64-unit grid scaled into `r`.
/// Brand colors are fixed so it matches the .exe icon whatever the accent.
pub fn paint_logo(p: &egui::Painter, r: Rect) {
    let s = r.width().min(r.height()) / 64.0;
    let o = r.center() - vec2(32.0, 32.0) * s;
    let pt = |x: f32, y: f32| o + vec2(x, y) * s;
    let rr = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::from_min_max(pt(x0, y0), pt(x1, y1));
    let back = Color32::from_rgb(0x0f, 0x8f, 0x83);
    let front = Color32::from_rgb(0x2e, 0xc4, 0xb6);
    let ink = Color32::from_rgb(0x0f, 0x11, 0x14);
    let rad = 5.0 * s;
    p.rect_filled(rr(4.0, 10.0, 27.0, 30.0), rad, back);
    p.rect_filled(rr(4.0, 16.0, 60.0, 55.0), rad, back);
    p.rect_filled(rr(4.0, 18.0, 60.0, 55.0), rad, front);
    let w = 6.0 * s;
    let pts = [pt(27.0, 27.0), pt(36.0, 36.0), pt(27.0, 45.0)];
    p.add(egui::Shape::line(pts.to_vec(), Stroke::new(w, ink)));
    for q in pts {
        p.circle_filled(q, w * 0.5, ink);
    }
}
