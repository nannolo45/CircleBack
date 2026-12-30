//! What the lists that aren't folders (search results, Clean up, the CircleBack
//! bin) share, so that they work alike: the Filter and Sort buttons, the search
//! box, and how clicks and keys select.

use super::*;
use crate::search::{LEVELS, Levels, ResultSort, sort_first, sort_then};

/// What the Filter button offers: words for the search box.
fn quick_filters() -> [(&'static str, &'static str); 12] {
    [
        (tr!("Folders"), "type:folder"),
        (tr!("Files"), "type:file"),
        (tr!("Images"), "type:image"),
        (tr!("Videos"), "type:video"),
        (tr!("Music"), "type:audio"),
        (tr!("Documents"), "type:doc"),
        (tr!("Archives"), "type:archive"),
        (tr!("Programs"), "type:program"),
        (tr!("Over 100 MB"), "size:>100MB"),
        (tr!("Over 1 GB"), "size:>1GB"),
        (tr!("This week"), "date:week"),
        (tr!("This year"), "date:year"),
    ]
}

pub(super) fn has_token(query: &str, token: &str) -> bool {
    query.split_whitespace().any(|x| x.eq_ignore_ascii_case(token))
}

/// Put `token` into a query in the place of what is `like` it, or take it out
/// if it is there.
pub(super) fn pick_token(query: &str, token: &str, like: impl Fn(&str) -> bool) -> String {
    let had = has_token(query, token);
    let mut words: Vec<&str> = query.split_whitespace().filter(|x| !like(x)).collect();
    if !had {
        words.push(token);
    }
    words.join(" ")
}

/// The Filter button. `more` adds entries of its own to the menu.
pub(super) fn filter_menu(ui: &mut Ui, pal: &Palette, query: &mut String, more: impl FnOnce(&mut Ui, &mut String)) {
    let on = !filter::chips(query).is_empty();
    let t = RichText::new(tr!("Filter")).color(if on { pal.accent } else { pal.text });
    ui.menu_button(t, |ui| {
        menu_look(ui);
        for (label, word) in quick_filters() {
            if menu_pick(ui, pal, label, has_token(query, word)).clicked() {
                // One type, one size: two would leave nothing.
                let kind = &word[..=word.find(':').unwrap_or(0)];
                *query = pick_token(query, word, |x| x.to_lowercase().starts_with(kind));
            }
        }
        more(ui, query);
        if !query.trim().is_empty() {
            ui.separator();
            if menu_pick(ui, pal, tr!("Clear filter"), false).clicked() {
                query.clear();
            }
        }
    });
}

/// The Sort button with its menu, which `open` opens. True if the order changed.
pub(super) fn sort_menu_button(ui: &mut Ui, pal: &Palette, sort: &mut Levels, fields: &[ResultSort], label: impl Fn(ResultSort) -> &'static str, open: bool) -> bool {
    let before = sort.clone();
    let Some(&(first, _)) = sort.first() else { return false };
    let name = super::sort_text(label(first));
    let name = if sort.len() > 1 { format!("{name}  +{}", sort.len() - 1) } else { name };
    // Stays open: an order is often put together from several levels.
    let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let (button, _) = egui::containers::menu::MenuButton::new(name).config(config).ui(ui, |ui| {
        menu_look(ui);
        ui.set_min_width(230.0);
        menu_caption(ui, pal, tr!("ORDER"));
        for (n, (k, up)) in before.iter().enumerate() {
            if *k == ResultSort::Best {
                menu_pick(ui, pal, label(*k), true);
            } else if menu_pick(ui, pal, &format!("{}. {}: {}", n + 1, label(*k), k.direction(*up)), true).on_hover_text(tr!("Click to turn it around")).clicked() {
                sort[n].1 = !up;
            }
        }
        if before.len() > 1 && menu_pick(ui, pal, tr!("Clear further levels"), false).clicked() {
            sort.truncate(1);
        }
        ui.separator();
        menu_caption(ui, pal, tr!("SORT BY"));
        for k in fields.iter().filter(|k| **k != first) {
            if menu_pick(ui, pal, label(*k), false).clicked() {
                sort_first(sort, *k);
            }
        }
        if before.len() < LEVELS && first != ResultSort::Best {
            ui.separator();
            menu_caption(ui, pal, tr!("Then by"));
            for k in fields.iter().filter(|k| **k != ResultSort::Best && before.iter().all(|l| l.0 != **k)) {
                ui.push_id(("then", *k as u8), |ui| {
                    if menu_pick(ui, pal, label(*k), false).clicked() {
                        sort_then(sort, *k);
                    }
                });
            }
        }
    });
    if open {
        egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&button));
    }
    *sort != before
}

