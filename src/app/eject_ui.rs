//! Ejecting drives: the button on a drive's card, the menu item, and getting
//! our own tabs and terminal out of the way first.

use super::*;

impl App {
    /// What leaves when this drive is ejected; empty when it can't be.
    fn ejects(&self, root: &Path) -> Vec<PathBuf> {
        self.drives.get(root).map(|d| d.eject.clone()).unwrap_or_default()
    }

    /// The menu item, for drives that can be ejected.
    pub(super) fn eject_item(&mut self, ui: &mut Ui, root: &Path) {
        let roots = self.ejects(root);
        if !roots.is_empty() && news_ui::menu_new(ui, &self.pal, tr!("Eject"), self.news.is_new(Spot::Eject)).clicked() {
            self.actions.push(Action::Eject(roots));
            ui.close();
        }
    }

    /// The drives on screen that can be ejected.
    pub(super) fn ejectable(&mut self) -> Vec<Vec<PathBuf>> {
        let all: Vec<PathBuf> = if cfg!(windows) {
            self.loader.get(&fs::root()).map(|l| l.entries.iter().map(|e| e.path.clone()).collect()).unwrap_or_default()
        } else {
            platform_drives(&fs::root())
        };
        all.iter().map(|p| self.ejects(p)).filter(|r| !r.is_empty()).collect()
    }

    /// The button on a drive's card, left of `right_top`. Returns its width.
    pub(super) fn eject_pill(&mut self, ui: &mut Ui, root: &Path, right_top: egui::Pos2) -> f32 {
        let roots = self.ejects(root);
        if roots.is_empty() {
            return 0.0;
        }
        let pal = self.pal;
        // As high as the Health button next to it.
        let h = ui.painter().layout_no_wrap("X".to_owned(), FontId::proportional(theme::TEXT_S), pal.text).size().y + 6.0;
        let rect = Rect::from_min_size(right_top - vec2(h + 6.0, 0.0), vec2(h + 6.0, h));
        let resp = ui.interact(rect, ui.scope_id().with(("eject", root)), Sense::click());
        let p = ui.painter();
        p.rect_filled(rect, h / 2.0, if resp.hovered() { pal.hover } else { Color32::TRANSPARENT });
        p.rect_stroke(rect, h / 2.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
        paint_glyph(p, Rect::from_center_size(rect.center(), Vec2::splat(12.0)), Glyph::Eject, pal.text);
        self.news.place(ui, &pal, Spot::Eject, &resp, false);
        if resp.on_hover_text(tr!("Eject, so that it is safe to unplug")).clicked() {
            self.actions.push(Action::Eject(roots));
        }
        rect.width() + theme::SP_S
    }

    pub(super) fn eject(&mut self, roots: Vec<PathBuf>) {
        self.ejecting.retain(|(id, _)| self.ops.active(*id));
        if roots.is_empty() || self.ejecting.iter().any(|(_, r)| r.iter().any(|p| roots.contains(p))) {
            return;
        }
        // Whatever we have open there would keep it from leaving.
        let cur = self.current_dir();
        if leave(&mut self.columns, &mut self.active, &roots) {
            self.back.push(cur);
            self.forward.clear();
            self.scroll_columns_to_active = true;
        }
        for t in self.tabs.iter_mut().chain(&mut self.other) {
            leave(&mut t.columns, &mut t.active, &roots);
        }
        if let Some(t) = &mut self.term
            && !t.exited
            && roots.iter().any(|r| t.dir.starts_with(r))
        {
            t.cd(&home_dir().unwrap_or_else(std::env::temp_dir));
        }
        let id = self.ops.submit(Op::Eject { roots: roots.clone() });
        self.ejecting.push((id, roots));
    }

    /// A job ended: if it ejected something, read the list of drives again.
    pub(super) fn eject_done(&mut self, id: u64) {
        let n = self.ejecting.len();
        self.ejecting.retain(|e| e.0 != id);
        if self.ejecting.len() < n {
            fs::forget_drive_names();
            self.drives.expire();
            self.loader.request(&fs::drives_dir());
        }
    }
}

/// Close the columns that show something on these drives. Whether the folder
/// in front was among them.
fn leave(columns: &mut Vec<Column>, active: &mut usize, roots: &[PathBuf]) -> bool {
    let Some(k) = columns.iter().position(|c| roots.iter().any(|r| c.dir.starts_with(r))) else { return false };
    let front = *active >= k;
    if front && !(k > 0 && fs::is_drives(&columns[k - 1].dir)) {
        *columns = chain_columns(&fs::drives_dir());
        *active = 0;
        return true;
    }
    columns.truncate(k);
    *active = (*active).min(k - 1);
    let c = &mut columns[k - 1];
    c.selected = None;
    c.sel_hint = None;
    c.anchor = None;
    c.marked.clear();
    front
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_leave_the_drive() {
        let col = |d: &str| Column::new(PathBuf::from(d));
        let gone = [PathBuf::from("/m/stick")];
        // Somewhere else, also with a name that starts the same.
        let (mut c, mut a) = (vec![col("/m"), col("/m/stick 2")], 1);
        assert!(!leave(&mut c, &mut a, &gone));
        assert_eq!((c.len(), a), (2, 1));
        // On it: to the drives.
        let (mut c, mut a) = (vec![col("/m/stick"), col("/m/stick/a")], 1);
        assert!(leave(&mut c, &mut a, &gone));
        assert!(c.len() == 1 && a == 0 && fs::is_drives(&c[0].dir));
        // Only looked at from the list of drives, which stays as it is.
        let (mut c, mut a) = (vec![Column::new(fs::drives_dir()), col("/m/stick"), col("/m/stick/a")], 2);
        c[0].selected = Some(gone[0].clone());
        assert!(leave(&mut c, &mut a, &gone));
        assert!(c.len() == 1 && a == 0 && !c[0].overview && c[0].selected.is_none());
        // Its content is shown next to the folder in front.
        let (mut c, mut a) = (vec![col("/m"), col("/m/stick")], 0);
        assert!(!leave(&mut c, &mut a, &gone));
        assert_eq!((c.len(), a), (1, 0));
        // The place of the tab in front is empty in the list of tabs.
        let (mut c, mut a) = (Vec::new(), 0);
        assert!(!leave(&mut c, &mut a, &gone));
    }
}
