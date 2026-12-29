//! The drives overview: every drive as a card with its kind, how full it is
//! and the space left, and a button for its health. It is what the list of drives (`fs::drives_dir`) looks
//! like until a folder layout is picked for it.

use super::*;
use crate::info::{DRIVE_TTL, Drive};

/// Bar and text of a drive with little room left.
pub(super) const FULL: Color32 = Color32::from_rgb(0xe0, 0x5d, 0x44);

const CARD_MIN_W: f32 = 270.0;
const CARD_MAX_W: f32 = 420.0;
const CARD_H: f32 = 112.0;

/// Cards per row, and how wide each is, in `avail` points.
fn card_grid(avail: f32) -> (usize, f32) {
    let gap = theme::SP_M;
    let cols = (((avail + gap) / (CARD_MIN_W + gap)).floor() as usize).max(1);
    (cols, ((avail - gap * (cols - 1) as f32) / cols as f32).min(CARD_MAX_W))
}

/// "Local disk · NTFS"
fn describe(d: &Drive) -> String {
    let format = d.format.strip_prefix("fuse.").unwrap_or(&d.format);
    if format.is_empty() { d.kind.label().to_owned() } else { format!("{} · {format}", d.kind.label()) }
}

impl App {
    pub(super) fn drives_view(&mut self, ui: &mut Ui) {
        let a = self.active;
        let pal = self.pal;
        let full = ui.available_rect_before_wrap();
        ui.painter().rect_filled(full, 0.0, pal.over_sheet());
        let bg = ui.interact(full, ui.scope_id().with("drives_bg"), Sense::click());
        if bg.clicked() && blank_click(&bg) {
            self.actions.push(Action::ClearSelection(a));
        }
        bg.context_menu(|ui| {
            menu_look(ui);
            if self.menu_item(ui, tr!("Refresh"), keymap::Command::Refresh).clicked() {
                self.actions.push(Action::Refresh);
                ui.close();
            }
        });

        let Some(view) = self.column_view(a) else {
            ui.add_space(theme::SP_L);
            ui.horizontal(|ui| {
                ui.add_space(theme::SP_L);
                ui.spinner();
            });
            return;
        };
        let roots: Vec<PathBuf> = view.entries.iter().map(|e| e.path.clone()).collect();
        self.drives.refresh(&roots);
        // Keep the numbers current while they are on screen.
        ui.ctx().request_repaint_after(DRIVE_TTL);

        let pad = theme::SP_L;
        let (cols, card_w) = card_grid(full.width() - 2.0 * pad);
        let step = CARD_H + theme::SP_M;
        if self.drawing_focused {
            self.grid_cols = cols;
            self.grid_rows = ((full.height() / step).floor() as usize).max(1);
        }
        let reveal = std::mem::take(&mut self.columns[a].scroll_to_sel);
        let mut body = ui.new_child(egui::UiBuilder::new().max_rect(full).layout(egui::Layout::top_down(egui::Align::Min)));
        egui::ScrollArea::vertical().id_salt("drives_scroll").auto_shrink([false, false]).show(&mut body, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.add_space(pad);
            if view.len() == 0 {
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    let filtered = !self.columns[a].filter.is_empty();
                    ui.label(RichText::new(if filtered { tr!("No drive matches. Press Enter to search everywhere.") } else { tr!("No drives found") }).color(pal.muted));
                });
            }
            for r in 0..view.len().div_ceil(cols) {
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), step), Sense::hover());
                for c in 0..cols.min(view.len() - r * cols) {
                    let pos = r * cols + c;
                    let card = Rect::from_min_size(row.min + vec2(pad + c as f32 * (card_w + theme::SP_M), 0.0), vec2(card_w, CARD_H));
                    let e = view.get(pos);
                    let cursor = view.sel_pos == Some(pos);
                    if cursor && reveal {
                        ui.scroll_to_rect(card, None);
                    }
                    let marked = self.columns[a].marked.contains(&e.path);
                    self.drive_card(ui, a, e, marked || (cursor && self.columns[a].marked.is_empty()), cursor, card);
                }
            }
        });
    }

    fn drive_card(&mut self, ui: &mut Ui, col: usize, e: &Entry, selected: bool, cursor: bool, rect: Rect) {
        let pal = self.pal;
        let resp = ui.interact(rect, ui.scope_id().with(("drive", &e.path)), Sense::click());
        // Files can be dropped on a drive, and resting on it opens it.
        let zone = rect.intersect(ui.clip_rect());
        self.row_zones.push((zone, e.path.clone()));
        self.spring_zones.push((zone, self.spring_folder(col, &e.path)));

        let info = self.drives.get(&e.path).cloned();
        let answered = self.drives.answered(&e.path);
        let painter = ui.painter().clone();
        let r = pal.r + 3.0;
        painter.rect_filled(rect, r, if pal.glass() { pal.pane } else { pal.chrome });
        if selected {
            painter.rect_filled(rect, r, pal.tint(0.14));
        } else if resp.hovered() {
            painter.rect_filled(rect, r, pal.hover);
        }
        let on = (selected || cursor) && self.drawing_focused || self.drop_hover.as_ref() == Some(&e.path);
        painter.rect_stroke(rect, r, if on { Stroke::new(1.5, pal.accent) } else { Stroke::new(1.0, pal.border) }, egui::StrokeKind::Inside);

        let inner = rect.shrink2(vec2(theme::SP_L, theme::SP_M));
        let icon = Rect::from_min_size(inner.min, Vec2::splat(32.0));
        match self.icons.get(&e.path, &e.name, true, true) {
            Some(tex) => {
                let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                painter.image(tex, icon, uv, Color32::WHITE);
            }
            None => paint_icon(&painter, icon, IconKind::Drive, false),
        }
        let pill = if self.has_health(&e.path) { self.health_pill(ui, &e.path, inner.right_top()) } else { 0.0 };
        let pill = pill + self.eject_pill(ui, &e.path, inner.right_top() - vec2(pill, 0.0));
        let line = |at: egui::Pos2, w: f32, text: String, font: FontId, color: Color32| {
            let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(w.max(20.0));
            let g = painter.layout_job(job);
            painter.galley(at, g, color);
        };
        let small = FontId::proportional(theme::TEXT_S);
        let x = icon.right() + theme::SP_M;
        line(egui::pos2(x, inner.top()), inner.right() - x - pill, e.name.clone(), FontId::proportional(theme::TEXT_L), pal.text);
        let kind = info.as_ref().map(describe).unwrap_or_default();
        line(egui::pos2(x, inner.top() + 19.0), inner.right() - x - pill, kind, small.clone(), pal.muted);

        let foot = inner.bottom() - 14.0;
        match info.as_ref().and_then(|i| i.used().map(|u| (i, u))) {
            Some((i, used)) => {
                let fill = if i.nearly_full() { FULL } else { pal.accent };
                let bar = Rect::from_min_max(egui::pos2(inner.left(), foot - 14.0), egui::pos2(inner.right(), foot - 7.0));
                painter.rect_filled(bar, 3.5, pal.text.gamma_multiply(0.18));
                // Never thinner than its round ends.
                let w = if used > 0.0 { (bar.width() * used).max(bar.height()) } else { 0.0 };
                painter.rect_filled(Rect::from_min_size(bar.min, vec2(w, bar.height())), 3.5, fill);
                let pct = painter.layout_no_wrap(trf!("{:.0}% used", used * 100.0), small.clone(), if i.nearly_full() { FULL } else { pal.muted });
                let left = inner.right() - pct.size().x;
                let free = trf!("{} free of {}", fs::format_size(i.free), fs::format_size(i.total));
                line(egui::pos2(inner.left(), foot), left - inner.left() - theme::SP_S, free, small, pal.text);
                painter.galley(egui::pos2(left, foot), pct, pal.muted);
            }
            None => {
                let t = if answered { tr!("Free space not known") } else { tr!("Reading…") };
                line(egui::pos2(inner.left(), foot), inner.width(), t.to_owned(), small, pal.muted);
            }
        }

        let tip = match &info {
            Some(i) if i.total > 0 => trf!(
                "{}\nUsed: {}\nFree: {}\nCapacity: {}",
                e.path.display(),
                fs::format_size(i.total.saturating_sub(i.free)),
                fs::format_size(i.free),
                fs::format_size(i.total)
            ),
            _ => e.path.display().to_string(),
        };
        let resp = resp.on_hover_text(tip);
        self.item_input(ui, &resp, col, e, selected);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::info::DriveKind;

    #[test]
    fn cards_fit_the_width() {
        for w in [100.0, 270.0, 551.0, 552.0, 900.0, 2500.0] {
            let (cols, card) = card_grid(w);
            assert!(cols >= 1 && card <= CARD_MAX_W);
            assert!(card * cols as f32 + theme::SP_M * (cols - 1) as f32 <= w + 0.01, "{w}: {cols} x {card}");
        }
        assert_eq!(card_grid(551.0).0, 1);
        assert_eq!(card_grid(552.0).0, 2);
    }

    #[test]
    fn kind_and_format() {
        let d = |format: &str| Drive { kind: DriveKind::Removable, format: format.to_owned(), ..Drive::default() };
        assert_eq!(describe(&d("exFAT")), "Removable drive · exFAT");
        assert_eq!(describe(&d("")), "Removable drive");
    }

    #[test]
    fn going_to_the_drives_shows_the_overview() {
        let c = chain_columns(&fs::drives_dir());
        assert_eq!(c.len(), 1);
        assert!(c[0].overview);
        // A folder's own columns never do, the drives column on Windows included.
        let here = if cfg!(windows) { "C:\\Windows" } else { "/usr" };
        assert!(chain_columns(Path::new(here)).iter().all(|c| !c.overview));
    }
}
