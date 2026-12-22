//! The Search page of Settings: how far the list of names is, and what
//! CircleBack is doing with it right now.

use super::*;
use crate::index::{self, Doing, Status};

pub(super) fn page(ui: &mut Ui, pal: &Palette) {
    set_heading(ui, "List of file names");
    ui.add(
        egui::Label::new(
            "CircleBack keeps a list of the names of all files and folders on your built-in drives, \
             so that searches answer at once. It makes the list by itself.",
        )
        .wrap(),
    );
    ui.add_space(theme::SP_M);
    let mut busy = true;
    match index::status() {
        None => line(ui, pal, true, "Getting ready…"),
        Some(v) if v.is_empty() => {
            busy = false;
            ui.label("None of your drives can have a list. Searches read them directly.");
        }
        Some(v) => {
            busy = v.iter().any(|s| s.doing != Doing::Ready);
            for s in &v {
                drive(ui, pal, s);
                ui.add_space(theme::SP_M);
            }
        }
    }
    set_hint(
        ui,
        pal,
        "Each search checks the list for changes. Memory cards, USB sticks and network drives are not in it; \
         they are read while you search. The list stays on this computer.",
    );
    // Keep the page current: often while something moves, else now and then.
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(if busy { 100 } else { 500 }));
}

/// The list of one drive: its state, and a bar while it is being made.
fn drive(ui: &mut Ui, pal: &Palette, s: &Status) {
    let name = if cfg!(windows) { fs::display_name(&s.root) } else { "This computer".to_owned() };
    let count = format!("{} files and folders", grouped(s.names));
    ui.label(RichText::new(name).strong());
    match s.doing {
        Doing::Making(done) => {
            line(ui, pal, true, &format!("Making the list… {count} so far"));
            ui.add(
                egui::ProgressBar::new(done)
                    .desired_width(ui.available_width().min(460.0))
                    .desired_height(14.0)
                    .text(RichText::new(format!("{:.0}%", done * 100.0)).size(theme::TEXT_S).color(pal.text))
                    .fill(pal.accent),
            );
            set_hint(ui, pal, "The percentage is an estimate. You can search already; it gets fast when the list is ready.");
        }
        Doing::Waiting => line(ui, pal, true, "Starting soon…"),
        Doing::Checking => line(ui, pal, true, &format!("Ready, looking for changes…  {count}")),
        Doing::Saving => line(ui, pal, true, &format!("Ready, saving…  {count}")),
        Doing::Ready => {
            line(ui, pal, false, &format!("Ready  ·  {count}"));
            if s.checked.is_some() {
                set_hint(ui, pal, &format!("Last checked for changes: {}", fs::format_short_time(s.checked)));
            }
        }
    }
}

/// A line of text after a spinner (`busy`) or a checkmark.
fn line(ui: &mut Ui, pal: &Palette, busy: bool, text: &str) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
        if busy {
            ctx_spin(ui, r);
        } else {
            paint_glyph(ui.painter(), r, Glyph::Check, pal.accent);
        }
        ui.label(text);
    });
}

/// 1234567 as "1,234,567".
fn grouped(n: usize) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn numbers_are_grouped() {
        for (n, s) in [(0, "0"), (999, "999"), (1000, "1,000"), (1234567, "1,234,567")] {
            assert_eq!(super::grouped(n), s);
        }
    }
}
