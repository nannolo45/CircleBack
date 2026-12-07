//! The terminal panel (F4): a shell under the file view that follows the
//! folder you are in. PowerShell on Windows, your login shell elsewhere.

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use egui::{Color32, FontId, Rect, Stroke, text::LayoutJob, vec2};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

pub struct Terminal {
    parser: vt100::Parser,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    rx: Receiver<Vec<u8>>,
    size: (u16, u16),
    pub exited: bool,
    /// The folder the shell was last sent to.
    pub dir: PathBuf,
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).unwrap_or(NonZeroU16::MIN)
}

impl Terminal {
    pub fn spawn(ctx: &egui::Context, dir: &Path, rows: u16, cols: u16) -> Result<Self, String> {
        let pty = native_pty_system();
        let pair = pty
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| e.to_string())?;
        let mut cmd = if cfg!(windows) {
            let mut c = CommandBuilder::new("powershell.exe");
            c.arg("-NoLogo");
            c
        } else {
            CommandBuilder::new(std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_owned()))
        };
        if dir.is_dir() {
            cmd.cwd(dir);
        }
        cmd.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                }
            }
            let _ = tx.send(Vec::new());
            ctx.request_repaint();
        });
        Ok(Self {
            parser: vt100::Parser::new(nz(rows), nz(cols), 2000),
            writer,
            master: pair.master,
            child,
            rx,
            size: (rows, cols),
            exited: false,
            dir: dir.to_path_buf(),
        })
    }

    /// Take in what the shell printed.
    pub fn poll(&mut self) {
        while let Ok(b) = self.rx.try_recv() {
            if b.is_empty() {
                self.exited = true;
            } else {
                self.parser.process(&b);
            }
        }
        if !self.exited {
            if let Ok(Some(_)) = self.child.try_wait() {
                self.exited = true;
            }
        }
    }

    pub fn write(&mut self, bytes: &[u8]) {
        if self.parser.screen().scrollback() > 0 {
            self.parser.screen_mut().set_scrollback(0);
        }
        let _ = self.writer.write_all(bytes);
        let _ = self.writer.flush();
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        if (rows, cols) == self.size || rows == 0 || cols == 0 {
            return;
        }
        self.size = (rows, cols);
        self.parser.set_size(nz(rows), nz(cols));
        let _ = self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
    }

    /// Change the shell's folder.
    pub fn cd(&mut self, dir: &Path) {
        if dir == self.dir || !dir.is_dir() {
            return;
        }
        self.dir = dir.to_path_buf();
        let p = dir.display().to_string();
        let line = if cfg!(windows) {
            format!("Set-Location -LiteralPath '{}'\r", p.replace('\'', "''"))
        } else {
            // A leading space keeps it out of the shell history.
            format!(" cd -- '{}'\r", p.replace('\'', r"'\''"))
        };
        self.write(line.as_bytes());
    }

    pub fn scroll(&mut self, lines: isize) {
        let s = self.parser.screen().scrollback() as isize;
        self.parser.screen_mut().set_scrollback((s + lines).max(0) as usize);
    }

    pub fn application_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    /// Draw the screen into `rect`; returns the (rows, cols) that fit.
    pub fn paint(&self, painter: &egui::Painter, rect: Rect, font: &FontId, cw: f32, lh: f32, fg: Color32, bg: Color32, cursor: Option<Color32>) {
        painter.rect_filled(rect, 0.0, bg);
        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        for r in 0..rows.get() {
            let mut job = LayoutJob::default();
            let mut run = String::new();
            let mut run_fmt: Option<egui::TextFormat> = None;
            for c in 0..cols.get() {
                let Some(cell) = screen.cell(r, c) else { continue };
                if cell.is_wide_continuation() {
                    continue;
                }
                let mut f = color(cell.fgcolor(), fg, cell.bold());
                let mut b = match cell.bgcolor() {
                    vt100::Color::Default => Color32::TRANSPARENT,
                    x => color(x, bg, false),
                };
                if cell.inverse() {
                    let fb = if b == Color32::TRANSPARENT { bg } else { b };
                    b = f;
                    f = fb;
                }
                let fmt = egui::TextFormat { font_id: font.clone(), color: f, background: b, ..Default::default() };
                let text = if cell.has_contents() { cell.contents() } else { " " };
                if run_fmt.as_ref() != Some(&fmt) {
                    if let Some(rf) = run_fmt.take() {
                        job.append(&std::mem::take(&mut run), 0.0, rf);
                    }
                    run_fmt = Some(fmt);
                }
                run.push_str(text);
            }
            if let Some(rf) = run_fmt {
                job.append(&run, 0.0, rf);
            }
            job.wrap.max_width = f32::INFINITY;
            let galley = painter.layout_job(job);
            painter.galley(rect.min + vec2(0.0, r as f32 * lh), galley, fg);
        }
        if let Some(cc) = cursor {
            if !screen.hide_cursor() && screen.scrollback() == 0 {
                let (cr, ccol) = screen.cursor_position();
                let r = Rect::from_min_size(rect.min + vec2(ccol as f32 * cw, cr as f32 * lh), vec2(cw, lh));
                painter.rect_filled(r, 1.0, cc.gamma_multiply(0.7));
            }
        } else if !screen.hide_cursor() {
            let (cr, ccol) = screen.cursor_position();
            let r = Rect::from_min_size(rect.min + vec2(ccol as f32 * cw, cr as f32 * lh), vec2(cw, lh));
            painter.rect_stroke(r, 1.0, Stroke::new(1.0, fg.gamma_multiply(0.6)), egui::StrokeKind::Inside);
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

const ANSI: [(u8, u8, u8); 16] = [
    (30, 30, 30), (205, 49, 49), (13, 188, 121), (229, 229, 16), (36, 114, 200), (188, 63, 188), (17, 168, 205), (204, 204, 204),
    (102, 102, 102), (241, 76, 76), (35, 209, 139), (245, 245, 67), (59, 142, 234), (214, 112, 214), (41, 184, 219), (242, 242, 242),
];

fn color(c: vt100::Color, default: Color32, bold: bool) -> Color32 {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        vt100::Color::Idx(i) => {
            let i = if bold && i < 8 { i + 8 } else { i };
            if i < 16 {
                let (r, g, b) = ANSI[i as usize];
                Color32::from_rgb(r, g, b)
            } else if i < 232 {
                let i = i - 16;
                let v = |x: u8| if x == 0 { 0 } else { 55 + x * 40 };
                Color32::from_rgb(v(i / 36), v((i / 6) % 6), v(i % 6))
            } else {
                let g = 8 + (i - 232) * 10;
                Color32::from_gray(g)
            }
        }
    }
}

/// The bytes a key press sends to the shell.
pub fn key_bytes(key: egui::Key, m: egui::Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    use egui::Key as K;
    let arrow = |c: u8| {
        if m.ctrl {
            vec![0x1b, b'[', b'1', b';', b'5', c]
        } else if app_cursor {
            vec![0x1b, b'O', c]
        } else {
            vec![0x1b, b'[', c]
        }
    };
    Some(match key {
        K::Enter => b"\r".to_vec(),
        K::Backspace => if m.ctrl { vec![0x17] } else { vec![0x7f] },
        K::Tab => if m.shift { b"\x1b[Z".to_vec() } else { b"\t".to_vec() },
        K::Escape => vec![0x1b],
        K::ArrowUp => arrow(b'A'),
        K::ArrowDown => arrow(b'B'),
        K::ArrowRight => arrow(b'C'),
        K::ArrowLeft => arrow(b'D'),
        K::Home => b"\x1b[H".to_vec(),
        K::End => b"\x1b[F".to_vec(),
        K::Delete => b"\x1b[3~".to_vec(),
        K::PageUp => b"\x1b[5~".to_vec(),
        K::PageDown => b"\x1b[6~".to_vec(),
        K::Insert => b"\x1b[2~".to_vec(),
        _ if m.ctrl && !m.shift && !m.alt => {
            // Ctrl+letter: the control character (Ctrl+C = 3).
            let name = key.name();
            let ch = name.chars().next().filter(|c| name.len() == 1 && c.is_ascii_alphabetic())?;
            vec![(ch.to_ascii_uppercase() as u8) - b'A' + 1]
        }
        _ => return None,
    })
}
