//! Folder rules on screen: the Settings page with the rule editor, and the
//! preview shown before a run.

use std::path::{Path, PathBuf};

use egui::{Align, Key, Layout, RichText, Ui, vec2};

use super::{Action, App, Dialog, SettingsPage, close_x, primary_button, set_heading, set_hint};
use crate::fs;
use crate::ops::{Op, TRASH_NAME, UndoEntry, UndoStep};
use crate::rules::{Act, Cond, Kind, NameOp, Rule, RuleSet, Step};
use crate::theme::{self, Palette};

/// How long the status bar offers to undo an automatic run.
const NOTE_FOR: std::time::Duration = std::time::Duration::from_secs(60);

/// What the Settings page remembers while it is open.
#[derive(Default)]
pub(super) struct PageState {
    /// The rule being edited and its place in the list (None: a new one).
    /// Nothing changes until it is saved, so a half-typed folder never runs.
    pub edit: Option<(Option<usize>, Rule)>,
    folder_text: Option<String>,
    folder_error: Option<String>,
}

pub(super) struct SortDlg {
    folder: PathBuf,
    /// None while the folder is read.
    steps: Option<Result<Vec<(bool, Step)>, String>>,
}

impl App {
    /// Preview what the rules would do now (or set up rules first).
    pub(super) fn sort_by_rules(&mut self) {
        if !self.rules.rules.iter().any(|r| r.on) {
            self.status = Some((tr!("Add a rule first").to_owned(), false));
            self.apply(Action::OpenSettingsAt(SettingsPage::Rules));
            return;
        }
        self.settings = None;
        self.organizer.preview(&self.rules);
        self.dialog = Some(Dialog::SortByRules(Box::new(SortDlg {
            folder: self.rules.folder().unwrap_or_default(),
            steps: None,
        })));
    }

    pub(super) fn poll_rules(&mut self) {
        if let Some(p) = self.organizer.poll_preview()
            && let Some(Dialog::SortByRules(d)) = self.dialog.as_mut()
        {
            d.steps = Some(p.map(|v| v.into_iter().map(|s| (true, s)).collect()));
        }
    }

    /// The rules sorted new files by themselves. Kept apart from Ctrl+Z,
    /// which should undo what the user did last, not this.
    pub(super) fn auto_sorted(&mut self, message: String, is_error: bool, undo: Option<UndoEntry>) {
        if is_error {
            self.status = Some((message, true));
        } else if undo.is_some() {
            self.auto_note = Some((message, std::time::Instant::now()));
        }
        if let Some(u) = undo {
            crate::undo::push(&mut self.auto_undo, u);
        }
    }

    pub(super) fn undo_auto_sort(&mut self) {
        self.auto_note = None;
        if !self.undo_last(true) {
            self.status = Some((tr!("No automatic sorting to undo").to_owned(), false));
        }
    }

    /// What earlier runs left to undo goes below what this one did. `wait`
    /// for it, or see whether it is there.
    pub(super) fn undo_from_before(&mut self, wait: bool) {
        if let Some(t) = self.undo_before.take_if(|t| wait || t.is_finished()) {
            let (auto, own): (Vec<_>, Vec<_>) = t.join().unwrap_or_default().into_iter().partition(|u| u.auto);
            self.auto_undo.splice(0..0, auto);
            self.undo_stack.splice(0..0, own);
        }
    }

    /// Undo the last operation (or sorting by the rules by themselves). One
    /// from before the last start is asked about, as nobody may remember it.
    /// False when there is nothing.
    pub(super) fn undo_last(&mut self, auto: bool) -> bool {
        self.undo_from_before(true);
        let list = if auto { &mut self.auto_undo } else { &mut self.undo_stack };
        while let Some(mut u) = list.pop() {
            if u.old {
                self.dialog = Some(super::Dialog::Undo(Box::new(u.clone())));
                list.push(u);
                return true;
            }
            if crate::undo::take(&mut u) {
                self.start_undo(u);
                return true;
            }
        }
        false
    }

