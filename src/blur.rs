//! Frosted menus for the Glass design: blurs what is already on screen behind
//! a menu or tooltip, right before the menu itself is drawn.
//!
//! The area is copied from the frame, shrunk to a quarter, blurred in two
//! passes and drawn back with rounded corners. Only menus on screen pay for
//! it. If the graphics driver can't run it, menus stay solid.

use eframe::glow::{self, HasContext};
use egui::{Color32, CornerRadius, Shape, epaint::RectShape};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

static BLUR: OnceLock<Arc<Mutex<Blur>>> = OnceLock::new();
/// A driver error while blurring turns it off for the rest of the run.
static BROKEN: AtomicBool = AtomicBool::new(false);

pub fn ready() -> bool {
    BLUR.get().is_some() && !BROKEN.load(Ordering::Relaxed)
}

/// Compile the shaders. Call once, when the window exists.
pub fn init(gl: &glow::Context) {
    match unsafe { Blur::new(gl) } {
        Ok(b) => {
            let _ = BLUR.set(Arc::new(Mutex::new(b)));
        }
        Err(e) => crate::crash::log(&format!("glass menus stay solid: {e}")),
    }
}

/// How solid a menu is over the blur, of 1.
const MENU_FILL: f32 = 0.68;

/// Turn every menu and tooltip of this frame into glass: blur, shadow and a
/// see-through fill, always together, so nothing sharp ever shows through.
/// They are found by their frame, a bare rectangle in the solid menu fill that
/// starts their layer. Windows and dialogs have a shadow there and are left alone.
pub fn frost_menus(ctx: &egui::Context, fill: Color32, radius: CornerRadius, light_edge: Color32) {
    let layers: Vec<_> = ctx
        .memory(|m| m.areas().visible_layer_ids())
        .into_iter()
        .filter(|l| matches!(l.order, egui::Order::Foreground | egui::Order::Tooltip))
        .collect();
    for layer in layers {
        ctx.graphics_mut(|g| {
            let Some(list) = g.get_mut(layer) else { return };
            let found = list
                .all_entries()
                .enumerate()
                .find(|(_, c)| !matches!(c.shape, Shape::Noop))
                .and_then(|(k, c)| Some((k, menu_frame(&c.shape, fill, radius)?, c.clip_rect)));
            if let Some((k, mut r, clip)) = found {
                let opacity = r.fill.a() as f32 / 255.0;
                r.fill = r.fill.gamma_multiply(MENU_FILL);
                list.set(egui::layers::ShapeIdx(k), clip, frosted(r, opacity, light_edge));
            }
        });
    }
}

/// The frame of a menu or tooltip. Menus fade in, which scales the fill:
/// compare it at that opacity.
fn menu_frame(s: &Shape, fill: Color32, radius: CornerRadius) -> Option<RectShape> {
    let Shape::Rect(r) = s else { return None };
    let k = r.fill.a() as f32 / 255.0;
    let near = |x: u8, y: u8| (x as f32 - y as f32 * k).abs() <= 2.5;
    let same = near(r.fill.r(), fill.r()) && near(r.fill.g(), fill.g()) && near(r.fill.b(), fill.b());
    (r.corner_radius == radius && k > 0.0 && same).then(|| r.clone())
}

/// Shadow, blur, then the menu's own see-through frame with a lit top edge.
fn frosted(r: RectShape, opacity: f32, light_edge: Color32) -> Shape {
    let rect = r.rect;
    let rad = r.corner_radius.nw as f32;
    let shadow = egui::Shadow { offset: [0, 8], blur: 26, spread: 0, color: Color32::from_black_alpha((80.0 * opacity) as u8) };
    // Copied before the shadow is drawn, or it would darken the glass.
    let step = |draw: bool| {
        let blur = BLUR.get().cloned();
        Shape::Callback(egui::PaintCallback {
            rect,
            callback: Arc::new(eframe::egui_glow::CallbackFn::new(move |info, painter| {
                let Some(b) = &blur else { return };
                let Ok(b) = b.lock() else { return };
                unsafe { if draw { b.draw(painter, &info, rad, opacity) } else { b.copy(painter, &info) } };
            })),
        })
    };
    Shape::Vec(vec![
        step(false),
        shadow.as_shape(rect, r.corner_radius).into(),
        step(true),
        r.into(),
        crate::theme::lit_edge(rect, rad, light_edge.gamma_multiply(opacity)),
    ])
}

