//! Colors, fonts and painted glyphs for the CircleBack look.
//!
//! Everything is flat fills and 1 px strokes so it costs nothing to draw.
//! Dark and light palettes follow the approved mockups; the accent is a setting.

use egui::{Color32, Pos2, Rect, Shape, Stroke, Theme, vec2};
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
            ThemeChoice::System => if cfg!(windows) { tr!("Match Windows") } else { tr!("Match system") },
            ThemeChoice::Dark => tr!("Dark"),
            ThemeChoice::Light => tr!("Light"),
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

/// Accent colors offered in the menu: (name, on dark, on light).
pub const ACCENTS: [(&str, [u8; 3], [u8; 3]); 6] = [
    ("Teal", [46, 196, 182], [15, 143, 131]),
    ("Amber", [245, 158, 66], [196, 104, 14]),
    ("Blue", [106, 169, 255], [43, 111, 214]),
    ("Violet", [192, 132, 252], [139, 79, 209]),
    ("Red", [255, 92, 77], [211, 38, 27]),
    ("Lime", [198, 243, 107], [79, 122, 18]),
];

/// A whole visual language: colors, type, shapes and where things go.
/// Each one keeps its own settings (`LookPrefs`).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Look {
    #[default]
    Classic,
    Swiss,
    Fluent,
    Bento,
    Glass,
}

impl Look {
    pub const ALL: [Look; 5] = [Look::Classic, Look::Swiss, Look::Fluent, Look::Bento, Look::Glass];

    pub fn label(self) -> &'static str {
        match self {
            Look::Classic => "Classic",
            Look::Swiss => "Swiss",
            Look::Fluent => "Fluent",
            Look::Bento => "Bento",
            Look::Glass => "Glass",
        }
    }

    pub fn blurb(self) -> &'static str {
        match self {
            Look::Classic => tr!("The original CircleBack look: dark slate, teal, soft rows."),
            Look::Swiss => tr!("International style: black rules, one red accent, a big bold folder title."),
            Look::Fluent => tr!("Native Windows 11 feel: mica chrome, a rounded white sheet, blue accent bars."),
            Look::Bento => tr!("Tiled dashboard: every panel is its own rounded tile, lime marks focus."),
            Look::Glass => tr!("Frosted glass over your wallpaper, pill-shaped controls, and a near-solid sheet for the files."),
        }
    }

    pub fn index(self) -> usize {
        Look::ALL.iter().position(|l| *l == self).unwrap_or(0)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum AccentChoice {
    /// The look's own accent.
    Theme,
    /// One of `ACCENTS`.
    Preset(usize),
    /// Any color (used on dark and light).
    Custom([u8; 3]),
}

/// How the selected row of the focused column is drawn.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum SelStyle {
    /// A see-through wash of the accent.
    Tint,
    /// A light wash with a short accent bar at the left.
    Bar,
    /// Solid accent with contrasting text.
    Accent,
    /// Solid ink (the text color) with inverted text.
    Ink,
}

