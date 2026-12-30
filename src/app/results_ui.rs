//! The columns of search results: their titles, which resize them, and rows.

use super::*;
use crate::search::{Levels, ResultSort, sort_first, sort_then};

/// The narrowest a column can be dragged.
const MIN_NAME: f32 = 120.0;
const MIN_FOLDER: f32 = 60.0;
const MIN_FIELD: f32 = 50.0;
/// Space between a column's text and its edges.
const PAD: f32 = 8.0;
/// Where the names start, after the icon.
const NAME_X: f32 = 40.0;
pub(super) const TITLES_H: f32 = 26.0;

/// Widths of the result columns. The folder takes what the others leave.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(default)]
pub(super) struct ResultCols {
    /// Part of the whole width that the name (and icon) gets, so it holds up
    /// in lists of different widths.
    name: f32,
    date: f32,
    size: f32,
}

impl Default for ResultCols {
    fn default() -> Self {
        Self { name: 0.42, date: 110.0, size: 90.0 }
    }
}

impl ResultCols {
    /// Where the folder, date and size columns start in a row from `left` to
    /// `right`. In a narrow list the date and size give way first.
    pub(super) fn edges(&self, left: f32, right: f32) -> [f32; 3] {
        let w = (right - left).max(0.0);
        let fit = ((w - MIN_NAME - MIN_FOLDER).max(0.0) / (self.date + self.size).max(1.0)).min(1.0);
        let size = right - self.size * fit;
        let date = size - self.date * fit;
        let name = (left + w * self.name).min(date - MIN_FOLDER).max(left + MIN_NAME).min(date.max(left));
        [name, date, size]
    }

    /// Move the start of one column to `x`. Only the columns on both sides of
    /// that line change.
    fn move_edge(&mut self, k: usize, x: f32, left: f32, right: f32) {
        let [name, date, size] = self.edges(left, right);
        // Not `clamp`: in a very narrow list there is no room to move.
        let within = |lo: f32, hi: f32| x.min(hi).max(lo);
        match k {
            0 => self.name = (within(left + MIN_NAME, date - MIN_FOLDER) - left) / (right - left).max(1.0),
            1 => self.date = (size - within(name + MIN_FOLDER, size - MIN_FIELD)).round(),
            _ => {
                let x = within(date + MIN_FIELD, right - MIN_FIELD);
                self.date = (x - date).round();
                self.size = (right - x).round();
            }
        }
    }

    fn reset_edge(&mut self, k: usize) {
        let auto = Self::default();
        match k {
            0 => self.name = auto.name,
            1 => self.date = auto.date,
            _ => self.size = auto.size,
        }
    }

    /// Make the name column wider or narrower (from the keyboard).
    pub(super) fn widen_name(&mut self, by: f32, width: f32) {
        let x = self.edges(0.0, width)[0] + by;
        self.move_edge(0, x, 0.0, width);
    }
}

/// The titles above a list of files from different folders. Drag the line
/// between two to resize them, double-click it for the automatic width. A click
/// on a title sorts by it, Shift+click adds a level; true if that changed
/// `sort`. `label` names the fields.
pub(super) fn result_titles(ui: &mut Ui, pal: &Palette, cols: &mut ResultCols, sort: &mut Levels, label: impl Fn(ResultSort) -> &'static str) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), TITLES_H), Sense::hover());
    let (left, right) = (rect.left(), rect.right());
    let [name, date, size] = cols.edges(left, right);
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, pal.divider));
    let mut picked = None;
    let titles = [
        (ResultSort::Name, left + NAME_X - PAD, name, false),
        (ResultSort::Folder, name, date, false),
        (ResultSort::Modified, date, size, true),
        (ResultSort::Size, size, right - PAD, true),
    ];
    for (k, (by, l, r, at_right)) in titles.into_iter().enumerate() {
        let cell = Rect::from_min_max(egui::pos2(l, rect.top()), egui::pos2(r.max(l), rect.bottom()));
        let mut color = pal.muted;
        let mut arrow = None;
        let resp = ui
            .interact(cell, ui.scope_id().with(("result_title", k)), Sense::click())
            .on_hover_text(tr!("Click to sort, Shift+click to add as a further sort level"));
        if resp.hovered() {
            color = pal.text;
        }
        if resp.clicked() {
            picked = Some(by);
        }
        if let Some(level) = sort.iter().position(|l| l.0 == by) {
            color = pal.text;
            arrow = Some((level, sort[level].1));
        }
        let text = cell_text(ui, cell, label(by), theme::TEXT_S, color, at_right);
        if let (Some((level, ascending)), Some(text)) = (arrow, text) {
            let x = if at_right { text.left() - 9.0 } else { text.right() + 9.0 };
            let at = Rect::from_center_size(egui::pos2(x, cell.center().y), vec2(9.0, 11.0));
            if cell.contains_rect(at) {
                paint_arrow(ui.painter(), at, ascending, pal.accent);
                if sort.len() > 1 {
                    let to = if at_right { (at.left_center() - vec2(2.0, 0.0), Align2::RIGHT_CENTER) } else { (at.right_center() + vec2(2.0, 0.0), Align2::LEFT_CENTER) };
                    ui.painter().with_clip_rect(cell).text(to.0, to.1, (level + 1).to_string(), FontId::proportional(theme::TEXT_XS), pal.accent);
                }
            }
        }
    }
    for (k, x) in [name, date, size].into_iter().enumerate() {
        let grip = Rect::from_x_y_ranges(x - 4.0..=x + 4.0, rect.y_range());
        let id = ui.scope_id().with(("result_grip", k));
        let g = ui.interact(grip, id, Sense::click_and_drag());
        if g.hovered() || g.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            ui.painter().vline(x, rect.y_range(), Stroke::new(2.0, pal.accent));
        } else {
            ui.painter().vline(x, rect.y_range().shrink(6.0), Stroke::new(1.0, pal.divider));
        }
        if g.drag_started() {
            ui.data_mut(|d| d.insert_temp(id, x));
        }
        if g.dragged() {
            let start: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(x);
            let moved = ui.input(|i| i.pointer.press_origin().zip(i.pointer.latest_pos()).map_or(0.0, |(a, b)| b.x - a.x));
            cols.move_edge(k, start + moved, left, right);
        }
        if g.double_clicked() {
            cols.reset_edge(k);
        }
        g.on_hover_text(tr!("Drag to resize · Double-click: automatic width"));
    }
    let Some(by) = picked else { return false };
    if ui.input(|i| i.modifiers.shift) { sort_then(sort, by) } else { sort_first(sort, by) }
    true
}