struct Blur {
    program: glow::Program,
    vao: glow::VertexArray,
    fbo: glow::Framebuffer,
    /// The copy of the screen, then two quarter-size pictures.
    tex: [glow::Texture; 3],
}

const VERT: &str = "
out vec2 v;
void main() {
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    v = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}";

const FRAG: &str = "
uniform sampler2D u_tex;
uniform int u_mode;
uniform vec2 u_step;
uniform vec4 u_part;
uniform vec2 u_size;
uniform float u_radius;
uniform float u_opacity;
in vec2 v;
out vec4 color;
void main() {
    if (u_mode == 0) {
        vec3 c = texture(u_tex, v + u_step * vec2(-1.0, -1.0)).rgb
               + texture(u_tex, v + u_step * vec2( 1.0, -1.0)).rgb
               + texture(u_tex, v + u_step * vec2(-1.0,  1.0)).rgb
               + texture(u_tex, v + u_step * vec2( 1.0,  1.0)).rgb;
        color = vec4(c * 0.25, 1.0);
    } else if (u_mode == 1) {
        vec3 c = vec3(0.0);
        float sum = 0.0;
        for (int k = -8; k <= 8; k++) {
            float w = exp(-float(k * k) / 32.0);
            c += texture(u_tex, v + u_step * float(k)).rgb * w;
            sum += w;
        }
        color = vec4(c / sum, 1.0);
    } else {
        vec3 c = texture(u_tex, u_part.xy + v * u_part.zw).rgb;
        float l = dot(c, vec3(0.2126, 0.7152, 0.0722));
        c = clamp(mix(vec3(l), c, 1.4), 0.0, 1.0);
        vec2 q = abs((v - 0.5) * u_size) - u_size * 0.5 + u_radius;
        float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - u_radius;
        float a = clamp(0.5 - d, 0.0, 1.0) * u_opacity;
        color = vec4(c * a, a);
    }
}";