    /// The user said yes to this one.
    pub(super) fn undo_this(&mut self, u: &UndoEntry) {
        let list = if u.auto { &mut self.auto_undo } else { &mut self.undo_stack };
        let Some(mut u) = list.iter().rposition(|x| x.same_as(u)).map(|k| list.remove(k)) else { return };
        if crate::undo::take(&mut u) {
            self.start_undo(u);
        } else {
            self.status = Some((tr!("Another CircleBack window has already undone this").to_owned(), false));
        }
    }

    pub(super) fn start_undo(&mut self, u: UndoEntry) {
        // Files coming back into the sorted folder would look new.
        let back = u
            .steps
            .iter()
            .filter_map(|s| match s {
                UndoStep::MoveBack { was: p, .. } | UndoStep::FromBin { was: p, .. } | UndoStep::Restore(p) => Some(p.clone()),
                _ => None,
            })
            .collect();
        self.organizer.leave_alone(back);
        self.status = Some((trf!("Undoing {}", u.label), false));
        self.ops.submit(Op::Undo(u));
    }

    /// The status bar's "Sorted 2 new files · Undo".
    pub(super) fn sorted_badge(&mut self, ui: &mut Ui) {
        let Some((text, at)) = &self.auto_note else { return };
        let left = NOTE_FOR.saturating_sub(at.elapsed());
        if left.is_zero() {
            self.auto_note = None;
            return;
        }
        ui.ctx().request_repaint_after(left);
        let pal = self.pal;
        let r = ui
            .add(
                egui::Button::new(RichText::new(trf!("{text} · Undo")).size(theme::TEXT_S).color(pal.accent))
                    .fill(pal.tint(0.16))
                    .corner_radius(4.0),
            )
            .on_hover_text(tr!("Your folder rules sorted new files. Click to put them back"));
        self.ring_reg(super::Zone::Bottom, r.rect, Action::UndoAutoSort);
        if r.clicked() {
            self.actions.push(Action::UndoAutoSort);
        }
    }
}