/// The search box of a list. `focus` gives it the keyboard, with the caret
/// after what is there.
pub(super) fn find_box(ui: &mut Ui, id: Id, query: &mut String, hint: &str, width: f32, focus: &mut bool) -> egui::Response {
    if std::mem::take(focus) {
        let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        let end = egui::text::CCursor::new(query.chars().count());
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
        state.store(ui.ctx(), id);
        ui.ctx().memory_mut(|m| m.request_focus(id));
    }
    let r = ui.add(egui::TextEdit::singleline(query).id(id).hint_text(hint).desired_width(width).margin(vec2(8.0, 5.0)));
    if r.has_focus() && ui.input(|i| i.key_pressed(Key::ArrowDown)) {
        // Down goes from the box to the list, as in folders.
        r.surrender_focus();
    }
    r
}

/// What was typed while no box has the keyboard, if it can start a filter.
pub(super) fn typed_filter(i: &egui::InputState) -> String {
    let all: String = i.events.iter().filter_map(|e| if let egui::Event::Text(t) = e { Some(t.as_str()) } else { None }).collect();
    all.chars().filter(|c| !c.is_control()).collect::<String>().trim_start().to_owned()
}

/// What a click on a line does to the selection.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Click {
    /// Only this one is selected.
    Only,
    /// Ctrl: in or out.
    Toggle,
    /// Shift: everything from where the selection started.
    Range,
}

impl Click {
    /// `toggles`: a plain click does what Ctrl+click does (a tick box, or
    /// selection mode).
    pub fn of(m: Modifiers, toggles: bool) -> Self {
        if m.command {
            Click::Toggle
        } else if m.shift {
            Click::Range
        } else if toggles {
            Click::Toggle
        } else {
            Click::Only
        }
    }
}

/// What is selected in a list, by path, so it holds when the order changes.
/// All that is passed as `list` is what is shown, in that order.
#[derive(Default)]
pub(super) struct Picks {
    marked: HashSet<PathBuf>,
    cursor: Option<PathBuf>,
    /// Where a Shift selection starts.
    anchor: Option<PathBuf>,
    /// Bring the cursor into view.
    pub reveal: bool,
}

impl Picks {
    pub fn has(&self, p: &Path) -> bool {
        self.marked.contains(p)
    }

    pub fn is_cursor(&self, p: &Path) -> bool {
        self.cursor.as_deref() == Some(p)
    }

