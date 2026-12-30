//! The Search page of Settings: how far the list of names is, and what
//! CircleBack is doing with it right now.

use super::*;
use crate::i18n::Lang;
use crate::index::{self, Doing, Status};

pub(super) fn page(ui: &mut Ui, pal: &Palette) {
    set_heading(ui, tr!("List of file names"));
    ui.add(
        egui::Label::new(
            tr!("CircleBack keeps a list of the names of all files and folders on your built-in drives, \
             so that searches answer at once. It makes the list by itself. A network drive gets a list when you search it."),
        )
        .wrap(),
    );
    ui.add_space(theme::SP_M);
    let mut busy = true;
    match index::status() {
        None => line(ui, pal, true, tr!("Getting ready…")),
        Some(v) if v.is_empty() => {
            busy = false;
            ui.label(tr!("None of your drives can have a list. Searches read them directly."));
        }
        Some(v) => {
            busy = v.iter().any(|s| !matches!(s.doing, Doing::Ready | Doing::Partly));
            for s in &v {
                drive(ui, pal, s);
                ui.add_space(theme::SP_M);
            }
        }
    }
    set_hint(
        ui,
        pal,
        tr!("Each search checks the list for changes. On network drives you see what the list knows first, \
         then every folder is read again. Memory cards and USB sticks are not in the list; they are read while you search. The list stays on this computer."),
    );
    // Keep the page current: often while something moves, else now and then.
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(if busy { 100 } else { 500 }));
}

/// The list of one drive: its state, and a bar while it is being made.
fn drive(ui: &mut Ui, pal: &Palette, s: &Status) {
    let name = if s.far {
        s.root.display().to_string()
    } else if cfg!(windows) { fs::display_name(&s.root) } else { tr!("This computer").to_owned() };
    let count = trf!("{} files and folders", grouped(s.names));
    ui.label(RichText::new(name).strong());
    match s.doing {
        Doing::Making(done) => {
            line(ui, pal, true, &trf!("Making the list… {count} so far"));
            let w = ui.available_width().min(460.0);
            labeled_bar(ui, pal, done, &format!("{:.0}%", done * 100.0), w, pal.accent);
            set_hint(ui, pal, tr!("The percentage is an estimate. You can search already; it gets fast when the list is ready."));
        }
        Doing::Partly => {
            line(ui, pal, false, &trf!("{count} so far"));
            set_hint(ui, pal, tr!("Not all of it was read yet. The next search here goes on."));
        }
        Doing::Waiting => line(ui, pal, true, tr!("Starting soon…")),
        Doing::Checking => line(ui, pal, true, &trf!("Ready, looking for changes…  {count}")),
        Doing::Saving => line(ui, pal, true, &trf!("Ready, saving…  {count}")),
        Doing::Ready => {
            line(ui, pal, false, &trf!("Ready  ·  {count}"));
            if s.checked.is_some() {
                set_hint(ui, pal, &trf!("Last checked for changes: {}", fs::format_short_time(s.checked)));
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
pub(super) fn grouped(n: usize) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            // Not where a comma marks decimals.
            out.push(match crate::i18n::lang() {
                Lang::En => ',',
                Lang::Ru => '\u{a0}',
                _ => '.',
            });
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