/// One line of text in a column; what doesn't fit ends with "…". Returns
/// where it is, if there was room.
pub(super) fn cell_text(ui: &Ui, cell: Rect, text: &str, size: f32, color: Color32, at_right: bool) -> Option<Rect> {
    let room = cell.width() - 2.0 * PAD;
    if room <= 0.0 {
        return None;
    }
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat::simple(FontId::proportional(size), color));
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let galley = ui.painter().layout_job(job);
    let x = if at_right { cell.right() - PAD - galley.size().x } else { cell.left() + PAD };
    let at = Rect::from_min_size(egui::pos2(x, cell.center().y - galley.size().y / 2.0), galley.size());
    ui.painter().galley(at.min, galley, color);
    Some(at)
}

/// How a result is drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Picked {
    No,
    Yes,
    /// Only the cursor is on it; other results are the selected ones.
    CursorOnly,
}

/// One search result: icon, name, folder, date and size.
pub(super) fn result_row(ui: &mut Ui, pal: &Palette, cols: &ResultCols, e: &Entry, root: &Path, picked: Picked) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
    let row = rect.shrink2(vec2(6.0, 1.0));
    let on = picked == Picked::Yes;
    if on {
        ui.painter().rect_filled(row, pal.r, pal.sel_fill());
    } else if resp.hovered() {
        ui.painter().rect_filled(row, 5.0, pal.hover);
    }
    if picked == Picked::CursorOnly {
        ui.painter().rect_stroke(row, pal.r, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
    }
    let kind = if e.is_dir { IconKind::Folder } else { file_kind(&e.name) };
    paint_icon(
        ui.painter(),
        Rect::from_center_size(rect.left_center() + vec2(24.0, 0.0), vec2(15.0, 15.0)),
        kind,
        false,
    );
    let [name, date, size] = cols.edges(rect.left(), rect.right());
    let cell = |l: f32, r: f32| Rect::from_min_max(egui::pos2(l, rect.top()), egui::pos2(r.max(l), rect.bottom()));
    cell_text(ui, cell(rect.left() + NAME_X - PAD, name), &e.name, theme::TEXT_M, if on { pal.sel_text } else { pal.text }, false);
    let parent = e.path.parent();
    let folder = if fs::is_root(root) {
        parent.map(|p| p.display().to_string()).unwrap_or_default()
    } else {
        parent
            .and_then(|p| p.strip_prefix(root).ok())
            .map(|p| p.display().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| ".".to_owned())
    };
    let muted = if on { pal.sel_text.gamma_multiply(0.75) } else { pal.muted };
    cell_text(ui, cell(name, date), &folder, theme::TEXT_S, muted, false);
    cell_text(ui, cell(date, size), &fs::format_short_time(e.modified), theme::TEXT_S, muted, true);
    if !e.is_dir {
        cell_text(ui, cell(size, rect.right() - PAD), &fs::format_size(e.size), theme::TEXT_S, muted, true);
    }
    resp
}

/// `paths` without those inside another one of them: a folder and what it
/// holds are both found by a search, but the folder brings the rest along.
pub(super) fn outermost(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let all: HashSet<PathBuf> = paths.iter().cloned().collect();
    paths.into_iter().filter(|p| !p.ancestors().skip(1).any(|a| all.contains(a))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_a_line_moves_only_that_line() {
        let (left, right) = (10.0, 1010.0);
        for k in 0..3 {
            let mut c = ResultCols::default();
            let before = c.edges(left, right);
            c.move_edge(k, before[k] - 30.0, left, right);
            let after = c.edges(left, right);
            for j in 0..3 {
                let want = if j == k { before[j] - 30.0 } else { before[j] };
                assert!((after[j] - want).abs() < 1.0, "line {k}: {before:?} {after:?}");
            }
            c.reset_edge(k);
            assert_eq!(c.edges(left, right)[k], before[k]);
        }
    }

    #[test]
    fn columns_stay_in_order_at_any_width() {
        for w in [0.0, 100.0, 250.0, 400.0, 2000.0] {
            for k in 0..3 {
                for x in [-500.0, w / 2.0, 5000.0] {
                    let mut c = ResultCols::default();
                    c.move_edge(k, x, 0.0, w);
                    let [a, b, d] = c.edges(0.0, w);
                    assert!(0.0 <= a && a <= b && b <= d && d <= w, "{w} {k} {x}: {a} {b} {d}");
                }
            }
        }
    }

    #[test]
    fn a_folder_brings_what_it_holds() {
        let p = |v: &[&str]| v.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(outermost(p(&["/a/b", "/a", "/ab", "/c/d/e", "/c/d"])), p(&["/a", "/ab", "/c/d"]));
    }
}