impl Blur {
    unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        let ver = eframe::egui_glow::ShaderVersion::get(gl);
        use eframe::egui_glow::ShaderVersion as V;
        let head = match ver {
            // gl_VertexID and in/out need these.
            V::Gl140 => "#version 140\n",
            V::Es300 => "#version 300 es\nprecision highp float;\n",
            _ => return Err("OpenGL is too old".into()),
        };
        unsafe {
            let program = gl.create_program()?;
            for (kind, src) in [(glow::VERTEX_SHADER, VERT), (glow::FRAGMENT_SHADER, FRAG)] {
                let s = gl.create_shader(kind)?;
                gl.shader_source(s, &format!("{head}{src}"));
                gl.compile_shader(s);
                if !gl.get_shader_compile_status(s) {
                    let log = gl.get_shader_info_log(s);
                    gl.delete_shader(s);
                    gl.delete_program(program);
                    return Err(log);
                }
                gl.attach_shader(program, s);
                gl.delete_shader(s);
            }
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                let log = gl.get_program_info_log(program);
                gl.delete_program(program);
                return Err(log);
            }
            Ok(Self {
                program,
                vao: gl.create_vertex_array()?,
                fbo: gl.create_framebuffer()?,
                tex: [gl.create_texture()?, gl.create_texture()?, gl.create_texture()?],
            })
        }
    }

    /// The part of the screen to copy, in pixels from the bottom left: a little
    /// more than the menu, so its edges blur with what is around it.
    fn area(info: &egui::PaintCallbackInfo) -> Option<[i32; 4]> {
        let [sw, sh] = info.screen_size_px.map(|v| v as i32);
        let vp = info.viewport_in_pixels();
        let pad = 32;
        let x0 = (vp.left_px - pad).clamp(0, sw);
        let y0 = (vp.from_bottom_px - pad).clamp(0, sh);
        let x1 = (vp.left_px + vp.width_px + pad).clamp(0, sw);
        let y1 = (vp.from_bottom_px + vp.height_px + pad).clamp(0, sh);
        let (w, h) = (x1 - x0, y1 - y0);
        (w >= 4 && h >= 4).then_some([x0, y0, w, h])
    }

    /// Copy what is on screen and blur it.
    unsafe fn copy(&self, painter: &eframe::egui_glow::Painter, info: &egui::PaintCallbackInfo) {
        let gl = painter.gl();
        let Some([x0, y0, w, h]) = Self::area(info) else { return };
        let (qw, qh) = ((w / 4).max(1), (h / 4).max(1));
        unsafe {
            while gl.get_error() != glow::NO_ERROR {}
            gl.active_texture(glow::TEXTURE0);
            for (k, t) in self.tex.iter().enumerate() {
                gl.bind_texture(glow::TEXTURE_2D, Some(*t));
                for (p, v) in [
                    (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                    (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                    (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
                }
                if k == 0 {
                    gl.copy_tex_image_2d(glow::TEXTURE_2D, 0, glow::RGB, x0, y0, w, h, 0);
                } else {
                    gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, qw, qh, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
                }
            }
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            let u = |n: &str| gl.get_uniform_location(self.program, n);
            gl.uniform_1_i32(u("u_tex").as_ref(), 0);
            let (mode, step) = (u("u_mode"), u("u_step"));

            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.viewport(0, 0, qw, qh);
            let passes = [
                (0, self.tex[0], self.tex[1], 1.0 / w as f32, 1.0 / h as f32),
                (1, self.tex[1], self.tex[2], 1.0 / qw as f32, 0.0),
                (1, self.tex[2], self.tex[1], 0.0, 1.0 / qh as f32),
            ];
            for (m, from, to, dx, dy) in passes {
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(to), 0);
                gl.bind_texture(glow::TEXTURE_2D, Some(from));
                gl.uniform_1_i32(mode.as_ref(), m);
                gl.uniform_2_f32(step.as_ref(), dx, dy);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
            Self::done(gl);
        }
    }

    /// Draw the blurred copy inside the menu's rounded shape.
    unsafe fn draw(&self, painter: &eframe::egui_glow::Painter, info: &egui::PaintCallbackInfo, radius: f32, opacity: f32) {
        let gl = painter.gl();
        let Some([x0, y0, w, h]) = Self::area(info) else { return };
        let vp = info.viewport_in_pixels();
        unsafe {
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            let u = |n: &str| gl.get_uniform_location(self.program, n);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.tex[1]));
            gl.uniform_1_i32(u("u_tex").as_ref(), 0);
            gl.uniform_1_i32(u("u_mode").as_ref(), 2);
            gl.uniform_4_f32(
                u("u_part").as_ref(),
                (vp.left_px - x0) as f32 / w as f32,
                (vp.from_bottom_px - y0) as f32 / h as f32,
                vp.width_px as f32 / w as f32,
                vp.height_px as f32 / h as f32,
            );
            gl.uniform_2_f32(u("u_size").as_ref(), vp.width_px as f32, vp.height_px as f32);
            gl.uniform_1_f32(u("u_radius").as_ref(), radius * info.pixels_per_point);
            gl.uniform_1_f32(u("u_opacity").as_ref(), opacity);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            Self::done(gl);
        }
    }

    /// Hand back to egui (it restores the rest) and check for errors.
    unsafe fn done(gl: &glow::Context) {
        unsafe {
            gl.bind_vertex_array(None);
            gl.bind_texture(glow::TEXTURE_2D, None);

            let err = gl.get_error();
            if err != glow::NO_ERROR && !BROKEN.swap(true, Ordering::Relaxed) {
                crate::crash::log(&format!("glass menus turned solid: OpenGL error {err:#x}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Frame, Rect, pos2};

    #[test]
    fn only_menus_become_see_through() {
        let fill = Color32::from_rgb(0x1f, 0x29, 0x37);
        let mut style = egui::Style::default();
        style.visuals.window_fill = fill;
        style.visuals.menu_corner_radius = 13.into();
        style.visuals.window_corner_radius = 13.into();
        style.visuals.popup_shadow = egui::Shadow::NONE;
        let r = Rect::from_min_max(pos2(0.0, 0.0), pos2(200.0, 100.0));
        let glass = |f: Frame| menu_frame(&f.paint(r), fill, 13.into()).is_some();
        assert!(glass(Frame::menu(&style)));
        assert!(glass(Frame::popup(&style)));
        // Halfway through its fade-in.
        assert!(glass(Frame::menu(&style).fill(fill.gamma_multiply(0.5))));
        // A plain window frame, as any new dialog would use it.
        assert!(!glass(Frame::window(&style)));
        assert_eq!(style.visuals.window_fill.a(), 255);
    }
}