impl SelStyle {
    pub const ALL: [SelStyle; 4] = [SelStyle::Tint, SelStyle::Bar, SelStyle::Accent, SelStyle::Ink];
    pub fn label(self) -> &'static str {
        match self {
            SelStyle::Tint => tr!("Tint"),
            SelStyle::Bar => tr!("Bar"),
            SelStyle::Accent => tr!("Solid accent"),
            SelStyle::Ink => tr!("Solid ink"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Left,
    Right,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edge {
    Top,
    Bottom,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum PreviewAt {
    Right,
    Bottom,
}

/// Everything about a look that the user can change, kept per look.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(default)]
pub struct LookPrefs {
    pub mode: ThemeChoice,
    pub accent: AccentChoice,
    /// Corner radius of rows, buttons and fields.
    pub radius: f32,
    /// Space between panels; above 0 every panel becomes a rounded tile.
    pub gap: f32,
    pub sel: SelStyle,
    /// Thick ink lines between panels and columns.
    pub bold_rules: bool,
    /// Big folder name above the files.
    pub title_header: bool,
    /// The look's own typeface (off: the system font).
    pub theme_font: bool,
    pub sidebar: Side,
    pub preview: PreviewAt,
    pub toolbar: Edge,
    /// Glass only: how much of the wallpaper shows through, in percent.
    pub clarity: f32,
}

impl Default for LookPrefs {
    fn default() -> Self {
        Self::defaults(Look::Classic)
    }
}

impl LookPrefs {
    pub fn defaults(look: Look) -> Self {
        let base = Self {
            mode: ThemeChoice::System,
            accent: AccentChoice::Theme,
            radius: 5.0,
            gap: 0.0,
            sel: SelStyle::Tint,
            bold_rules: false,
            title_header: false,
            theme_font: true,
            sidebar: Side::Left,
            preview: PreviewAt::Right,
            toolbar: Edge::Top,
            clarity: 35.0,
        };
        match look {
            Look::Classic => base,
            Look::Swiss => Self {
                mode: ThemeChoice::Light,
                radius: 0.0,
                sel: SelStyle::Ink,
                bold_rules: true,
                title_header: true,
                ..base
            },
            Look::Fluent => Self {
                radius: 5.0,
                sel: SelStyle::Bar,
                ..base
            },
            Look::Bento => Self {
                mode: ThemeChoice::Dark,
                radius: 9.0,
                gap: 10.0,
                sel: SelStyle::Accent,
                ..base
            },
            Look::Glass => Self {
                radius: 9.0,
                gap: 8.0,
                sel: SelStyle::Accent,
                ..base
            },
        }
    }

    /// The accent on a dark or a light background.
    pub fn accent_color(&self, look: Look, dark: bool) -> Color32 {
        let rgb = |c: [u8; 3]| Color32::from_rgb(c[0], c[1], c[2]);
        match self.accent {
            AccentChoice::Preset(i) => {
                let (_, d, l) = ACCENTS[i.min(ACCENTS.len() - 1)];
                rgb(if dark { d } else { l })
            }
            AccentChoice::Custom(c) => rgb(c),
            AccentChoice::Theme => {
                let (d, l) = match look {
                    Look::Classic => (0x2ec4b6, 0x0f8f83),
                    Look::Swiss => (0xff4b3e, 0xd3261b),
                    Look::Fluent => (0x60cdff, 0x005fb8),
                    Look::Bento => (0xc6f36b, 0x4f7a12),
                    Look::Glass => (0x3fd0c2, 0x0b7a70),
                };
                hex(if dark { d } else { l })
            }
        }
    }
}

fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Black or white, whichever reads better on `bg`.
pub fn on_color(bg: Color32) -> Color32 {
    let l = 0.2126 * bg.r() as f32 + 0.7152 * bg.g() as f32 + 0.0722 * bg.b() as f32;
    if l > 150.0 { hex(0x111311) } else { Color32::WHITE }
}

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub look: Look,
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
    /// Fill of the selected row of the focused column.
    pub sel_bg: Color32,
    /// Fill of the open folders in the other columns.
    pub path_bg: Color32,
    /// Draw a short accent bar at the left of the selected row.
    pub sel_bar: bool,
    /// Behind tiles (when `gap` > 0).
    pub canvas: Color32,
    /// Space between tiles; 0 joins the panels.
    pub gap: f32,
    /// Corner radius of rows and controls.
    pub r: f32,
    /// Width of lines between panels and columns.
    pub rule: f32,
    pub title_header: bool,
    /// Fill of the sheet the files sit on: `bg`, but see-through for Glass.
    pub sheet: Color32,
    /// Glass: the wash over the wallpaper, the fill of pills and panes on it,
    /// and the light along their top edge.
    pub wash: Color32,
    pub pane: Color32,
    pub rim: Color32,
}

impl Palette {
    pub fn glass(&self) -> bool {
        self.look == Look::Glass
    }

    /// Corner radius of a control of height `h`: a full pill for Glass, else `r`.
    pub fn pill(&self, r: f32, h: f32) -> f32 {
        if self.glass() { h / 2.0 } else { r }
    }

    /// For painting files over their sheet, which is already there for Glass
    /// (a second see-through coat would make it solid).
    pub fn over_sheet(&self) -> Color32 {
        if self.glass() { Color32::TRANSPARENT } else { self.bg }
    }

    /// Whether menus and tooltips are see-through: only where what is behind
    /// them can be blurred.
    pub fn glass_menus(&self) -> bool {
        self.glass() && crate::blur::ready()
    }

    pub fn menu_radius(&self) -> u8 {
        (self.r + 4.0).round().clamp(0.0, 24.0) as u8
    }

    /// A pane or pill of glass: soft shadow, fill, hairline and a lit top edge.
    pub fn glass_shape(&self, rect: Rect, r: f32) -> Shape {
        let shadow = egui::Shadow { offset: [0, 2], blur: 8, spread: 0, color: Color32::from_black_alpha(if self.dark { 50 } else { 20 }) };
        Shape::Vec(vec![
            shadow.as_shape(rect, r).into(),
            egui::epaint::RectShape::new(rect, r, self.pane, Stroke::new(1.0, self.border), egui::StrokeKind::Inside).into(),
            lit_edge(rect, r, self.rim),
        ])
    }


    pub fn new(dark: bool, look: Look, prefs: &LookPrefs) -> Self {
        let accent = prefs.accent_color(look, dark);
        let a = |alpha: f32| {
            let alpha = if dark { alpha } else { alpha * 0.75 };
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), (alpha * 255.0) as u8)
        };
        let mut p = if dark {
            Self {
                dark,
                look,
                accent,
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
                sel_bg: a(0.34),
                path_bg: a(0.15),
                sel_bar: false,
                canvas: hex(0x0f1114),
                gap: 0.0,
                r: 5.0,
                rule: 1.0,
                title_header: false,
                sheet: Color32::TRANSPARENT,
                wash: Color32::TRANSPARENT,
                pane: Color32::TRANSPARENT,
                rim: Color32::TRANSPARENT,
            }
        } else {
            Self {
                dark,
                look,
                accent,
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
                sel_bg: a(0.34),
                path_bg: a(0.15),
                sel_bar: false,
                canvas: hex(0xe8ebee),
                gap: 0.0,
                r: 5.0,
                rule: 1.0,
                title_header: false,
                sheet: Color32::TRANSPARENT,
                wash: Color32::TRANSPARENT,
                pane: Color32::TRANSPARENT,
                rim: Color32::TRANSPARENT,
            }
        };
        match (look, dark) {
            (Look::Classic, _) => {}
            (Look::Swiss, false) => {
                let ink = hex(0x111111);
                p.tabbar = Color32::WHITE;
                p.chrome = Color32::WHITE;
                p.sidebar = Color32::WHITE;
                p.bg = Color32::WHITE;
                p.focus_bg = Color32::WHITE;
                p.field = Color32::WHITE;
                p.border = ink;
                p.divider = hex(0xe2e2e2);
                p.text = ink;
                p.muted = hex(0x5c5c5c);
                p.faint = hex(0x9a9a9a);
                p.hover = Color32::from_black_alpha(14);
                p.path_bg = Color32::from_black_alpha(16);
                p.canvas = Color32::WHITE;
            }
            (Look::Swiss, true) => {
                let ink = hex(0xf2f2f2);
                let bg = hex(0x0b0b0b);
                p.tabbar = bg;
                p.chrome = bg;
                p.sidebar = bg;
                p.bg = bg;
                p.focus_bg = bg;
                p.field = bg;
                p.border = ink;
                p.divider = hex(0x2a2a2a);
                p.text = ink;
                p.muted = hex(0xa3a3a3);
                p.faint = hex(0x6b6b6b);
                p.hover = Color32::from_white_alpha(16);
                p.path_bg = Color32::from_white_alpha(22);
                p.canvas = bg;
            }
            (Look::Fluent, false) => {
                p.tabbar = hex(0xeef2f7);
                p.chrome = hex(0xf9fafc);
                p.sidebar = hex(0xeef2f7);
                p.bg = Color32::WHITE;
                p.focus_bg = Color32::WHITE;
                p.field = Color32::WHITE;
                p.border = hex(0xe1e3e6);
                p.divider = hex(0xebebeb);
                p.text = hex(0x1b1b1b);
                p.muted = hex(0x5d5d5d);
                p.faint = hex(0x9a9a9a);
                p.hover = Color32::from_black_alpha(9);
                p.path_bg = Color32::from_black_alpha(10);
                p.canvas = hex(0xeef2f7);
            }
            (Look::Fluent, true) => {
                p.tabbar = hex(0x1c1c1c);
                p.chrome = hex(0x272727);
                p.sidebar = hex(0x1c1c1c);
                p.bg = hex(0x2b2b2b);
                p.focus_bg = hex(0x2b2b2b);
                p.field = hex(0x1f1f1f);
                p.border = hex(0x3b3b3b);
                p.divider = hex(0x363636);
                p.text = Color32::WHITE;
                p.muted = hex(0xc5c5c5);
                p.faint = hex(0x8a8a8a);
                p.hover = Color32::from_white_alpha(12);
                p.path_bg = Color32::from_white_alpha(14);
                p.canvas = hex(0x1c1c1c);
            }
            (Look::Bento, true) => {
                let tile = hex(0x181b19);
                p.canvas = hex(0x0e100f);
                p.tabbar = p.canvas;
                p.chrome = tile;
                p.sidebar = tile;
                p.bg = tile;
                p.focus_bg = tile;
                p.field = hex(0x0e100f);
                p.border = hex(0x2a2f2b);
                p.divider = hex(0x262a27);
                p.text = hex(0xeef1ea);
                p.muted = hex(0x949b92);
                p.faint = hex(0x5d635b);
                p.hover = Color32::from_white_alpha(10);
                p.path_bg = hex(0x232825);
            }
            (Look::Bento, false) => {
                p.canvas = hex(0xe4e7df);
                p.tabbar = p.canvas;
                p.chrome = Color32::WHITE;
                p.sidebar = Color32::WHITE;
                p.bg = Color32::WHITE;
                p.focus_bg = Color32::WHITE;
                p.field = hex(0xf1f3ee);
                p.border = hex(0xd6dbd1);
                p.divider = hex(0xe6e9e2);
                p.text = hex(0x151813);
                p.muted = hex(0x5d6559);
                p.faint = hex(0x9aa196);
                p.hover = Color32::from_black_alpha(9);
                p.path_bg = hex(0xedf0e8);
            }
            // `bg` and `chrome` are the solid versions of the sheet and the
            // panes, for windows and for text drawn on a filled shape.
            (Look::Glass, dark) => {
                let wash = |c: u32| {
                    let c = hex(c);
                    let a = 1.0 - (prefs.clarity / 100.0).clamp(0.0, 0.9);
                    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a * 255.0) as u8)
                };
                let white = |a: f32| Color32::from_white_alpha((a * 255.0) as u8);
                let ink = |a: f32| Color32::from_rgba_unmultiplied(20, 40, 55, (a * 255.0) as u8);
                if dark {
                    p.canvas = hex(0x1c2636);
                    p.wash = wash(0x101620);
                    p.chrome = hex(0x1f2937);
                    p.bg = hex(0x10161f);
                    p.sheet = Color32::from_rgba_unmultiplied(14, 19, 27, 189);
                    p.focus_bg = white(0.045);
                    p.pane = white(0.09);
                    p.rim = white(0.34);
                    p.border = white(0.13);
                    p.divider = white(0.09);
                    p.text = hex(0xeef3f6);
                    p.muted = hex(0xb4c0ca);
                    p.faint = hex(0x7f8c98);
                    p.hover = white(0.08);
                } else {
                    p.canvas = hex(0xc9dde8);
                    p.wash = wash(0xffffff);
                    p.chrome = hex(0xf4f8fa);
                    p.bg = Color32::WHITE;
                    p.sheet = Color32::from_rgba_unmultiplied(255, 255, 255, 219);
                    p.focus_bg = white(0.75);
                    p.pane = white(0.52);
                    p.rim = white(0.95);
                    p.border = ink(0.14);
                    p.divider = ink(0.10);
                    p.text = hex(0x14202a);
                    p.muted = hex(0x43515d);
                    p.faint = hex(0x7d8a95);
                    p.hover = ink(0.07);
                }
                p.tabbar = p.canvas;
                p.sidebar = p.canvas;
                p.field = p.chrome;
                p.path_bg = a(0.24);
            }
        }
        if look != Look::Glass {
            p.sheet = p.bg;
        }
        p.r = prefs.radius;
        p.gap = prefs.gap;
        p.title_header = prefs.title_header;
        if prefs.bold_rules {
            p.rule = 2.0;
            p.divider = p.text;
            p.border = p.text;
        }
        match prefs.sel {
            SelStyle::Tint => {}
            SelStyle::Bar => {
                p.sel_bg = a(0.16);
                p.sel_text = p.text;
                p.sel_bar = true;
            }
            SelStyle::Accent => {
                p.sel_bg = accent;
                p.sel_text = on_color(accent);
            }
            SelStyle::Ink => {
                p.sel_bg = p.text;
                p.sel_text = p.bg;
            }
        }
        p
    }

    pub fn of(ctx: &egui::Context, look: Look, prefs: &LookPrefs) -> Self {
        Self::new(ctx.theme() == Theme::Dark, look, prefs)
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
        self.sel_bg
    }

    /// Fill of the open folder in the other columns (the "lit-up path").
    pub fn path_fill(&self) -> Color32 {
        self.path_bg
    }

    /// Corner radius of tiles and windows.
    pub fn r_tile(&self) -> f32 {
        if self.gap <= 0.0 {
            0.0
        } else if self.glass() {
            self.r + 5.0
        } else {
            (self.r * 1.6 + 4.0).min(22.0)
        }
    }

    fn visuals(&self) -> egui::Visuals {
        let mut v = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        v.panel_fill = self.bg;
        v.window_fill = self.chrome;
        if self.glass_menus() {
            // Marks menus and tooltips for `blur::frost_menus`, which makes
            // them see-through and draws the shadow. Windows and dialogs keep
            // their shadow, so they always stay solid.
            v.popup_shadow = egui::Shadow::NONE;
        }
        v.extreme_bg_color = self.field;
        v.faint_bg_color = self.chrome;
        v.hyperlink_color = self.accent;
        v.selection.bg_fill = self.tint(0.4);
        // On that pale fill the normal text color reads best (`sel_text` is for
        // rows filled with `sel_bg`).
        v.selection.stroke = Stroke::new(1.0, self.text);
        v.window_stroke = Stroke::new(1.0, self.border);
        v.override_text_color = None;
        let r = self.r.round().clamp(0.0, 20.0) as u8;
        let w = &mut v.widgets;
        w.noninteractive.bg_stroke = Stroke::new(self.rule, self.border);
        w.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        w.noninteractive.bg_fill = self.bg;
        w.noninteractive.weak_bg_fill = self.chrome;
        for (wv, fill) in [
            (&mut w.inactive, self.field),
            (&mut w.hovered, self.hover_solid()),
            (&mut w.active, self.tint(0.3)),
            (&mut w.open, self.hover_solid()),
        ] {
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
            wv.corner_radius = r.into();
            wv.expansion = 0.0;
        }
        let rw = self.menu_radius();
        v.window_corner_radius = rw.into();
        v.menu_corner_radius = rw.into();
        v.slider_trailing_fill = true;
        v
    }

    pub fn hover_solid(&self) -> Color32 {
        let base = self.chrome;
        let d = if self.dark { 18i16 } else { -14i16 };
        let f = |c: u8| (c as i16 + d).clamp(0, 255) as u8;
        Color32::from_rgb(f(base.r()), f(base.g()), f(base.b()))
    }
}