/// Settings > Folder rules.
pub(super) fn page(
    ui: &mut Ui,
    pal: &Palette,
    st: &mut PageState,
    set: &mut RuleSet,
    problem: Option<String>,
    can_undo: bool,
    acts: &mut Vec<Action>,
) {
    let folder = set.folder().unwrap_or_default();
    if let Some((at, rule)) = st.edit.as_mut() {
        match editor(ui, pal, rule, at.is_none(), &folder) {
            Some(true) => {
                match *at {
                    Some(k) if k < set.rules.len() => set.rules[k] = rule.clone(),
                    // On top: a new rule is usually more specific than the
                    // general ones, which would take its files first.
                    _ => set.rules.insert(0, rule.clone()),
                }
                st.edit = None;
            }
            Some(false) => st.edit = None,
            None => {}
        }
        return;
    }
    set_heading(ui, tr!("Folder rules"));
    ui.add(
        egui::Label::new(
            tr!("Rules move files out of the way by name, type, size or age. Nothing is replaced or deleted for good, \
             folders and unfinished downloads are left alone, and every run can be undone."),
        )
        .wrap(),
    );
    ui.add_space(theme::SP_S);
    ui.horizontal(|ui| {
        ui.label(tr!("Folder to sort"));
        let text = st.folder_text.get_or_insert_with(|| folder.display().to_string());
        let r = ui.add(egui::TextEdit::singleline(text).desired_width(300.0));
        let mut new = None;
        if r.lost_focus() {
            let t = PathBuf::from(text.trim());
            if t != folder {
                new = Some(Some(t));
            } else {
                st.folder_error = None;
            }
        }
        if set.folder.is_some() && ui.button(tr!("Use Downloads")).clicked() {
            new = Some(None);
        }
        match new {
            Some(None) => {
                set.folder = None;
                (st.folder_text, st.folder_error) = (None, None);
            }
            Some(Some(t)) => {
                st.folder_error = crate::rules::folder_problem(&t);
                if st.folder_error.is_none() {
                    set.folder = Some(t);
                }
            }
            None => {}
        }
    });
    if let Some(e) = &st.folder_error {
        let t = trf!("{e}. Still using {}", folder.display());
        ui.label(RichText::new(t).color(ui.visuals().error_fg_color));
    }
    ui.checkbox(&mut set.auto, tr!("Sort new files by themselves while CircleBack is open"));
    if let Some(p) = problem.filter(|_| set.auto) {
        ui.label(RichText::new(trf!("Not sorting: {p}")).color(ui.visuals().error_fg_color));
    }
    set_hint(
        ui,
        pal,
        tr!("A new file is sorted a few seconds after it is complete. Files that are already in the folder, or that \
         arrive while CircleBack is closed, wait until you sort them yourself."),
    );
    ui.add_space(theme::SP_S);
    ui.horizontal(|ui| {
        let any = set.rules.iter().any(|r| r.on);
        if ui.add_enabled(any, primary_button(ui, tr!("Preview and sort now\u{2026}"))).clicked() {
            acts.push(Action::SortByRules);
        }
        if can_undo && ui.button(tr!("Undo the last automatic sorting")).clicked() {
            acts.push(Action::UndoAutoSort);
        }
    });

    set_heading(ui, tr!("Rules"));
    if set.rules.is_empty() {
        ui.label(RichText::new(tr!("No rules yet.")).color(pal.muted));
    } else {
        set_hint(ui, pal, tr!("The first rule in the list that fits a file decides where it goes."));
    }
    ui.horizontal(|ui| {
        if ui.button(tr!("Add a rule\u{2026}")).clicked() {
            st.edit = Some((None, Rule::default()));
        }
        if set.rules.is_empty() && ui.button(tr!("Add the usual rules")).on_hover_text(tr!("Images, Videos, Music, Documents, Archives and Programs, each into its own folder")).clicked() {
            set.rules = RuleSet::usual();
        }
    });
    ui.add_space(theme::SP_XS);
    let n = set.rules.len();
    let (mut swap, mut remove) = (None, None);
    for (k, r) in set.rules.iter_mut().enumerate() {
        ui.push_id(k, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut r.on, "").on_hover_text(tr!("Use this rule"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if close_x(ui, pal).on_hover_text(tr!("Remove this rule")).clicked() {
                        remove = Some(k);
                    }
                    if ui.button(tr!("Edit")).clicked() {
                        st.edit = Some((Some(k), r.clone()));
                    }
                    if ui.add_enabled(k + 1 < n, egui::Button::new(tr!("Down"))).clicked() {
                        swap = Some((k, k + 1));
                    }
                    if ui.add_enabled(k > 0, egui::Button::new(tr!("Up"))).clicked() {
                        swap = Some((k - 1, k));
                    }
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        let c = if r.on { pal.text } else { pal.faint };
                        ui.add(egui::Label::new(RichText::new(r.title()).strong().color(c)).truncate());
                        let mut d = r.describe();
                        if !r.auto || r.by_hand_only() {
                            d.push_str(tr!(" (only when you sort)"));
                        }
                        ui.add(egui::Label::new(RichText::new(d).size(theme::TEXT_S).color(pal.muted)).truncate());
                    });
                });
            });
        });
    }
    if let Some((a, b)) = swap {
        set.rules.swap(a, b);
    }
    if let Some(k) = remove {
        set.rules.remove(k);
    }
}

