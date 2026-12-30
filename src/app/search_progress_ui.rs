//! How far a running search is. The time left and a filled bar in the accent
//! color only show where the number of folders is known from the last time;
//! else it is what was found so far, and said so.

use super::*;
use crate::index::At;
use search_list_ui::grouped;

/// What to show of a search this frame.
pub(super) struct Progress {
    at: Option<At>,
    left: Option<f64>,
    items: usize,
    elapsed: f64,
}

pub(super) fn of(s: &mut Search) -> Option<Progress> {
    if s.done {
        return None;
    }
    let (at, left) = s.progress().unzip();
    Some(Progress { at: at.filter(|a| a.items || a.total > 0), left: left.flatten(), items: s.scanned(), elapsed: s.started.elapsed().as_secs_f64() })
}

/// "0:07", "12:05", "1:02:03".
fn clock(secs: f64) -> String {
    let s = secs as u64;
    if s < 3600 { format!("{}:{:02}", s / 60, s % 60) } else { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) }
}

fn counts(at: &At) -> Option<String> {
    let (done, total) = (grouped(at.done), grouped(at.total));
    match (at.items, at.sure) {
        (true, true) => Some(trf!("{done} of about {total} items")),
        (true, false) => None,
        (false, true) => Some(trf!("{done} of {total} folders")),
        (false, false) => Some(trf!("{done} of {total} folders found so far")),
    }
}

impl Progress {
    fn fraction(&self) -> Option<f32> {
        self.at.as_ref().filter(|a| a.total > 0).map(|a| (a.done as f32 / a.total as f32).min(1.0))
    }

    fn fill(&self, pal: &Palette) -> Color32 {
        if self.at.as_ref().is_some_and(|a| a.sure) { pal.accent } else { pal.muted }
    }

    /// For the end of the status line: the time left, or else the counts.
    pub fn short(&self) -> String {
        let text = self.left.map(nearby_ui::time_left).or_else(|| counts(self.at.as_ref()?));
        text.map(|t| format!("  ·  {t}")).unwrap_or_default()
    }

    /// A thin bar along the bottom edge of `r`. It takes no room of its own, so
    /// nothing jumps when the search ends.
    pub fn line(&self, ui: &Ui, pal: &Palette, r: Rect) {
        let Some(f) = self.fraction() else { return };
        let track = Rect::from_min_max(egui::pos2(r.left(), r.bottom() - 3.0), r.max);
        ui.painter().rect_filled(track, 0.0, pal.text.gamma_multiply(0.18));
        ui.painter().rect_filled(track.with_max_x(track.left() + track.width() * f), 0.0, self.fill(pal));
    }

    /// The whole story, while there are no results to look at.
    pub fn block(&self, ui: &mut Ui, pal: &Palette) {
        let w = (ui.available_width() - 32.0).clamp(80.0, 460.0);
        ui.horizontal(|ui| {
            ui.add_space(theme::SP_L);
            ui.vertical(|ui| {
                ui.set_width(w);
                ui.spacing_mut().item_spacing.y = theme::SP_S;
                let place = self.at.as_ref().map(|a| {
                    let name = fs::display_name(&a.root);
                    let (n, of) = a.nth;
                    if of > 1 { trf!("Looking through {name} ({n} of {of})…") } else { trf!("Looking through {name}…") }
                });
                ui.label(RichText::new(place.unwrap_or_else(|| tr!("Looking…").to_owned())).strong());
                if let Some(f) = self.fraction() {
                    thin_bar(ui, pal, f, w, self.fill(pal));
                }
                let small = |t: String| RichText::new(t).size(theme::TEXT_S).color(pal.muted);
                let mut line: Vec<String> = self.at.as_ref().and_then(counts).into_iter().collect();
                line.extend(self.left.map(nearby_ui::time_left));
                if !line.is_empty() {
                    ui.label(line.join("  ·  "));
                }
                let mut line = vec![trf!("{} items checked", grouped(self.items))];
                // A list that was there already is no measure of speed.
                if let Some(a) = self.at.as_ref().filter(|a| !a.items) {
                    let spent = a.started.elapsed().as_secs_f64();
                    if spent > 2.0 {
                        line.push(trf!("{} folders a second", grouped((a.done as f64 / spent).round() as usize)));
                    }
                }
                line.push(trf!("{} so far", clock(self.elapsed)));
                ui.label(small(line.join("  ·  ")));
                if let Some(a) = self.at.as_ref().filter(|a| !a.items) {
                    ui.add(egui::Label::new(small(a.folder.display().to_string())).truncate());
                    if a.far && !a.sure && self.elapsed > 2.0 {
                        ui.add(
                            egui::Label::new(small(
                                tr!("This is the first full search here, so nobody knows yet how many folders there are. \
                                 The next ones answer at once from what was read, and show the time left.")
                                .to_owned(),
                            ))
                            .wrap(),
                        );
                    }
                }
            });
        });
        // The time goes on also when the drive doesn't answer.
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn times_read_like_a_clock() {
        assert_eq!([7.9, 725.0, 3723.0].map(super::clock), ["0:07", "12:05", "1:02:03"]);
    }
}