/// The light that catches the top edge of a piece of glass, fading out down
/// the rounded corners.
pub fn lit_edge(rect: Rect, r: f32, color: Color32) -> Shape {
    let rect = rect.shrink(1.0);
    let r = (r - 1.0).clamp(0.0, rect.height().min(rect.width()) / 2.0);
    let steps = 8;
    let mut pts = Vec::with_capacity(2 * steps + 2);
    for (cx, from) in [(rect.left() + r, 180.0f32), (rect.right() - r, 270.0)] {
        for k in 0..=steps {
            let a = (from + 90.0 * k as f32 / steps as f32).to_radians();
            pts.push(egui::pos2(cx + r * a.cos(), rect.top() + r + r * a.sin()));
        }
    }
    let (top, fade) = (rect.top(), r.max(1.0));
    let stroke = egui::epaint::PathStroke::new_uv(1.0, move |_, p| color.gamma_multiply(1.0 - ((p.y - top) / fade).clamp(0.0, 1.0)));
    Shape::Path(egui::epaint::PathShape::line(pts, stroke))
}

/// Install both palettes so egui can follow the system theme by itself.
pub fn apply(ctx: &egui::Context, look: Look, prefs: &LookPrefs) {
    ctx.set_visuals_of(Theme::Dark, Palette::new(true, look, prefs).visuals());
    ctx.set_visuals_of(Theme::Light, Palette::new(false, look, prefs).visuals());
    ctx.options_mut(|o| o.theme_preference = prefs.mode.preference());
}