/// Some(true): save, Some(false): cancel.
fn editor(ui: &mut Ui, pal: &Palette, r: &mut Rule, new: bool, folder: &Path) -> Option<bool> {
    set_heading(ui, if new { tr!("New rule") } else { tr!("Edit rule") });
    ui.horizontal(|ui| {
        ui.label(tr!("Name"));
        ui.add(egui::TextEdit::singleline(&mut r.name).hint_text(tr!("Optional")).desired_width(300.0));
    });
    ui.add_space(theme::SP_S);
    ui.horizontal(|ui| {
        ui.label(tr!("Files that fit"));
        ui.selectable_value(&mut r.any, false, tr!("all of these"));
        ui.selectable_value(&mut r.any, true, tr!("any of these"));
    });
    let mut remove = None;
    let many = r.conds.len() > 1;
    for (k, c) in r.conds.iter_mut().enumerate() {
        ui.push_id(k, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if many && close_x(ui, pal).on_hover_text(tr!("Remove this condition")).clicked() {
                    remove = Some(k);
                }
                condition(ui, c);
            });
        });
    }
    if let Some(k) = remove {
        r.conds.remove(k);
    }
    if ui.button(tr!("Add a condition")).clicked() {
        r.conds.push(Cond::Name { op: NameOp::Contains, text: String::new() });
    }

    ui.add_space(theme::SP_M);
    ui.horizontal(|ui| {
        ui.label(tr!("Then"));
        let trash = r.act == Act::Trash;
        if ui.selectable_label(!trash, tr!("move to a folder")).clicked() && trash {
            r.act = Act::Move(String::new());
        }
        if ui.selectable_label(trash, trf!("move to the {TRASH_NAME}")).clicked() && !trash {
            r.act = Act::Trash;
            // Throwing files away by itself has to be asked for.
            r.auto = false;
        }
    });
    if let Act::Move(t) = &mut r.act {
        ui.add(egui::TextEdit::singleline(t).hint_text(tr!("Images, or a full path")).desired_width(420.0));
        set_hint(
            ui,
            pal,
            &trf!(
                "A plain name is a folder inside {}. Folders are made when needed. {{year}}, {{month}}, {{day}}, \
                 {{kind}} and {{ext}} are filled in from the file: Images/{{year}} gives Images/2026.",
                fs::display_name(folder)
            ),
        );
    }
    ui.add_space(theme::SP_S);
    if r.by_hand_only() {
        set_hint(
            ui,
            pal,
            tr!("\u{201c}Older than\u{201d} rules only run when you sort: files out of a ZIP or from another drive arrive \
             with old dates and would be taken right away."),
        );
    } else {
        ui.checkbox(&mut r.auto, tr!("Also for new files, when automatic sorting is on"));
    }
    ui.add_space(theme::SP_M);
    let problem = r.problem(folder);
    let mut done = None;
    ui.horizontal(|ui| {
        if ui.add_enabled(problem.is_none(), primary_button(ui, tr!("Save rule"))).clicked() {
            done = Some(true);
        }
        if ui.button(tr!("Cancel")).clicked() {
            done = Some(false);
        }
        if let Some(p) = problem {
            ui.label(RichText::new(p).size(theme::TEXT_S).color(pal.muted));
        }
    });
    done
}

fn condition(ui: &mut Ui, c: &mut Cond) {
    let kinds: [(&str, fn() -> Cond); 5] = [
        (tr!("Type"), || Cond::Kind(Vec::new())),
        (tr!("Name"), || Cond::Name { op: NameOp::Contains, text: String::new() }),
        (tr!("Extension"), || Cond::Ext(String::new())),
        (tr!("Size"), || Cond::Size { more: true, mb: 100.0 }),
        (tr!("Age"), || Cond::Age { older: true, days: 30 }),
    ];
    let now = match c {
        Cond::Kind(_) => 0,
        Cond::Name { .. } => 1,
        Cond::Ext(_) => 2,
        Cond::Size { .. } => 3,
        Cond::Age { .. } => 4,
    };
    egui::ComboBox::from_id_salt("what").width(96.0).selected_text(kinds[now].0).show_ui(ui, |ui| {
        for (k, (label, make)) in kinds.iter().enumerate() {
            if ui.selectable_label(k == now, *label).clicked() && k != now {
                *c = make();
            }
        }
    });
    match c {
        Cond::Kind(v) => {
            for k in Kind::ALL {
                let on = v.contains(&k);
                if ui.selectable_label(on, k.label()).clicked() {
                    if on {
                        v.retain(|x| *x != k);
                    } else {
                        v.push(k);
                    }
                }
            }
        }
        Cond::Name { op, text } => {
            egui::ComboBox::from_id_salt("op").width(96.0).selected_text(op.label()).show_ui(ui, |ui| {
                for o in NameOp::ALL {
                    ui.selectable_value(op, o, o.label());
                }
            });
            let hint = if *op == NameOp::Pattern { "invoice*.pdf; bill-??.pdf" } else { tr!("invoice") };
            ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(220.0));
        }
        Cond::Ext(text) => {
            ui.add(egui::TextEdit::singleline(text).hint_text("pdf, epub, tar.gz").desired_width(220.0));
        }
        Cond::Size { more, mb } => {
            ui.selectable_value(more, true, tr!("larger than"));
            ui.selectable_value(more, false, tr!("smaller than"));
            ui.add(egui::DragValue::new(mb).range(0.1..=1_000_000.0).max_decimals(1).suffix(tr!(" MB")));
        }
        Cond::Age { older, days } => {
            ui.selectable_value(older, true, tr!("older than"));
            ui.selectable_value(older, false, tr!("newer than"));
            let unit = if *days == 1 { tr!(" day").to_owned() } else { trf!(" days##unit") };
            ui.add(egui::DragValue::new(days).range(1..=36_500).suffix(unit));
        }
    }
}