    pub fn cursor(&self, list: &[&Path]) -> Option<usize> {
        let c = self.cursor.as_ref()?;
        list.iter().position(|p| p == c)
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Only what can be seen stays selected.
    pub fn keep_shown(&mut self, list: &[&Path]) {
        let shown: HashSet<&Path> = list.iter().copied().collect();
        self.marked.retain(|p| shown.contains(p.as_path()));
        for p in [&mut self.cursor, &mut self.anchor] {
            p.take_if(|p| !shown.contains(p.as_path()));
        }
    }

    pub fn click(&mut self, list: &[&Path], row: usize, how: Click) {
        let Some(p) = list.get(row).map(|p| p.to_path_buf()) else { return };
        match how {
            Click::Only => self.marked = HashSet::from([p.clone()]),
            Click::Toggle => {
                if !self.marked.remove(&p) {
                    self.marked.insert(p.clone());
                }
            }
            Click::Range => {
                let start = self.anchor.as_ref().or(self.cursor.as_ref());
                let from = start.and_then(|a| list.iter().position(|p| p == a)).unwrap_or(row);
                self.marked = list[from.min(row)..=from.max(row)].iter().map(|p| p.to_path_buf()).collect();
                self.anchor = Some(list[from].to_path_buf());
                self.cursor = Some(p);
                return;
            }
        }
        self.anchor = Some(p.clone());
        self.cursor = Some(p);
    }

    /// Arrow keys. With `keep` (selection mode) only the cursor moves.
    pub fn step(&mut self, list: &[&Path], step: isize, shift: bool, keep: bool) {
        if list.is_empty() {
            return;
        }
        let to = step_pos(step, self.cursor(list), list.len());
        if shift {
            self.click(list, to, Click::Range);
        } else if keep {
            self.cursor = Some(list[to].to_path_buf());
        } else {
            self.click(list, to, Click::Only);
        }
        self.reveal = true;
    }

    pub fn all(&mut self, list: &[&Path]) {
        self.marked = list.iter().map(|p| p.to_path_buf()).collect();
    }

    pub fn invert(&mut self, list: &[&Path]) {
        self.marked = list.iter().filter(|p| !self.marked.contains(**p)).map(|p| p.to_path_buf()).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(names: &str) -> Vec<&Path> {
        names.split_inclusive(|_| true).map(Path::new).collect()
    }

    fn picked(p: &Picks, l: &[&Path]) -> String {
        l.iter().filter(|e| p.has(e)).map(|e| e.to_string_lossy()).collect()
    }

    #[test]
    fn clicks_select_as_in_folders() {
        let l = list("abcdef");
        let mut p = Picks::default();
        p.click(&l, 1, Click::Only);
        p.click(&l, 3, Click::Only);
        assert_eq!(picked(&p, &l), "d");
        p.click(&l, 1, Click::Toggle);
        assert_eq!(picked(&p, &l), "bd");
        p.click(&l, 3, Click::Toggle);
        assert_eq!(picked(&p, &l), "b");
        // From the last one that was clicked, in both directions.
        p.click(&l, 5, Click::Range);
        assert_eq!(picked(&p, &l), "def");
        p.click(&l, 2, Click::Range);
        assert_eq!(picked(&p, &l), "cd");
        p.all(&l);
        assert_eq!(picked(&p, &l), "abcdef");
        p.click(&l, 0, Click::Toggle);
        p.invert(&l);
        assert_eq!(picked(&p, &l), "a");
    }

    #[test]
    fn keys_select_as_in_folders() {
        let l = list("abcd");
        let mut p = Picks::default();
        p.step(&l, 1, false, false);
        assert_eq!(picked(&p, &l), "a");
        p.step(&l, 1, true, false);
        p.step(&l, 1, true, false);
        assert_eq!(picked(&p, &l), "abc");
        p.step(&l, -1, true, false);
        assert_eq!(picked(&p, &l), "ab");
        p.step(&l, isize::MAX, false, true);
        assert_eq!((picked(&p, &l).as_str(), p.cursor(&l)), ("ab", Some(3)));
        // Another order keeps the selection; what a filter hides leaves it.
        assert_eq!(picked(&p, &list("dcba")), "ba");
        p.keep_shown(&list("bc"));
        assert_eq!((picked(&p, &l).as_str(), p.cursor(&l)), ("b", None));
    }

    #[test]
    fn a_quick_filter_replaces_its_like() {
        let kind = |x: &str| x.starts_with("type:");
        assert_eq!(pick_token("rome type:image", "type:video", kind), "rome type:video");
        assert_eq!(pick_token("rome type:image", "type:image", kind), "rome");
        assert_eq!(pick_token("", "type:image", kind), "type:image");
        // Each of them is a word that the filter knows.
        for (_, w) in quick_filters() {
            assert_eq!(filter::chips(w).len(), 1, "{w}");
        }
    }
}