static INTER: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
static INTER_SEMI: &[u8] = include_bytes!("../assets/fonts/Inter-SemiBold.ttf");
static INTER_DISPLAY: &[u8] = include_bytes!("../assets/fonts/InterDisplay-Bold.ttf");
static GROTESK: &[u8] = include_bytes!("../assets/fonts/SpaceGrotesk-Regular.ttf");
static GROTESK_BOLD: &[u8] = include_bytes!("../assets/fonts/SpaceGrotesk-Bold.ttf");

/// The family used for big titles (`heading`).
pub fn heading(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("heading".into()))
}

fn system_font(file: &str) -> Option<Vec<u8>> {
    if !cfg!(windows) {
        return None;
    }
    let dir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "C:\\Windows".into())
        .join("Fonts");
    std::fs::read(dir.join(file)).ok()
}

/// The font of the Bento design in the current language.
pub fn bento_font() -> &'static str {
    if crate::i18n::lang() == crate::i18n::Lang::Ru { "Inter" } else { "Space Grotesk" }
}

/// Body and heading fonts of a look. Segoe UI (the Windows UI font) is the
/// system font; egui's bundled fonts stay as fallback for anything missing.
pub fn load_fonts(ctx: &egui::Context, look: Look, theme_font: bool) {
    use egui::{FontData, FontFamily};
    use std::sync::Arc;
    let mut fonts = egui::FontDefinitions::default();
    let mut add = |name: &str, bytes: Vec<u8>| {
        fonts.font_data.insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
        name.to_owned()
    };
    let sys = system_font("segoeui.ttf").map(|b| add("segoe", b));
    let sys_bold = system_font("seguisb.ttf").map(|b| add("segoe-sb", b));
    let (body, head): (Option<String>, Option<String>) = if !theme_font {
        (sys.clone(), sys_bold.clone().or_else(|| Some(add("inter-sb", INTER_SEMI.to_vec()))))
    } else {
        match look {
            Look::Classic => (sys.clone(), sys_bold.clone().or_else(|| Some(add("inter-sb", INTER_SEMI.to_vec())))),
            Look::Swiss => (Some(add("inter", INTER.to_vec())), Some(add("inter-display", INTER_DISPLAY.to_vec()))),
            Look::Fluent => {
                let var = system_font("SegUIVar.ttf").map(|b| add("segoe-var", b));
                (
                    var.or(sys.clone()).or_else(|| Some(add("inter", INTER.to_vec()))),
                    sys_bold.clone().or_else(|| Some(add("inter-sb", INTER_SEMI.to_vec()))),
                )
            }
            Look::Glass => (
                sys.clone().or_else(|| Some(add("inter", INTER.to_vec()))),
                sys_bold.clone().or_else(|| Some(add("inter-sb", INTER_SEMI.to_vec()))),
            ),
            // Space Grotesk has no Cyrillic.
            Look::Bento if bento_font() == "Inter" => {
                (Some(add("inter", INTER.to_vec())), Some(add("inter-sb", INTER_SEMI.to_vec())))
            }
            Look::Bento => (Some(add("grotesk", GROTESK.to_vec())), Some(add("grotesk-bold", GROTESK_BOLD.to_vec()))),
        }
    };
    let prop = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut body_list = prop.clone();
    if let Some(b) = &body {
        body_list.insert(0, b.clone());
    }
    let mut head_list = body_list.clone();
    if let Some(h) = &head {
        head_list.insert(0, h.clone());
    }
    fonts.families.insert(FontFamily::Proportional, body_list);
    fonts.families.insert(FontFamily::Name("heading".into()), head_list);
    ctx.set_fonts(fonts);
}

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
    Phone,
    Send,
    Broom,
    Eject,
    Map,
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
        Glyph::Phone => {
            rect_at(4.5, 1.5, 11.5, 14.5, 1.5);
            line(&[(7.0, 12.3), (9.0, 12.3)]);
        }
        Glyph::Send => {
            line(&[(14.0, 2.0), (2.0, 7.0), (6.8, 9.2), (9.0, 14.0), (14.0, 2.0)]);
            line(&[(14.0, 2.0), (6.8, 9.2)]);
        }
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
        Glyph::Eject => {
            line(&[(8.0, 3.0), (13.0, 9.0), (3.0, 9.0), (8.0, 3.0), (13.0, 9.0)]);
            line(&[(3.0, 12.5), (13.0, 12.5)]);
        }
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
        Glyph::Map => {
            rect_at(2.0, 2.5, 14.0, 13.5, 1.0);
            line(&[(8.5, 2.5), (8.5, 13.5)]);
            line(&[(8.5, 8.5), (14.0, 8.5)]);
            line(&[(11.5, 8.5), (11.5, 13.5)]);
        }
        Glyph::Broom => {
            line(&[(13.5, 2.0), (9.3, 6.7)]);
            line(&[(6.8, 5.6), (11.0, 9.4), (8.2, 14.0), (2.2, 9.6), (6.8, 5.6)]);
            line(&[(7.4, 9.3), (5.4, 11.9)]);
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