/// The preview. Returns the job to start.
pub(super) fn sort_dialog(ui: &mut Ui, d: &mut SortDlg, close: &mut bool, act: &mut Option<Action>) -> Option<Op> {
    ui.set_width(620.0);
    let weak = ui.visuals().weak_text_color();
    let small = |t: String| RichText::new(t).size(theme::TEXT_S).color(weak);
    ui.heading(trf!("Sort {}", fs::display_name(&d.folder)));
    ui.add_space(theme::SP_XS);
    let mut chosen = 0;
    match &mut d.steps {
        None => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr!("Looking at the files\u{2026}"));
            });
        }
        Some(Err(e)) => {
            ui.label(RichText::new(e.as_str()).color(ui.visuals().error_fg_color));
        }
        Some(Ok(v)) if v.is_empty() => {
            ui.label(tr!("Nothing to sort: no file here fits a rule."));
        }
        Some(Ok(v)) => {
            ui.label(tr!("This is what will happen. Untick a file to leave it where it is."));
            ui.add_space(theme::SP_XS);
            egui::Frame::new()
                .fill(ui.visuals().extreme_bg_color)
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let rows = v.len();
                    egui::ScrollArea::vertical().max_height(340.0).auto_shrink([false, true]).show_rows(ui, 24.0, rows, |ui, range| {
                        for (on, s) in &mut v[range] {
                            ui.horizontal(|ui| {
                                ui.set_height(24.0);
                                ui.checkbox(on, "");
                                let w = ui.available_width();
                                let name = fs::display_name(&s.src);
                                let cell = |ui: &mut Ui, w: f32, t: RichText, hover: String| {
                                    ui.allocate_ui_with_layout(vec2(w, 24.0), Layout::left_to_right(Align::Center), |ui| {
                                        ui.set_min_width(w);
                                        ui.add(egui::Label::new(t).truncate()).on_hover_text(hover);
                                    });
                                };
                                cell(ui, w * 0.5, RichText::new(&name), format!("{name}, {}", fs::format_size(s.size)));
                                let mut to = match &s.to {
                                    None => trf!("the {TRASH_NAME}"),
                                    Some(p) => p.strip_prefix(&d.folder).unwrap_or(p).display().to_string(),
                                };
                                if s.taken {
                                    to.push_str(tr!(" (name taken, gets a number)"));
                                }
                                cell(ui, w * 0.44, RichText::new(trf!("to {to}")).color(weak), trf!("Rule: {}", s.rule));
                            });
                        }
                    });
                });
            chosen = v.iter().filter(|x| x.0).count();
            let bytes: u64 = v.iter().filter(|x| x.0).map(|x| x.1.size).sum();
            ui.label(small(trf!("{chosen} of {} files, {}. Ctrl+Z undoes it.", v.len(), fs::format_size(bytes))));
        }
    }
    ui.add_space(theme::SP_S);
    let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
    let mut go = false;
    ui.horizontal(|ui| {
        if chosen > 0 {
            let label = if chosen == 1 { tr!("Sort 1 file").to_owned() } else { trf!("Sort {chosen} files") };
            // Enter on a button or checkbox that has the focus belongs to it.
            let free = ui.ctx().memory(|m| m.focused().is_none());
            go = ui.add(primary_button(ui, &label)).clicked() || (enter && free);
        }
        if ui.button(if chosen > 0 { tr!("Cancel") } else { tr!("Close") }).clicked() || esc {
            *close = true;
        }
        if ui.button(tr!("Edit the rules\u{2026}")).clicked() {
            *close = true;
            *act = Some(Action::OpenSettingsAt(SettingsPage::Rules));
        }
    });
    if !go {
        return None;
    }
    *close = true;
    let Some(Ok(v)) = d.steps.take() else { return None };
    Some(Op::Organize { steps: v.into_iter().filter(|x| x.0).map(|x| x.1).collect(), auto: false })
}
