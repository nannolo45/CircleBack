//! The CircleBack UI: Miller columns and a details view sharing one navigation model.
//!
//! Model: `columns` is the chain of directories from the virtual root to the
//! deepest open folder. Each column remembers its selected child. `active` is
//! the column with keyboard focus; the "current folder" is `columns[active].dir`.
//! The details view simply shows the active column, so switching views never
//! loses your place.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Align2, Color32, FontId, Id, Key, Modifiers, Rect, RichText, Sense, Stroke, Ui, vec2};
use serde::{Deserialize, Serialize};

use crate::clipboard;
use crate::fs::{self, Entry};
use crate::icons::Icons;
use crate::loader::Loader;
use crate::ops::{Op, Ops};
use crate::preview::Preview;
use crate::shell;

const ROW_H: f32 = 22.0;
const COL_W: f32 = 240.0;
const PREVIEW_W: f32 = 280.0;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum ViewMode {
    #[default]
    Columns,
    Details,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Created,
    Kind,
    Size,
}

/// Optional data columns shown next to the name, in both views.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Modified,
    Created,
    Kind,
    Size,
}

impl Field {
    const ALL: [Field; 4] = [Field::Modified, Field::Created, Field::Kind, Field::Size];

    fn label(self) -> &'static str {
        match self {
            Field::Modified => "Date modified",
            Field::Created => "Date created",
            Field::Kind => "Type",
            Field::Size => "Size",
        }
    }

    fn width(self) -> f32 {
        match self {
            Field::Modified | Field::Created => 122.0,
            Field::Kind => 92.0,
            Field::Size => 72.0,
        }
    }

    fn sort_key(self) -> SortKey {
        match self {
            Field::Modified => SortKey::Modified,
            Field::Created => SortKey::Created,
            Field::Kind => SortKey::Kind,
            Field::Size => SortKey::Size,
        }
    }

    fn right_aligned(self) -> bool {
        self == Field::Size
    }

    fn text(self, e: &Entry) -> String {
        match self {
            Field::Modified => fs::format_time(e.modified),
            Field::Created => fs::format_time(e.created),
            Field::Kind => fs::kind_label(e),
            Field::Size if e.is_dir => String::new(),
            Field::Size => fs::format_size(e.size),
        }
    }
}

/// Splits the space left of `right` into slots for `fields` (left, right edges).
fn field_slots(right: f32, fields: &[Field]) -> Vec<(Field, f32, f32)> {
    let mut x = right;
    let mut out: Vec<(Field, f32, f32)> = fields
        .iter()
        .rev()
        .map(|f| {
            let r = x;
            x -= f.width();
            (*f, x, r)
        })
        .collect();
    out.reverse();
    out
}

/// A named set of display settings, optionally tied to a folder.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SavedView {
    name: String,
    /// Legacy single folder (views saved before tabs existed).
    #[serde(default)]
    folder: Option<PathBuf>,
    /// Folders of the open tabs; empty means "layout only".
    #[serde(default)]
    tabs: Vec<PathBuf>,
    #[serde(default)]
    active_tab: usize,
    view: ViewMode,
    miller_fields: Vec<Field>,
    details_fields: Vec<Field>,
    sort: Sort,
    show_hidden: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sort {
    key: SortKey,
    ascending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            ascending: true,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Persisted {
    last_dir: Option<PathBuf>,
    view: ViewMode,
    show_hidden: bool,
    sort: Sort,
    miller_fields: Vec<Field>,
    details_fields: Vec<Field>,
    views: Vec<SavedView>,
    /// Name of the view opened at startup.
    default_view: Option<String>,
    last_tabs: Vec<PathBuf>,
    last_active_tab: usize,
}

impl Default for Persisted {
    fn default() -> Self {
        Self {
            last_dir: None,
            view: ViewMode::Columns,
            show_hidden: false,
            sort: Sort::default(),
            miller_fields: vec![Field::Modified, Field::Size],
            details_fields: vec![Field::Modified, Field::Kind, Field::Size],
            views: Vec::new(),
            default_view: None,
            last_tabs: Vec::new(),
            last_active_tab: 0,
        }
    }
}

struct ViewCache {
    generation: u64,
    filter: String,
    show_hidden: bool,
    sort: Sort,
    indices: Arc<Vec<usize>>,
}

struct Column {
    dir: PathBuf,
    selected: Option<PathBuf>,
    sel_hint: Option<usize>,
    /// Multi-selection. Empty means "just `selected`"; otherwise it holds
    /// every selected item, including `selected` (the cursor).
    marked: HashSet<PathBuf>,
    /// Start of a Shift range.
    anchor: Option<PathBuf>,
    filter: String,
    cache: Option<ViewCache>,
    /// Bring the selection into view on the next frame.
    scroll_to_sel: bool,
    /// Select the first item once the listing arrives (used when entering a folder).
    select_first: bool,
    last_offset: f32,
    last_view_h: f32,
}

impl Column {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            selected: None,
            sel_hint: None,
            marked: HashSet::new(),
            anchor: None,
            filter: String::new(),
            cache: None,
            scroll_to_sel: true,
            select_first: false,
            last_offset: 0.0,
            last_view_h: 400.0,
        }
    }
}

/// A snapshot of what a column shows this frame.
struct ColView {
    entries: Arc<Vec<Entry>>,
    indices: Arc<Vec<usize>>,
    sel_pos: Option<usize>,
    error: Option<String>,
}

impl ColView {
    fn len(&self) -> usize {
        self.indices.len()
    }
    fn get(&self, pos: usize) -> &Entry {
        &self.entries[self.indices[pos]]
    }
}

enum Dialog {
    Rename {
        from: PathBuf,
        name: String,
        focus: bool,
    },
    NewFolder {
        dir: PathBuf,
        name: String,
        focus: bool,
    },
    ConfirmDelete {
        paths: Vec<PathBuf>,
    },
    SaveView {
        name: String,
        with_folder: bool,
        startup: bool,
        focus: bool,
    },
    RenameView {
        index: usize,
        name: String,
        focus: bool,
    },
}

/// UI interactions are collected while drawing and applied afterwards, which
/// keeps borrowing simple and makes every action go through one place.
enum Action {
    Select {
        col: usize,
        path: PathBuf,
        is_dir: bool,
    },
    Activate {
        col: usize,
        path: PathBuf,
        is_dir: bool,
    },
    ToggleMark {
        col: usize,
        path: PathBuf,
    },
    RangeTo {
        col: usize,
        path: PathBuf,
    },
    SelectAll,
    ToggleField(Field),
    ApplyView(usize),
    SaveViewDialog,
    RenameViewDialog(usize),
    UpdateView(usize),
    DeleteView(usize),
    SetDefaultView(Option<String>),
    NewTab(PathBuf),
    /// Start dragging the current selection (which includes `path`).
    StartDrag(PathBuf),
    /// Show the Windows Explorer menu for the selection.
    ShellMenu,
    CloseTab(usize),
    SwitchTab(usize),
    FocusColumn(usize),
    Navigate(PathBuf),
    Back,
    Forward,
    Up,
    Refresh,
    SetView(ViewMode),
    ToggleHidden,
    SortBy(SortKey),
    Copy,
    Cut,
    Paste(PathBuf),
    Rename,
    Delete {
        permanent: bool,
    },
    NewFolder(PathBuf),
    CopyPath(PathBuf),
    EditPath,
}

/// Navigation state of a tab that is not in front. The tab in front keeps its
/// state directly in `App` (columns, active, back, forward).
#[derive(Default)]
struct TabState {
    columns: Vec<Column>,
    active: usize,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
}

pub struct App {
    icons: Icons,
    /// Native window handle (Windows), for shell menus and drag and drop.
    hwnd: Option<isize>,
    /// In-app drag in progress (platforms without native drag and drop).
    dragging: Option<Vec<PathBuf>>,
    /// Where things can be dropped, recorded while drawing: folder rows first,
    /// then whole columns. Used on the next frame.
    row_zones: Vec<(Rect, PathBuf)>,
    col_zones: Vec<(Rect, PathBuf)>,
    drop_hover: Option<PathBuf>,
    tabs: Vec<TabState>,
    tab: usize,
    loader: Loader,
    ops: Ops,
    columns: Vec<Column>,
    active: usize,
    view: ViewMode,
    show_hidden: bool,
    sort: Sort,
    path_edit: Option<String>,
    path_edit_focus: bool,
    dialog: Option<Dialog>,
    clipboard: Option<(Vec<PathBuf>, bool)>,
    status: Option<(String, bool)>,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    scroll_columns_to_active: bool,
    pending_select: Option<PathBuf>,
    places: Vec<(String, PathBuf)>,
    actions: Vec<Action>,
    copy_text: Option<String>,
    preview: Preview,
    miller_fields: Vec<Field>,
    details_fields: Vec<Field>,
    views: Vec<SavedView>,
    default_view: Option<String>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        setup_style(&ctx);
        egui_extras::install_image_loaders(&ctx);

        let persisted: Persisted = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();

        let home = home_dir();
        let startup_view = persisted
            .default_view
            .as_ref()
            .and_then(|n| persisted.views.iter().position(|v| &v.name == n));
        let cli_dir = std::env::args_os()
            .nth(1)
            .map(PathBuf::from)
            .filter(|p| p.is_dir());
        let has_cli_dir = cli_dir.is_some();
        let start = cli_dir
            .or(persisted.last_dir.clone().filter(|p| p.is_dir()))
            .or_else(|| home.clone())
            .unwrap_or_else(fs::root);

        let mut places = Vec::new();
        if let Some(h) = &home {
            places.push(("Home".to_owned(), h.clone()));
            for sub in [
                "Desktop",
                "Documents",
                "Downloads",
                "Pictures",
                "Music",
                "Videos",
            ] {
                let p = h.join(sub);
                if p.is_dir() {
                    places.push((sub.to_owned(), p));
                }
            }
        }

        let mut app = Self {
            loader: Loader::new(ctx.clone()),
            ops: Ops::new(ctx.clone()),
            icons: Icons::new(&ctx),
            hwnd: None,
            dragging: None,
            row_zones: Vec::new(),
            col_zones: Vec::new(),
            drop_hover: None,
            tabs: vec![TabState::default()],
            tab: 0,
            columns: Vec::new(),
            active: 0,
            view: persisted.view,
            show_hidden: persisted.show_hidden,
            sort: persisted.sort,
            path_edit: None,
            path_edit_focus: false,
            dialog: None,
            clipboard: None,
            status: None,
            back: Vec::new(),
            forward: Vec::new(),
            scroll_columns_to_active: true,
            pending_select: None,
            places,
            actions: Vec::new(),
            copy_text: None,
            preview: Preview::default(),
            miller_fields: persisted.miller_fields,
            details_fields: persisted.details_fields,
            views: persisted.views,
            default_view: persisted.default_view,
        };
        app.set_chain(&start);
        let last_tabs: Vec<PathBuf> = persisted
            .last_tabs
            .iter()
            .filter(|d| d.is_dir())
            .cloned()
            .collect();
        if !has_cli_dir && last_tabs.len() > 1 {
            app.open_tabs(&last_tabs, persisted.last_active_tab);
        }
        if let Some(k) = startup_view {
            // The startup view sets the layout; its folder is used unless a
            // folder was given on the command line.
            app.apply_view(k, !has_cli_dir);
            app.back.clear();
        }
        app
    }

    // ------------------------------------------------------------------
    // Navigation model

    fn current_dir(&self) -> PathBuf {
        self.columns[self.active].dir.clone()
    }

    fn selected_path(&self) -> Option<PathBuf> {
        self.columns[self.active].selected.clone()
    }

    /// Everything selected in the active column, in display order.
    fn selection(&mut self) -> Vec<PathBuf> {
        let a = self.active;
        if self.columns[a].marked.is_empty() {
            return self.selected_path().into_iter().collect();
        }
        let Some(view) = self.column_view(a) else {
            return Vec::new();
        };
        let marked = &self.columns[a].marked;
        (0..view.len())
            .map(|k| &view.get(k).path)
            .filter(|p| marked.contains(*p))
            .cloned()
            .collect()
    }

    /// Ctrl+click: add or remove one item from the selection.
    fn toggle_mark(&mut self, col: usize, path: PathBuf) {
        self.active = col;
        let c = &mut self.columns[col];
        if c.marked.is_empty() {
            if let Some(s) = c.selected.clone() {
                c.marked.insert(s);
            }
        }
        if !c.marked.remove(&path) {
            c.marked.insert(path.clone());
        }
        c.selected = Some(path.clone());
        c.anchor = Some(path);
        self.columns.truncate(col + 1);
        self.collapse_single_mark(col);
    }

    /// Shift+click / Shift+arrows: select the range from the anchor to `path`.
    fn range_to(&mut self, col: usize, path: PathBuf) {
        self.active = col;
        let Some(view) = self.column_view(col) else {
            return;
        };
        let find = |p: &Path| (0..view.len()).find(|&k| view.get(k).path == p);
        let Some(to) = find(&path) else { return };
        let c = &self.columns[col];
        let from = c
            .anchor
            .as_deref()
            .and_then(|a| find(a))
            .or(view.sel_pos)
            .unwrap_or(to);
        let (lo, hi) = (from.min(to), from.max(to));
        let marked: HashSet<PathBuf> = (lo..=hi).map(|k| view.get(k).path.clone()).collect();
        let anchor = view.get(from).path.clone();
        let c = &mut self.columns[col];
        c.marked = marked;
        c.anchor = Some(anchor);
        c.selected = Some(path);
        c.scroll_to_sel = true;
        self.columns.truncate(col + 1);
        self.collapse_single_mark(col);
    }

    fn select_all(&mut self) {
        let a = self.active;
        let Some(view) = self.column_view(a) else {
            return;
        };
        if view.len() == 0 {
            return;
        }
        let c = &mut self.columns[a];
        c.marked = (0..view.len()).map(|k| view.get(k).path.clone()).collect();
        if c.selected.is_none() {
            c.selected = Some(view.get(0).path.clone());
        }
        self.columns.truncate(a + 1);
        self.collapse_single_mark(a);
    }

    /// A multi-selection of one item is just a normal selection (which shows
    /// the folder's contents in the next column).
    fn collapse_single_mark(&mut self, col: usize) {
        let c = &mut self.columns[col];
        if c.marked.len() <= 1 {
            c.marked.clear();
            if let Some(p) = c.selected.clone() {
                if p.is_dir() && self.columns.len() == col + 1 {
                    self.columns.push(Column::new(p));
                }
            }
        }
    }

    /// Rebuild the column chain so that `dir` is the active column.
    fn set_chain(&mut self, dir: &Path) {
        let chain = fs::ancestors_from_root(dir);
        self.columns = chain.iter().map(|d| Column::new(d.clone())).collect();
        for i in 0..chain.len().saturating_sub(1) {
            self.columns[i].selected = Some(chain[i + 1].clone());
        }
        self.active = self.columns.len() - 1;
        self.columns[self.active].select_first = true;
        self.scroll_columns_to_active = true;
    }

    fn navigate(&mut self, dir: &Path, record: bool) {
        let cur = self.current_dir();
        if cur == dir {
            return;
        }
        if record {
            self.back.push(cur);
            self.forward.clear();
        }
        self.set_chain(dir);
    }

    fn select(&mut self, col: usize, path: PathBuf, is_dir: bool) {
        self.active = col;
        let c = &mut self.columns[col];
        c.anchor = Some(path.clone());
        if !c.marked.is_empty() {
            c.marked.clear();
            c.selected = None;
        }
        if c.selected.as_ref() != Some(&path) {
            c.selected = Some(path.clone());
            self.columns.truncate(col + 1);
            if is_dir {
                self.columns.push(Column::new(path));
            }
        } else if is_dir && self.columns.len() == col + 1 {
            self.columns.push(Column::new(path));
        }
        self.columns[col].scroll_to_sel = true;
        self.scroll_columns_to_active = true;
    }

    /// Enter the selected folder, or open the selected file.
    fn activate(&mut self, col: usize, path: PathBuf, is_dir: bool) {
        if is_dir {
            self.select(col, path, true);
            if self.view == ViewMode::Details {
                self.back.push(self.columns[col].dir.clone());
                self.forward.clear();
            }
            self.active = col + 1;
            let c = &mut self.columns[col + 1];
            if c.selected.is_none() {
                c.select_first = true;
            }
            self.scroll_columns_to_active = true;
        } else if let Err(e) = open::that_detached(&path) {
            self.status = Some((format!("Could not open {}: {e}", path.display()), true));
        }
    }

    fn go_up(&mut self) {
        if self.active > 0 {
            if self.view == ViewMode::Details {
                self.back.push(self.current_dir());
                self.forward.clear();
            }
            self.active -= 1;
            self.columns[self.active].scroll_to_sel = true;
            self.scroll_columns_to_active = true;
        }
    }

    fn column_view(&mut self, i: usize) -> Option<ColView> {
        let (show_hidden, sort) = (self.show_hidden, self.sort);
        let col = &mut self.columns[i];
        let listing = self.loader.get(&col.dir)?;
        let generation = listing.generation;
        let entries = listing.entries.clone();
        let error = listing.error.clone();

        let valid = matches!(&col.cache, Some(c) if c.generation == generation
            && c.filter == col.filter && c.show_hidden == show_hidden && c.sort == sort);
        if !valid {
            let needle = col.filter.to_lowercase();
            let mut indices: Vec<usize> = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    (show_hidden || !e.hidden)
                        && (needle.is_empty() || e.name_lower.contains(&needle))
                })
                .map(|(k, _)| k)
                .collect();
            sort_indices(&entries, &mut indices, sort);
            col.cache = Some(ViewCache {
                generation,
                filter: col.filter.clone(),
                show_hidden,
                sort,
                indices: Arc::new(indices),
            });
            col.sel_hint = None;
        }
        let indices = col
            .cache
            .as_ref()
            .map(|c| c.indices.clone())
            .unwrap_or_default();

        let sel_pos = col.selected.as_ref().and_then(|p| {
            if let Some(h) = col.sel_hint {
                if h < indices.len() && &entries[indices[h]].path == p {
                    return Some(h);
                }
            }
            let found = indices.iter().position(|&k| &entries[k].path == p);
            col.sel_hint = found;
            found
        });
        Some(ColView {
            entries,
            indices,
            sel_pos,
            error,
        })
    }

    /// Per-frame fix-ups that depend on freshly loaded listings.
    fn fixups(&mut self) {
        let a = self.active;
        let Some(view) = self.column_view(a) else {
            return;
        };

        if let Some(p) = self.pending_select.clone() {
            if let Some(pos) = (0..view.len()).find(|&k| view.get(k).path == p) {
                let e = view.get(pos);
                let is_dir = e.is_dir;
                self.pending_select = None;
                self.select(a, p, is_dir);
                return;
            }
        }

        let col = &self.columns[a];
        let need_first = col.select_first
            || (col.selected.is_some() && view.sel_pos.is_none() && !col.filter.is_empty());
        if need_first {
            if view.len() > 0 {
                let e = view.get(0);
                let (p, d) = (e.path.clone(), e.is_dir);
                self.columns[a].select_first = false;
                self.select(a, p, d);
            } else if self.columns[a].select_first {
                self.columns[a].select_first = false;
            }
        }
    }

    fn move_selection(&mut self, f: impl FnOnce(Option<usize>, usize) -> usize) {
        let a = self.active;
        let Some(view) = self.column_view(a) else {
            return;
        };
        if view.len() == 0 {
            return;
        }
        let pos = f(view.sel_pos, view.len()).min(view.len() - 1);
        let e = view.get(pos);
        self.select(a, e.path.clone(), e.is_dir);
    }

    fn page_rows(&self) -> usize {
        ((self.columns[self.active].last_view_h / ROW_H) as usize)
            .saturating_sub(1)
            .max(1)
    }

    // ------------------------------------------------------------------
    // Actions

    fn apply(&mut self, action: Action) {
        match action {
            Action::Select { col, path, is_dir } => self.select(col, path, is_dir),
            Action::ToggleMark { col, path } => self.toggle_mark(col, path),
            Action::RangeTo { col, path } => self.range_to(col, path),
            Action::SelectAll => self.select_all(),
            Action::ToggleField(f) => {
                let list = self.fields_for_view();
                if let Some(k) = list.iter().position(|x| *x == f) {
                    list.remove(k);
                } else {
                    // Keep the canonical order so columns don't jump around.
                    list.push(f);
                    list.sort_by_key(|x| Field::ALL.iter().position(|y| y == x));
                }
                self.scroll_columns_to_active = true;
            }
            Action::ApplyView(k) => self.apply_view(k, true),
            Action::SaveViewDialog => {
                self.dialog = Some(Dialog::SaveView {
                    name: format!("View {}", self.views.len() + 1),
                    with_folder: true,
                    startup: self.views.is_empty(),
                    focus: true,
                });
            }
            Action::RenameViewDialog(k) => {
                if let Some(v) = self.views.get(k) {
                    self.dialog = Some(Dialog::RenameView {
                        index: k,
                        name: v.name.clone(),
                        focus: true,
                    });
                }
            }
            Action::UpdateView(k) => {
                if let Some(v) = self.views.get(k).cloned() {
                    let with_folders = v.folder.is_some() || !v.tabs.is_empty();
                    self.views[k] = self.capture_view(v.name.clone(), with_folders);
                    self.status = Some((format!("Updated view {}", v.name), false));
                }
            }
            Action::DeleteView(k) => {
                if k < self.views.len() {
                    let v = self.views.remove(k);
                    if self.default_view.as_ref() == Some(&v.name) {
                        self.default_view = None;
                    }
                }
            }
            Action::SetDefaultView(name) => self.default_view = name,
            Action::NewTab(dir) => self.new_tab(&dir),
            Action::StartDrag(path) => {
                // Don't scroll the columns under the pointer while dragging.
                self.scroll_columns_to_active = false;
                let mut paths = self.selection();
                if !paths.contains(&path)
                    || self.columns[self.active].dir.as_path()
                        != path.parent().unwrap_or(Path::new(""))
                {
                    paths = vec![path];
                }
                match self.hwnd.filter(|_| shell::NATIVE) {
                    // Real OLE drag: works with Explorer, the desktop, other
                    // apps, and back into CircleBack (arrives as a file drop).
                    Some(hwnd) => {
                        if let Err(e) = shell::drag_out(hwnd, &paths) {
                            self.status = Some((format!("Drag failed: {e}"), true));
                        }
                    }
                    None => self.dragging = Some(paths),
                }
            }
            Action::ShellMenu => {
                let paths = self.selection();
                if let Some(hwnd) = self.hwnd {
                    if !paths.is_empty() {
                        if let Err(e) = shell::context_menu(hwnd, &paths) {
                            self.status = Some((format!("Menu failed: {e}"), true));
                        }
                    }
                }
            }
            Action::CloseTab(k) => self.close_tab(k),
            Action::SwitchTab(k) => self.switch_tab(k),
            Action::Activate { col, path, is_dir } => self.activate(col, path, is_dir),
            Action::FocusColumn(col) => {
                if col < self.columns.len() {
                    self.active = col;
                }
            }
            Action::Navigate(p) => self.navigate(&p, true),
            Action::Back => {
                if let Some(p) = self.back.pop() {
                    self.forward.push(self.current_dir());
                    self.set_chain(&p);
                }
            }
            Action::Forward => {
                if let Some(p) = self.forward.pop() {
                    self.back.push(self.current_dir());
                    self.set_chain(&p);
                }
            }
            Action::Up => self.go_up(),
            Action::Refresh => {
                self.loader.refresh_all();
                self.status = Some(("Refreshed".to_owned(), false));
            }
            Action::SetView(v) => {
                self.view = v;
                self.scroll_columns_to_active = true;
                self.columns[self.active].scroll_to_sel = true;
            }
            Action::ToggleHidden => self.show_hidden = !self.show_hidden,
            Action::SortBy(k) => {
                if self.sort.key == k {
                    self.sort.ascending = !self.sort.ascending;
                } else {
                    self.sort = Sort {
                        key: k,
                        ascending: true,
                    };
                }
            }
            Action::Copy | Action::Cut => {
                let cut = matches!(action, Action::Cut);
                let paths = self.selection();
                if paths.is_empty() || fs::is_root(&self.current_dir()) {
                    return;
                }
                let what = if paths.len() == 1 {
                    fs::display_name(&paths[0])
                } else {
                    format!("{} items", paths.len())
                };
                if clipboard::SYSTEM {
                    if let Err(e) = clipboard::write(&paths, cut) {
                        self.status = Some((format!("Clipboard error: {e}"), true));
                        return;
                    }
                } else {
                    // No system file clipboard here: put the paths on the text
                    // clipboard so they can at least be pasted elsewhere.
                    let text: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                    self.copy_text = Some(text.join("\n"));
                }
                self.clipboard = Some((paths, cut));
                self.status = Some((
                    format!("{} {what}", if cut { "Cut" } else { "Copied" }),
                    false,
                ));
            }
            Action::Paste(dir) => {
                if fs::is_root(&dir) && cfg!(windows) {
                    return;
                }
                // Prefer the system clipboard, so files copied in Explorer paste here.
                let clip = clipboard::read()
                    .map(|c| (c.paths, c.cut))
                    .or_else(|| self.clipboard.clone());
                if let Some((paths, cut)) = clip {
                    if cut {
                        self.ops.submit(Op::Move {
                            sources: paths,
                            dest_dir: dir.clone(),
                        });
                        self.clipboard = None;
                        clipboard::clear();
                    } else {
                        self.ops.submit(Op::Copy {
                            sources: paths,
                            dest_dir: dir.clone(),
                        });
                    }
                }
            }
            Action::Rename => {
                if let Some(p) = self.selected_path() {
                    if p.parent().is_some() && !fs::is_root(&self.current_dir()) {
                        let name = fs::display_name(&p);
                        self.dialog = Some(Dialog::Rename {
                            from: p,
                            name,
                            focus: true,
                        });
                    }
                }
            }
            Action::Delete { permanent } => {
                let paths = self.selection();
                if paths.is_empty() || fs::is_root(&self.current_dir()) {
                    return;
                }
                if permanent {
                    self.dialog = Some(Dialog::ConfirmDelete { paths });
                } else {
                    self.select_after_delete(&paths);
                    self.ops.submit(Op::Trash { paths });
                }
            }
            Action::NewFolder(dir) => {
                if !(fs::is_root(&dir) && cfg!(windows)) {
                    self.dialog = Some(Dialog::NewFolder {
                        dir,
                        name: "New folder".to_owned(),
                        focus: true,
                    });
                }
            }
            Action::CopyPath(p) => self.copy_text = Some(p.display().to_string()),
            Action::EditPath => {
                self.path_edit = Some(self.current_dir().display().to_string());
                self.path_edit_focus = true;
            }
        }
    }

    /// After deleting items, put the cursor on the nearest item that survives.
    fn select_after_delete(&mut self, deleted: &[PathBuf]) {
        let a = self.active;
        let Some(view) = self.column_view(a) else {
            return;
        };
        let gone: HashSet<&PathBuf> = deleted.iter().collect();
        let Some(pos) = (0..view.len()).find(|&k| gone.contains(&view.get(k).path)) else {
            return;
        };
        let next = (pos..view.len())
            .find(|&k| !gone.contains(&view.get(k).path))
            .or_else(|| (0..pos).rev().find(|&k| !gone.contains(&view.get(k).path)));
        match next {
            Some(n) => {
                let e = view.get(n);
                self.select(a, e.path.clone(), e.is_dir);
            }
            None => {
                self.columns[a].selected = None;
                self.columns.truncate(a + 1);
            }
        }
    }

    fn capture_view(&self, name: String, with_folder: bool) -> SavedView {
        SavedView {
            name,
            folder: None,
            tabs: if with_folder {
                self.tab_dirs()
            } else {
                Vec::new()
            },
            active_tab: self.tab,
            view: self.view,
            miller_fields: self.miller_fields.clone(),
            details_fields: self.details_fields.clone(),
            sort: self.sort,
            show_hidden: self.show_hidden,
        }
    }

    fn apply_view(&mut self, k: usize, use_folder: bool) {
        let Some(v) = self.views.get(k).cloned() else {
            return;
        };
        self.view = v.view;
        self.miller_fields = v.miller_fields;
        self.details_fields = v.details_fields;
        self.sort = v.sort;
        self.show_hidden = v.show_hidden;
        if use_folder {
            let mut dirs: Vec<PathBuf> = v.tabs.clone();
            if dirs.is_empty() {
                dirs.extend(v.folder.clone());
            }
            dirs.retain(|d| d.is_dir() || d.as_os_str().is_empty());
            if dirs.len() == 1 && self.tabs.len() == 1 {
                self.navigate(&dirs[0], true);
            } else if !dirs.is_empty() {
                self.open_tabs(&dirs, v.active_tab);
            }
        }
        self.scroll_columns_to_active = true;
        self.status = Some((format!("View: {}", v.name), false));
    }

    // ------------------------------------------------------------------
    // Tabs

    fn stash(&mut self) -> TabState {
        TabState {
            columns: std::mem::take(&mut self.columns),
            active: self.active,
            back: std::mem::take(&mut self.back),
            forward: std::mem::take(&mut self.forward),
        }
    }

    fn load(&mut self, t: TabState) {
        self.columns = t.columns;
        self.active = t.active.min(self.columns.len().saturating_sub(1));
        self.back = t.back;
        self.forward = t.forward;
        self.path_edit = None;
        self.pending_select = None;
        self.scroll_columns_to_active = true;
        if let Some(c) = self.columns.get_mut(self.active) {
            c.scroll_to_sel = true;
        }
    }

    fn switch_tab(&mut self, k: usize) {
        if k == self.tab || k >= self.tabs.len() {
            return;
        }
        let cur = self.stash();
        self.tabs[self.tab] = cur;
        let t = std::mem::take(&mut self.tabs[k]);
        self.load(t);
        self.tab = k;
    }

    fn new_tab(&mut self, dir: &Path) {
        let cur = self.stash();
        self.tabs[self.tab] = cur;
        self.tab += 1;
        self.tabs.insert(self.tab, TabState::default());
        self.set_chain(dir);
    }

    fn close_tab(&mut self, k: usize) {
        if self.tabs.len() <= 1 || k >= self.tabs.len() {
            return;
        }
        if k == self.tab {
            self.tabs.remove(k);
            let next = k.min(self.tabs.len() - 1);
            let t = std::mem::take(&mut self.tabs[next]);
            self.load(t);
            self.tab = next;
        } else {
            self.tabs.remove(k);
            if k < self.tab {
                self.tab -= 1;
            }
        }
    }

    /// Replace all tabs with one tab per folder.
    fn open_tabs(&mut self, dirs: &[PathBuf], active: usize) {
        if dirs.is_empty() {
            return;
        }
        self.tabs.clear();
        for d in dirs {
            self.set_chain(d);
            self.back.clear();
            self.forward.clear();
            let st = self.stash();
            self.tabs.push(st);
        }
        let active = active.min(self.tabs.len() - 1);
        let t = std::mem::take(&mut self.tabs[active]);
        self.load(t);
        self.tab = active;
    }

    fn tab_dir(&self, k: usize) -> PathBuf {
        if k == self.tab {
            self.current_dir()
        } else {
            let t = &self.tabs[k];
            t.columns
                .get(t.active)
                .map(|c| c.dir.clone())
                .unwrap_or_default()
        }
    }

    fn tab_dirs(&self) -> Vec<PathBuf> {
        (0..self.tabs.len()).map(|k| self.tab_dir(k)).collect()
    }

    fn tab_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for k in 0..self.tabs.len() {
                let name = fs::display_name(&self.tab_dir(k));
                let current = k == self.tab;
                let resp = ui
                    .add(egui::Button::selectable(current, name).min_size(vec2(90.0, 22.0)))
                    .on_hover_text(self.tab_dir(k).display().to_string());
                if resp.clicked() {
                    self.actions.push(Action::SwitchTab(k));
                }
                if resp.middle_clicked() {
                    self.actions.push(Action::CloseTab(k));
                }
                if self.tabs.len() > 1
                    && ui
                        .add(egui::Button::new(RichText::new("x").weak()).frame(false))
                        .on_hover_text("Close tab (Ctrl+W)")
                        .clicked()
                {
                    self.actions.push(Action::CloseTab(k));
                }
                ui.add_space(6.0);
            }
            if ui
                .add(egui::Button::new(" + ").frame(false))
                .on_hover_text("New tab (Ctrl+T)")
                .clicked()
            {
                self.actions.push(Action::NewTab(self.current_dir()));
            }
        });
    }

    fn fields_for_view(&mut self) -> &mut Vec<Field> {
        match self.view {
            ViewMode::Columns => &mut self.miller_fields,
            ViewMode::Details => &mut self.details_fields,
        }
    }

    /// Folder under a point, from the zones recorded last frame.
    fn zone_at(&self, pos: egui::Pos2) -> Option<PathBuf> {
        self.row_zones
            .iter()
            .chain(self.col_zones.iter())
            .find(|(r, _)| r.contains(pos))
            .map(|(_, p)| p.clone())
            .filter(|p| !(cfg!(windows) && fs::is_root(p)))
    }

    /// Pointer position for drag and drop. During a native drag Windows does
    /// not send mouse moves, so ask the OS directly.
    fn drop_pointer(&self, ctx: &egui::Context) -> Option<egui::Pos2> {
        if let Some((x, y)) = self.hwnd.and_then(shell::cursor_in_window) {
            let ppp = ctx.pixels_per_point();
            return Some(egui::pos2(x / ppp, y / ppp));
        }
        ctx.input(|i| i.pointer.latest_pos())
    }

    /// Files dropped on a folder: move within a drive, copy across drives
    /// (like Explorer). Shift forces move, Ctrl forces copy.
    fn drop_onto(&mut self, sources: Vec<PathBuf>, target: PathBuf, mods: Modifiers) {
        let sources: Vec<PathBuf> = sources
            .into_iter()
            .filter(|s| s.parent() != Some(target.as_path()) && *s != target)
            .collect();
        if sources.is_empty() {
            return;
        }
        let same_volume = |a: &Path, b: &Path| a.components().next() == b.components().next();
        let do_move = if mods.shift {
            true
        } else if mods.ctrl {
            false
        } else {
            same_volume(&sources[0], &target)
        };
        if do_move {
            self.ops.submit(Op::Move {
                sources,
                dest_dir: target,
            });
        } else {
            self.ops.submit(Op::Copy {
                sources,
                dest_dir: target,
            });
        }
    }

    /// Handles files dragged in from other apps (and native drags from
    /// ourselves), plus the in-app drag on other platforms.
    fn handle_drops(&mut self, ctx: &egui::Context) {
        let (hovering, dropped, mods) = ctx.input(|i| {
            (
                !i.raw.hovered_files.is_empty(),
                i.raw
                    .dropped_files
                    .iter()
                    .map(|f| f.path().to_path_buf())
                    .filter(|p| !p.as_os_str().is_empty())
                    .collect::<Vec<_>>(),
                i.modifiers,
            )
        });
        let pos = self.drop_pointer(ctx);
        let target = pos.and_then(|p| self.zone_at(p));

        if !dropped.is_empty() {
            if let Some(t) = target.clone() {
                self.drop_onto(dropped, t, mods);
            }
            self.drop_hover = None;
            return;
        }

        if let Some(paths) = self.dragging.clone() {
            let released = ctx.input(|i| i.pointer.any_released());
            let pos = ctx.input(|i| i.pointer.latest_pos());
            let target = pos
                .and_then(|p| self.zone_at(p))
                .filter(|t| !paths.contains(t));
            if released {
                self.dragging = None;
                self.drop_hover = None;
                if let Some(t) = target {
                    self.drop_onto(paths, t, mods);
                }
                return;
            }
            self.drop_hover = target;
            if let Some(p) = pos {
                let label = if paths.len() == 1 {
                    fs::display_name(&paths[0])
                } else {
                    format!("{} items", paths.len())
                };
                egui::Area::new(Id::unique("drag_label"))
                    .fixed_pos(p + vec2(14.0, 10.0))
                    .order(egui::Order::Tooltip)
                    .interactable(false)
                    .show(ctx, |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| ui.label(label));
                    });
            }
            return;
        }

        self.drop_hover = if hovering { target } else { None };
        if hovering {
            ctx.request_repaint();
        }
    }

    fn can_paste(&self) -> bool {
        self.clipboard.is_some() || clipboard::read().is_some()
    }

    // ------------------------------------------------------------------
    // Keyboard

    /// eframe's built-in clipboard shortcuts are turned off (they swallow
    /// Ctrl+V when the clipboard holds files rather than text). Re-create them
    /// here for text fields only, so Ctrl+C/X/V still work in the path bar and
    /// rename box.
    fn text_clipboard_shortcuts(&self, ctx: &egui::Context) {
        if !ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        ctx.input_mut(|i| {
            let events = std::mem::take(&mut i.events);
            for ev in events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = &ev
                {
                    if modifiers.command && !modifiers.alt && !modifiers.shift {
                        match key {
                            Key::C => {
                                i.events.push(egui::Event::Copy);
                                continue;
                            }
                            Key::X => {
                                i.events.push(egui::Event::Cut);
                                continue;
                            }
                            Key::V => {
                                let text = arboard::Clipboard::new()
                                    .ok()
                                    .and_then(|mut c| c.get_text().ok());
                                if let Some(t) = text {
                                    i.events.push(egui::Event::Paste(t.replace("\r\n", "\n")));
                                }
                                continue;
                            }
                            _ => {}
                        }
                    }
                }
                i.events.push(ev);
            }
        });
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        let text_focused = ctx.memory(|m| m.focused().is_some());
        if self.dialog.is_some() {
            return;
        }
        // Shortcuts that work everywhere.
        let mut acts = Vec::new();
        let (dir0, tab, ntabs) = (self.current_dir(), self.tab, self.tabs.len());
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::COMMAND, Key::L) || i.consume_key(Modifiers::NONE, Key::F4)
            {
                acts.push(Action::EditPath);
            }
            if i.consume_key(Modifiers::NONE, Key::F5) {
                acts.push(Action::Refresh);
            }
            if i.consume_key(Modifiers::COMMAND, Key::Num1) {
                acts.push(Action::SetView(ViewMode::Columns));
            }
            if i.consume_key(Modifiers::COMMAND, Key::Num2) {
                acts.push(Action::SetView(ViewMode::Details));
            }
            if i.consume_key(Modifiers::COMMAND, Key::H) {
                acts.push(Action::ToggleHidden);
            }
            if i.consume_key(Modifiers::ALT, Key::ArrowLeft) {
                acts.push(Action::Back);
            }
            if i.consume_key(Modifiers::ALT, Key::ArrowRight) {
                acts.push(Action::Forward);
            }
            if i.consume_key(Modifiers::ALT, Key::ArrowUp) {
                acts.push(Action::Up);
            }
            if i.consume_key(Modifiers::COMMAND, Key::T) {
                acts.push(Action::NewTab(dir0.clone()));
            }
            if i.consume_key(Modifiers::COMMAND, Key::W) {
                acts.push(Action::CloseTab(tab));
            }
            if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Tab) {
                acts.push(Action::SwitchTab((tab + ntabs - 1) % ntabs));
            }
            if i.consume_key(Modifiers::COMMAND, Key::Tab) {
                acts.push(Action::SwitchTab((tab + 1) % ntabs));
            }
        });
        for a in acts {
            self.apply(a);
        }
        if text_focused || self.path_edit.is_some() {
            return;
        }

        let dir = self.current_dir();
        let page = self.page_rows();
        let mut acts = Vec::new();
        let mut moves: Vec<isize> = Vec::new();
        let mut range_moves: Vec<isize> = Vec::new();
        let mut typed = String::new();
        let (mut copy, mut cut, mut paste) = (false, false, false);
        let mut backspace = false;
        let mut escape = false;
        ctx.input_mut(|i| {
            for ev in &i.events {
                match ev {
                    egui::Event::Text(t) => typed.push_str(t),
                    egui::Event::Copy => copy = true,
                    egui::Event::Cut => cut = true,
                    egui::Event::Paste(_) | egui::Event::PasteImage(_) => paste = true,
                    _ => {}
                }
            }
            copy |= i.consume_key(Modifiers::COMMAND, Key::C);
            cut |= i.consume_key(Modifiers::COMMAND, Key::X);
            paste |= i.consume_key(Modifiers::COMMAND, Key::V);
            for (key, step) in [
                (Key::ArrowDown, 1),
                (Key::ArrowUp, -1),
                (Key::PageDown, page as isize),
                (Key::PageUp, -(page as isize)),
                (Key::Home, isize::MIN),
                (Key::End, isize::MAX),
            ] {
                if i.consume_key(Modifiers::SHIFT, key) {
                    range_moves.push(step);
                }
            }
            if i.consume_key(Modifiers::COMMAND, Key::A) {
                acts.push(Action::SelectAll);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                moves.push(1);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                moves.push(-1);
            }
            if i.consume_key(Modifiers::NONE, Key::PageDown) {
                moves.push(page as isize);
            }
            if i.consume_key(Modifiers::NONE, Key::PageUp) {
                moves.push(-(page as isize));
            }
            if i.consume_key(Modifiers::NONE, Key::Home) {
                moves.push(isize::MIN);
            }
            if i.consume_key(Modifiers::NONE, Key::End) {
                moves.push(isize::MAX);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowRight)
                || i.consume_key(Modifiers::NONE, Key::Enter)
            {
                acts.push(Action::EditPath); // placeholder, replaced below
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                acts.push(Action::Up);
            }
            backspace = i.consume_key(Modifiers::NONE, Key::Backspace);
            escape = i.consume_key(Modifiers::NONE, Key::Escape);
            if i.consume_key(Modifiers::NONE, Key::F2) {
                acts.push(Action::Rename);
            }
            if i.consume_key(Modifiers::SHIFT, Key::Delete) {
                acts.push(Action::Delete { permanent: true });
            }
            if i.consume_key(Modifiers::NONE, Key::Delete) {
                acts.push(Action::Delete { permanent: false });
            }
            if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::N) {
                acts.push(Action::NewFolder(dir.clone()));
            }
        });

        for m in range_moves {
            let a = self.active;
            if let Some(view) = self.column_view(a) {
                if view.len() > 0 {
                    let len = view.len();
                    let to = step_pos(m, view.sel_pos, len);
                    let p = view.get(to).path.clone();
                    self.range_to(a, p);
                }
            }
        }
        for m in moves {
            self.move_selection(|cur, len| step_pos(m, cur, len));
        }
        for a in acts {
            match a {
                Action::EditPath => {
                    // Right / Enter: enter folder or open file.
                    let a = self.active;
                    if let Some(view) = self.column_view(a) {
                        if let Some(pos) = view.sel_pos {
                            let e = view.get(pos);
                            let (p, d) = (e.path.clone(), e.is_dir);
                            self.activate(a, p, d);
                        }
                    }
                }
                other => self.apply(other),
            }
        }
        if copy {
            self.apply(Action::Copy);
        }
        if cut {
            self.apply(Action::Cut);
        }
        if paste {
            self.apply(Action::Paste(self.current_dir()));
        }

        // Type-to-filter on the active column.
        let a = self.active;
        let typed: String = typed.chars().filter(|c| !c.is_control()).collect();
        if !typed.is_empty() {
            self.columns[a].marked.clear();
            self.columns[a].filter.push_str(&typed);
            self.columns[a].selected = None;
            self.columns[a].select_first = true;
            self.columns.truncate(a + 1);
        }
        if backspace {
            if self.columns[a].filter.is_empty() {
                self.go_up();
            } else {
                self.columns[a].filter.pop();
                self.columns[a].scroll_to_sel = true;
            }
        }
        if escape && !self.columns[a].filter.is_empty() {
            self.columns[a].filter.clear();
            self.columns[a].scroll_to_sel = true;
        }
    }

    // ------------------------------------------------------------------
    // Drawing

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if tool_button(ui, Glyph::Back, !self.back.is_empty())
                .on_hover_text("Back (Alt+Left)")
                .clicked()
            {
                self.actions.push(Action::Back);
            }
            if tool_button(ui, Glyph::Forward, !self.forward.is_empty())
                .on_hover_text("Forward (Alt+Right)")
                .clicked()
            {
                self.actions.push(Action::Forward);
            }
            if tool_button(ui, Glyph::Up, self.active > 0)
                .on_hover_text("Up (Alt+Up / Backspace)")
                .clicked()
            {
                self.actions.push(Action::Up);
            }
            if tool_button(ui, Glyph::Refresh, true)
                .on_hover_text("Refresh (F5)")
                .clicked()
            {
                self.actions.push(Action::Refresh);
            }
            ui.separator();

            let right_w = 330.0;
            let path_w = (ui.available_width() - right_w).max(120.0);
            if let Some(text) = self.path_edit.as_mut() {
                let resp = ui.add_sized(
                    [path_w, 22.0],
                    egui::TextEdit::singleline(text).id(Id::unique("path_edit")),
                );
                if self.path_edit_focus {
                    resp.request_focus();
                    self.path_edit_focus = false;
                }
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if enter {
                    let p = PathBuf::from(text.trim());
                    if p.is_dir() || (cfg!(windows) && text.trim().is_empty()) {
                        self.actions.push(Action::Navigate(p));
                    } else if p.is_file() {
                        if let Some(par) = p.parent() {
                            self.actions.push(Action::Navigate(par.to_path_buf()));
                            self.pending_select = Some(p);
                        }
                    } else {
                        self.status = Some((format!("Not found: {}", text.trim()), true));
                    }
                    self.path_edit = None;
                } else if resp.lost_focus() {
                    self.path_edit = None;
                }
            } else {
                let (rect, resp) = ui.allocate_exact_size(vec2(path_w, 22.0), Sense::click());
                ui.painter()
                    .rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect.shrink2(vec2(4.0, 0.0)))
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                child.spacing_mut().item_spacing.x = 0.0;
                let chain: Vec<PathBuf> = self.columns[..=self.active]
                    .iter()
                    .map(|c| c.dir.clone())
                    .collect();
                for (k, d) in chain.iter().enumerate() {
                    if k > 0 {
                        child.label(RichText::new(" › ").weak());
                    }
                    if child
                        .add(egui::Button::new(fs::display_name(d)).frame(false))
                        .clicked()
                    {
                        self.actions.push(Action::Navigate(d.clone()));
                    }
                }
                if resp.clicked() {
                    self.actions.push(Action::EditPath);
                }
            }

            ui.separator();
            let fields = match self.view {
                ViewMode::Columns => self.miller_fields.clone(),
                ViewMode::Details => self.details_fields.clone(),
            };
            ui.menu_button("Fields", |ui| {
                ui.label(RichText::new("Shown in this layout").small().weak());
                for f in Field::ALL {
                    let mut on = fields.contains(&f);
                    if ui.checkbox(&mut on, f.label()).changed() {
                        self.actions.push(Action::ToggleField(f));
                    }
                }
            })
            .response
            .on_hover_text("Choose the columns of data shown next to names");
            ui.menu_button("Sort", |ui| {
                for (k, label) in [
                    (SortKey::Name, "Name"),
                    (SortKey::Modified, "Date modified"),
                    (SortKey::Created, "Date created"),
                    (SortKey::Kind, "Type"),
                    (SortKey::Size, "Size"),
                ] {
                    let arrow = if self.sort.key == k {
                        if self.sort.ascending {
                            "  (ascending)"
                        } else {
                            "  (descending)"
                        }
                    } else {
                        ""
                    };
                    if ui
                        .selectable_label(self.sort.key == k, format!("{label}{arrow}"))
                        .clicked()
                    {
                        self.actions.push(Action::SortBy(k));
                    }
                }
            });
            ui.separator();
            let mut v = self.view;
            if ui
                .selectable_value(&mut v, ViewMode::Columns, "Columns")
                .on_hover_text("Ctrl+1")
                .clicked()
            {
                self.actions.push(Action::SetView(ViewMode::Columns));
            }
            if ui
                .selectable_value(&mut v, ViewMode::Details, "Details")
                .on_hover_text("Ctrl+2")
                .clicked()
            {
                self.actions.push(Action::SetView(ViewMode::Details));
            }
            if ui
                .selectable_label(self.show_hidden, "Hidden")
                .on_hover_text("Show hidden files (Ctrl+H)")
                .clicked()
            {
                self.actions.push(Action::ToggleHidden);
            }
        });
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.label(RichText::new("Views").small().weak());
                for (k, v) in self.views.clone().into_iter().enumerate() {
                    let is_default = self.default_view.as_ref() == Some(&v.name);
                    let label = if is_default {
                        RichText::new(format!("{}  · startup", v.name))
                    } else {
                        RichText::new(&v.name)
                    };
                    let hover = if !v.tabs.is_empty() {
                        let names: Vec<String> =
                            v.tabs.iter().map(|d| d.display().to_string()).collect();
                        format!("Opens {} tab(s):\n{}", v.tabs.len(), names.join("\n"))
                    } else if let Some(f) = &v.folder {
                        format!("Opens {}", f.display())
                    } else {
                        "Layout only (keeps the current folders)".to_owned()
                    };
                    let resp = ui.selectable_label(false, label).on_hover_text(hover);
                    if resp.clicked() {
                        self.actions.push(Action::ApplyView(k));
                    }
                    resp.context_menu(|ui| {
                        if is_default {
                            if ui.button("Don't open at startup").clicked() {
                                self.actions.push(Action::SetDefaultView(None));
                                ui.close();
                            }
                        } else if ui.button("Open at startup").clicked() {
                            self.actions
                                .push(Action::SetDefaultView(Some(v.name.clone())));
                            ui.close();
                        }
                        if ui.button("Update with current settings").clicked() {
                            self.actions.push(Action::UpdateView(k));
                            ui.close();
                        }
                        if ui.button("Rename").clicked() {
                            self.actions.push(Action::RenameViewDialog(k));
                            ui.close();
                        }
                        if ui.button("Delete").clicked() {
                            self.actions.push(Action::DeleteView(k));
                            ui.close();
                        }
                    });
                }
                if ui
                    .add(
                        egui::Button::new(RichText::new("+ Save current view").weak()).frame(false),
                    )
                    .clicked()
                {
                    self.actions.push(Action::SaveViewDialog);
                }
                ui.add_space(8.0);
                ui.label(RichText::new("Places").small().weak());
                let cur = self.current_dir();
                for (name, p) in self.places.clone() {
                    if ui.selectable_label(cur == p, name).clicked() {
                        self.actions.push(Action::Navigate(p));
                    }
                }
                ui.add_space(8.0);
                let root = fs::root();
                ui.label(
                    RichText::new(if cfg!(windows) { "This PC" } else { "Computer" })
                        .small()
                        .weak(),
                );
                if cfg!(windows) {
                    let drives: Vec<PathBuf> = self
                        .loader
                        .get(&root)
                        .map(|l| l.entries.iter().map(|e| e.path.clone()).collect())
                        .unwrap_or_default();
                    for d in drives {
                        if ui
                            .selectable_label(cur == d, fs::display_name(&d))
                            .clicked()
                        {
                            self.actions.push(Action::Navigate(d));
                        }
                    }
                } else if ui.selectable_label(cur == root, "/").clicked() {
                    self.actions.push(Action::Navigate(root));
                }
            });
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let a = self.active;
            if let Some(view) = self.column_view(a) {
                let total = view
                    .entries
                    .iter()
                    .filter(|e| self.show_hidden || !e.hidden)
                    .count();
                if view.len() != total {
                    ui.label(format!("{} of {} items", view.len(), total));
                } else {
                    ui.label(format!("{} items", view.len()));
                }
                let marked = self.columns[a].marked.len();
                if marked > 1 {
                    ui.separator();
                    ui.label(format!("{marked} selected"));
                } else if let Some(pos) = view.sel_pos {
                    let e = view.get(pos);
                    ui.separator();
                    if e.is_dir {
                        ui.label(&e.name);
                    } else {
                        ui.label(format!("{}  ·  {}", e.name, fs::format_size(e.size)));
                    }
                }
            } else {
                ui.spinner();
                ui.label("Loading…");
            }
            let filter = self.columns[a].filter.clone();
            if !filter.is_empty() {
                ui.separator();
                ui.label(RichText::new(format!("Filter: {filter}  (Esc to clear)")).strong());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(r) = &self.ops.running {
                    ui.label(r);
                    ui.spinner();
                } else if let Some((msg, err)) = &self.status {
                    let t = RichText::new(msg);
                    ui.label(if *err {
                        t.color(ui.visuals().error_fg_color)
                    } else {
                        t.weak()
                    });
                }
            });
        });
    }

    fn columns_view(&mut self, ui: &mut Ui) {
        let scroll_to_active = std::mem::take(&mut self.scroll_columns_to_active);
        let n = self.columns.len();
        let col_w = COL_W + self.miller_fields.iter().map(|f| f.width()).sum::<f32>();
        let height = ui.available_height();
        egui::ScrollArea::horizontal()
            .id_salt("miller")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for i in 0..n {
                        let (rect, _) = ui.allocate_exact_size(vec2(col_w, height), Sense::hover());
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect)
                                .id_salt(("col", i))
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        self.draw_column(&mut child, i, rect);
                        ui.painter().vline(
                            rect.right(),
                            rect.y_range(),
                            ui.visuals().widgets.noninteractive.bg_stroke,
                        );
                        if scroll_to_active && (i == self.active || i == n - 1) {
                            ui.scroll_to_rect(rect, None);
                        }
                    }
                    // Preview pane: the selected file, or a summary of a multi-selection.
                    let last = n - 1;
                    let marked = self.columns[last].marked.len();
                    if let Some(view) = self.column_view(last) {
                        let show = if marked > 1 {
                            Some(None)
                        } else {
                            view.sel_pos
                                .map(|pos| view.get(pos).clone())
                                .filter(|e| !e.is_dir)
                                .map(Some)
                        };
                        if let Some(entry) = show {
                            let (rect, _) =
                                ui.allocate_exact_size(vec2(PREVIEW_W, height), Sense::hover());
                            let mut child = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(rect.shrink(12.0))
                                    .layout(egui::Layout::top_down(egui::Align::Min)),
                            );
                            match entry {
                                Some(e) => self.preview.show(&mut child, &e),
                                None => {
                                    let set = &self.columns[last].marked;
                                    let (mut files, mut bytes) = (0usize, 0u64);
                                    for k in 0..view.len() {
                                        let e = view.get(k);
                                        if set.contains(&e.path) && !e.is_dir {
                                            files += 1;
                                            bytes += e.size;
                                        }
                                    }
                                    multi_summary(&mut child, marked, files, bytes);
                                }
                            }
                            if scroll_to_active {
                                ui.scroll_to_rect(rect, None);
                            }
                        }
                    }
                });
            });
    }

    fn draw_column(&mut self, ui: &mut Ui, i: usize, rect: Rect) {
        let is_active = i == self.active;
        // Header: folder name and filter.
        let header_h = 24.0;
        let header = Rect::from_min_size(rect.min, vec2(rect.width(), header_h));
        let painter = ui.painter().clone();
        painter.rect_filled(header, 0.0, ui.visuals().faint_bg_color);
        let mut title = fs::display_name(&self.columns[i].dir);
        if !self.columns[i].filter.is_empty() {
            title = format!("{title}  ·  filter: {}", self.columns[i].filter);
        }
        let slots = field_slots(header.right() - 22.0, &self.miller_fields);
        let title_right = slots
            .first()
            .map(|s| s.1 - 6.0)
            .unwrap_or(header.right() - 8.0);
        if !slots.is_empty() {
            self.field_headers(ui, header, &slots, ("mh", i));
        }
        painter
            .with_clip_rect(Rect::from_min_max(
                header.min + vec2(8.0, 0.0),
                egui::pos2(title_right, header.bottom()),
            ))
            .text(
                header.left_center() + vec2(8.0, 0.0),
                Align2::LEFT_CENTER,
                title,
                FontId::proportional(13.0),
                if is_active {
                    ui.visuals().strong_text_color()
                } else {
                    ui.visuals().weak_text_color()
                },
            );

        let body = Rect::from_min_max(header.left_bottom(), rect.max);
        let mut body_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(body)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        self.col_zones.push((body, self.columns[i].dir.clone()));
        if self.drop_hover.as_ref() == Some(&self.columns[i].dir) {
            ui.painter().rect_stroke(
                body.shrink(2.0),
                4.0,
                Stroke::new(1.5, ui.visuals().selection.bg_fill),
                egui::StrokeKind::Inside,
            );
        }
        let bg = body_ui.interact(body, body_ui.scope_id().with(("col_bg", i)), Sense::click());
        if bg.clicked() {
            self.actions.push(Action::FocusColumn(i));
        }
        let dir = self.columns[i].dir.clone();
        bg.context_menu(|ui| self.background_menu(ui, &dir));

        let Some(view) = self.column_view(i) else {
            body_ui.add_space(8.0);
            body_ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.spinner();
            });
            return;
        };
        if let Some(err) = &view.error {
            body_ui.add_space(8.0);
            body_ui
                .label(RichText::new(format!("  ⚠ {err}")).color(body_ui.visuals().error_fg_color));
            return;
        }
        if view.len() == 0 {
            body_ui.add_space(8.0);
            body_ui.label(
                RichText::new(if self.columns[i].filter.is_empty() {
                    "  Empty folder"
                } else {
                    "  No matches"
                })
                .weak(),
            );
            return;
        }

        let offset = self.scroll_offset_for(i, view.sel_pos);
        let fields = self.miller_fields.clone();
        let mut sa = egui::ScrollArea::vertical()
            .id_salt(("col_scroll", i))
            .auto_shrink([false, false]);
        if let Some(o) = offset {
            sa = sa.vertical_scroll_offset(o);
        }
        let out = sa.show_rows(&mut body_ui, ROW_H, view.len(), |ui, range| {
            for pos in range {
                let e = view.get(pos);
                let selected =
                    view.sel_pos == Some(pos) || self.columns[i].marked.contains(&e.path);
                self.draw_row(ui, i, e, selected, is_active, true, &fields);
            }
        });
        self.columns[i].last_offset = out.state.clamped_offset().y;
        self.columns[i].last_view_h = out.inner_rect.height();
    }

    /// If the column asked to scroll its selection into view, compute the offset.
    fn scroll_offset_for(&mut self, i: usize, sel_pos: Option<usize>) -> Option<f32> {
        let c = &mut self.columns[i];
        if !std::mem::take(&mut c.scroll_to_sel) {
            return None;
        }
        let pos = sel_pos?;
        let spacing = 0.0;
        let top = pos as f32 * (ROW_H + spacing);
        let (off, h) = (c.last_offset, c.last_view_h);
        if top < off {
            Some(top)
        } else if top + ROW_H > off + h {
            Some(top + ROW_H - h)
        } else {
            None
        }
    }

    fn draw_row(
        &mut self,
        ui: &mut Ui,
        col: usize,
        e: &Entry,
        selected: bool,
        active_col: bool,
        chevron: bool,
        fields: &[Field],
    ) {
        let (rect, resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click_and_drag());
        if !ui.is_rect_visible(rect) {
            return;
        }
        if e.is_dir {
            self.row_zones.push((rect, e.path.clone()));
        }
        let is_drive = cfg!(windows) && fs::is_root(&self.columns[col].dir);
        let native_icon = self.icons.get(&e.path, &e.name, e.is_dir, is_drive);
        let drop_target = self.drop_hover.as_ref() == Some(&e.path);
        let vis = ui.visuals();
        let painter = ui.painter();
        if selected {
            let fill = if active_col {
                vis.selection.bg_fill
            } else {
                vis.selection.bg_fill.gamma_multiply(0.45)
            };
            painter.rect_filled(rect.shrink2(vec2(4.0, 1.0)), 4.0, fill);
        } else if resp.hovered() {
            painter.rect_filled(
                rect.shrink2(vec2(4.0, 1.0)),
                4.0,
                vis.widgets.hovered.weak_bg_fill,
            );
        }
        if drop_target {
            painter.rect_stroke(
                rect.shrink2(vec2(4.0, 1.0)),
                4.0,
                Stroke::new(1.5, vis.selection.bg_fill),
                egui::StrokeKind::Inside,
            );
        }
        let cut = matches!(&self.clipboard, Some((ps, true)) if ps.contains(&e.path));
        let mut color = if selected && active_col {
            vis.selection.stroke.color
        } else {
            vis.text_color()
        };
        if e.hidden || cut {
            color = color.gamma_multiply(0.5);
        }
        let kind = if e.is_dir {
            if cfg!(windows) && fs::is_root(&self.columns[col].dir) {
                IconKind::Drive
            } else {
                IconKind::Folder
            }
        } else {
            file_kind(&e.name)
        };
        let icon_rect =
            Rect::from_center_size(rect.left_center() + vec2(19.0, 0.0), vec2(16.0, 16.0));
        match native_icon {
            Some(tex) => {
                let tint = if e.hidden || cut {
                    Color32::from_white_alpha(128)
                } else {
                    Color32::WHITE
                };
                painter.image(
                    tex,
                    icon_rect,
                    Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    tint,
                );
            }
            None => paint_icon(painter, icon_rect.shrink(1.0), kind, e.hidden || cut),
        }
        let fields_right = if chevron {
            rect.right() - 22.0
        } else {
            rect.right() - 6.0
        };
        let slots = field_slots(fields_right, fields);
        let text_right = slots.first().map(|s| s.1 - 6.0).unwrap_or(fields_right);
        let weak = if selected && active_col {
            color.gamma_multiply(0.8)
        } else {
            vis.weak_text_color()
        };
        for (f, l, r) in &slots {
            let slot =
                Rect::from_min_max(egui::pos2(*l, rect.top()), egui::pos2(*r, rect.bottom()));
            let (anchor, pos) = if f.right_aligned() {
                (Align2::RIGHT_CENTER, egui::pos2(*r - 6.0, rect.center().y))
            } else {
                (Align2::LEFT_CENTER, egui::pos2(*l + 4.0, rect.center().y))
            };
            painter
                .with_clip_rect(slot.intersect(painter.clip_rect()))
                .text(pos, anchor, f.text(e), FontId::proportional(12.0), weak);
        }
        let clip = Rect::from_min_max(rect.min, egui::pos2(text_right, rect.max.y));
        painter
            .with_clip_rect(clip.intersect(painter.clip_rect()))
            .text(
                rect.left_center() + vec2(32.0, 0.0),
                Align2::LEFT_CENTER,
                &e.name,
                FontId::proportional(13.5),
                color,
            );
        if chevron && e.is_dir {
            painter.text(
                rect.right_center() - vec2(12.0, 0.0),
                Align2::CENTER_CENTER,
                "›",
                FontId::proportional(15.0),
                color.gamma_multiply(0.7),
            );
        }

        if resp.middle_clicked() && e.is_dir {
            self.actions.push(Action::NewTab(e.path.clone()));
        }
        if resp.double_clicked() {
            self.actions.push(Action::Activate {
                col,
                path: e.path.clone(),
                is_dir: e.is_dir,
            });
        } else if resp.clicked() {
            let m = ui.input(|i| i.modifiers);
            let path = e.path.clone();
            self.actions.push(if m.command {
                Action::ToggleMark { col, path }
            } else if m.shift {
                Action::RangeTo { col, path }
            } else {
                Action::Select {
                    col,
                    path,
                    is_dir: e.is_dir,
                }
            });
        } else if resp.secondary_clicked() && !selected {
            // Right-clicking inside a multi-selection keeps it.
            self.actions.push(Action::Select {
                col,
                path: e.path.clone(),
                is_dir: e.is_dir,
            });
        }
        if resp.drag_started_by(egui::PointerButton::Primary) {
            // Dragging an unselected item drags just that item, without
            // selecting it (selecting would reflow the columns under the pointer).
            self.actions.push(Action::StartDrag(e.path.clone()));
        }
        let path = e.path.clone();
        let is_dir = e.is_dir;
        // Shift+right-click goes straight to the full Windows menu, like Explorer.
        if shell::NATIVE && resp.secondary_clicked() && ui.input(|i| i.modifiers.shift) {
            self.actions.push(Action::ShellMenu);
        } else {
            resp.context_menu(|ui| self.item_menu(ui, col, &path, is_dir));
        }
    }

    fn item_menu(&mut self, ui: &mut Ui, col: usize, path: &Path, is_dir: bool) {
        let dir = self.columns[col].dir.clone();
        let at_root = fs::is_root(&dir) && cfg!(windows);
        if shell::NATIVE {
            if ui
                .button("Show more options (Windows menu)")
                .on_hover_text("Shift+right-click opens it directly")
                .clicked()
            {
                self.actions.push(Action::ShellMenu);
                ui.close();
            }
            ui.separator();
        }
        if ui.button(if is_dir { "Open" } else { "Open" }).clicked() {
            self.actions.push(Action::Activate {
                col,
                path: path.to_path_buf(),
                is_dir,
            });
            ui.close();
        }
        if is_dir && ui.button("Open in new tab").clicked() {
            self.actions.push(Action::NewTab(path.to_path_buf()));
            ui.close();
        }
        if is_dir && ui.button("Open in system Explorer").clicked() {
            let _ = open::that_detached(path);
            ui.close();
        }
        ui.separator();
        if !at_root {
            if ui.button("Cut          Ctrl+X").clicked() {
                self.actions.push(Action::Cut);
                ui.close();
            }
            if ui.button("Copy        Ctrl+C").clicked() {
                self.actions.push(Action::Copy);
                ui.close();
            }
        }
        if ui
            .add_enabled(
                self.can_paste() && !at_root,
                egui::Button::new("Paste        Ctrl+V"),
            )
            .clicked()
        {
            self.actions.push(Action::Paste(if is_dir {
                path.to_path_buf()
            } else {
                dir.clone()
            }));
            ui.close();
        }
        ui.separator();
        if ui.button("Copy path").clicked() {
            self.actions.push(Action::CopyPath(path.to_path_buf()));
            ui.close();
        }
        if !at_root {
            if ui.button("Rename        F2").clicked() {
                self.actions.push(Action::Rename);
                ui.close();
            }
            if ui.button("Delete        Del").clicked() {
                self.actions.push(Action::Delete { permanent: false });
                ui.close();
            }
            ui.separator();
            if ui.button("New folder   Ctrl+Shift+N").clicked() {
                self.actions.push(Action::NewFolder(dir));
                ui.close();
            }
        }
    }

    fn background_menu(&mut self, ui: &mut Ui, dir: &Path) {
        let at_root = fs::is_root(dir) && cfg!(windows);
        if ui
            .add_enabled(self.can_paste() && !at_root, egui::Button::new("Paste"))
            .clicked()
        {
            self.actions.push(Action::Paste(dir.to_path_buf()));
            ui.close();
        }
        if ui
            .add_enabled(!at_root, egui::Button::new("New folder"))
            .clicked()
        {
            self.actions.push(Action::NewFolder(dir.to_path_buf()));
            ui.close();
        }
        if ui.button("Copy path").clicked() {
            self.actions.push(Action::CopyPath(dir.to_path_buf()));
            ui.close();
        }
        if ui.button("Refresh").clicked() {
            self.actions.push(Action::Refresh);
            ui.close();
        }
    }

    /// Clickable, sortable labels for field columns.
    fn field_headers(
        &mut self,
        ui: &mut Ui,
        header: Rect,
        slots: &[(Field, f32, f32)],
        salt: impl std::hash::Hash + std::fmt::Debug,
    ) {
        let salt = ui.scope_id().with(salt);
        for (f, l, r) in slots {
            let rect = Rect::from_min_max(
                egui::pos2(*l, header.top()),
                egui::pos2(*r, header.bottom()),
            );
            self.sort_header(
                ui,
                rect,
                f.label(),
                f.sort_key(),
                f.right_aligned(),
                salt.with(f.label()),
            );
        }
    }

    fn sort_header(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        label: &str,
        key: SortKey,
        right: bool,
        id: Id,
    ) {
        let resp = ui.interact(r, id, Sense::click());
        let col = if resp.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        let sorted = self.sort.key == key;
        let (anchor, pos) = if right {
            (
                Align2::RIGHT_CENTER,
                r.right_center() - vec2(if sorted { 18.0 } else { 6.0 }, 0.0),
            )
        } else {
            (Align2::LEFT_CENTER, r.left_center() + vec2(4.0, 0.0))
        };
        let tr = ui.painter().with_clip_rect(r).text(
            pos,
            anchor,
            label,
            FontId::proportional(12.0),
            col,
        );
        if sorted {
            let c = tr.right_center() + vec2(8.0, 0.0);
            let pts = if self.sort.ascending {
                vec![c + vec2(-3.5, 2.0), c + vec2(3.5, 2.0), c + vec2(0.0, -2.5)]
            } else {
                vec![
                    c + vec2(-3.5, -2.0),
                    c + vec2(3.5, -2.0),
                    c + vec2(0.0, 2.5),
                ]
            };
            ui.painter()
                .add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
        }
        if resp.clicked() {
            self.actions.push(Action::SortBy(key));
        }
    }

    fn details_view(&mut self, ui: &mut Ui) {
        let a = self.active;
        let full = ui.available_rect_before_wrap();
        let fields = self.details_fields.clone();

        // Header
        let header = Rect::from_min_size(full.min, vec2(full.width(), 24.0));
        ui.painter()
            .rect_filled(header, 0.0, ui.visuals().faint_bg_color);
        let slots = field_slots(header.right() - 6.0, &fields);
        let name_right = slots.first().map(|s| s.1 - 6.0).unwrap_or(header.right());
        let name_rect = Rect::from_min_max(
            header.min + vec2(28.0, 0.0),
            egui::pos2(name_right, header.bottom()),
        );
        let id = ui.scope_id().with("hdr_name");
        self.sort_header(ui, name_rect, "Name", SortKey::Name, false, id);
        self.field_headers(ui, header, &slots, "dh");
        ui.advance_cursor_after_rect(header);

        let body = Rect::from_min_max(header.left_bottom(), full.max);
        let mut body_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(body)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        self.col_zones.push((body, self.columns[a].dir.clone()));
        let bg = body_ui.interact(body, body_ui.scope_id().with("details_bg"), Sense::click());
        let dir = self.columns[a].dir.clone();
        bg.context_menu(|ui| self.background_menu(ui, &dir));

        let Some(view) = self.column_view(a) else {
            body_ui.spinner();
            return;
        };
        if let Some(err) = &view.error {
            body_ui
                .label(RichText::new(format!("⚠ {err}")).color(body_ui.visuals().error_fg_color));
            return;
        }
        let offset = self.scroll_offset_for(a, view.sel_pos);
        let mut sa = egui::ScrollArea::vertical()
            .id_salt(("details_scroll", dir.clone()))
            .auto_shrink([false, false]);
        if let Some(o) = offset {
            sa = sa.vertical_scroll_offset(o);
        }
        let out = sa.show_rows(&mut body_ui, ROW_H, view.len(), |ui, range| {
            for pos in range {
                let e = view.get(pos);
                let selected =
                    view.sel_pos == Some(pos) || self.columns[a].marked.contains(&e.path);
                self.draw_row(ui, a, e, selected, true, false, &fields);
            }
        });
        self.columns[a].last_offset = out.state.clamped_offset().y;
        self.columns[a].last_view_h = out.inner_rect.height();
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        let mut close = false;
        let mut submit: Option<Op> = None;
        let mut view_saved: Option<(String, bool, bool)> = None;
        let mut view_renamed: Option<(usize, String)> = None;
        egui::Modal::new(Id::unique("dialog")).show(ctx, |ui| {
            ui.set_width(380.0);
            match dialog {
                Dialog::Rename { from, name, focus } => {
                    ui.heading("Rename");
                    let (ok, cancel) = name_prompt(ui, name, focus);
                    close = cancel;
                    if ok {
                        close = true;
                        let to = from.with_file_name(name.trim());
                        if to != *from {
                            submit = Some(Op::Rename {
                                from: from.clone(),
                                to,
                            });
                        }
                    }
                }
                Dialog::NewFolder { dir, name, focus } => {
                    ui.heading("New folder");
                    let (ok, cancel) = name_prompt(ui, name, focus);
                    close = cancel;
                    if ok {
                        close = true;
                        submit = Some(Op::NewFolder {
                            path: dir.join(name.trim()),
                        });
                    }
                }
                Dialog::SaveView {
                    name,
                    with_folder,
                    startup,
                    focus,
                } => {
                    ui.heading("Save view");
                    ui.label(
                        RichText::new(
                            "Saves the layout, visible columns, sort order and hidden-files setting.",
                        )
                        .weak(),
                    );
                    ui.add_space(4.0);
                    ui.checkbox(with_folder, "Also reopen the current tabs and folders");
                    ui.checkbox(startup, "Open this view when CircleBack starts");
                    ui.add_space(4.0);
                    let (ok, cancel) = name_prompt(ui, name, focus);
                    close = cancel;
                    if ok {
                        close = true;
                        view_saved = Some((name.trim().to_owned(), *with_folder, *startup));
                    }
                }
                Dialog::RenameView { index, name, focus } => {
                    ui.heading("Rename view");
                    let (ok, cancel) = name_prompt(ui, name, focus);
                    close = cancel;
                    if ok {
                        close = true;
                        view_renamed = Some((*index, name.trim().to_owned()));
                    }
                }
                Dialog::ConfirmDelete { paths } => {
                    ui.heading("Delete permanently?");
                    for p in paths.iter().take(6) {
                        ui.label(p.display().to_string());
                    }
                    if paths.len() > 6 {
                        ui.label(format!("…and {} more", paths.len() - 6));
                    }
                    ui.label(
                        RichText::new("This cannot be undone.").color(ui.visuals().warn_fg_color),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Delete").clicked() || ui.input(|i| i.key_pressed(Key::Enter))
                        {
                            close = true;
                            submit = Some(Op::DeletePermanently {
                                paths: paths.clone(),
                            });
                        }
                        if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape))
                        {
                            close = true;
                        }
                    });
                }
            }
        });
        if close {
            self.dialog = None;
        }
        if let Some((name, with_folder, startup)) = view_saved {
            let v = self.capture_view(name.clone(), with_folder);
            match self.views.iter().position(|x| x.name == name) {
                Some(k) => self.views[k] = v,
                None => self.views.push(v),
            }
            if startup {
                self.default_view = Some(name.clone());
            }
            self.status = Some((format!("Saved view {name}"), false));
        }
        if let Some((k, name)) = view_renamed {
            if let Some(v) = self.views.get_mut(k) {
                if self.default_view.as_ref() == Some(&v.name) {
                    self.default_view = Some(name.clone());
                }
                v.name = name;
            }
        }
        if let Some(op) = submit {
            if let Op::DeletePermanently { paths } = &op {
                let paths = paths.clone();
                self.select_after_delete(&paths);
            }
            self.ops.submit(op);
        }
    }
}

/// Text field with OK/Cancel. Returns (ok, cancel).
fn name_prompt(ui: &mut Ui, name: &mut String, focus: &mut bool) -> (bool, bool) {
    let resp = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
    if *focus {
        // Keep asking until we actually get focus (a click that opened the
        // dialog can hold focus for a frame).
        if resp.has_focus() {
            *focus = false;
        } else {
            ui.ctx().request_repaint();
        }
        resp.request_focus();
        // Preselect the name without its extension, like Explorer.
        let stem_len = Path::new(name.as_str())
            .file_stem()
            .map(|s| s.to_string_lossy().chars().count())
            .unwrap_or(0);
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), resp.id) {
            let range = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(stem_len),
            );
            state.cursor.set_char_range(Some(range));
            state.store(ui.ctx(), resp.id);
        }
    }
    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    let mut ok = enter;
    let mut cancel = ui.input(|i| i.key_pressed(Key::Escape));
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ok |= ui.button("OK").clicked();
        cancel |= ui.button("Cancel").clicked();
    });
    (ok && !name.trim().is_empty(), cancel)
}

fn sort_indices(entries: &[Entry], idx: &mut [usize], sort: Sort) {
    use std::cmp::Ordering;
    idx.sort_by(|&a, &b| {
        let (x, y) = (&entries[a], &entries[b]);
        let dirs = y.is_dir.cmp(&x.is_dir);
        if dirs != Ordering::Equal {
            return dirs;
        }
        let o = match sort.key {
            SortKey::Name => fs::natural_cmp(&x.name_lower, &y.name_lower),
            SortKey::Modified => x.modified.cmp(&y.modified),
            SortKey::Created => x.created.cmp(&y.created),
            SortKey::Size => x.size.cmp(&y.size),
            SortKey::Kind => fs::kind_label(x).cmp(&fs::kind_label(y)),
        }
        .then_with(|| fs::natural_cmp(&x.name_lower, &y.name_lower));
        if sort.ascending { o } else { o.reverse() }
    });
}

#[derive(Clone, Copy, PartialEq)]
enum IconKind {
    Folder,
    Drive,
    File,
    Image,
    Audio,
    Video,
    Archive,
    Program,
    Document,
    Code,
}

fn file_kind(name: &str) -> IconKind {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "tif" | "tiff"
        | "heic" => IconKind::Image,
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" => IconKind::Audio,
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" => IconKind::Video,
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" => IconKind::Archive,
        "exe" | "msi" | "bat" | "cmd" | "ps1" | "com" | "lnk" => IconKind::Program,
        "pdf" | "doc" | "docx" | "txt" | "md" | "rtf" | "odt" | "xls" | "xlsx" | "csv" | "ppt"
        | "pptx" => IconKind::Document,
        "rs" | "c" | "cpp" | "h" | "py" | "js" | "ts" | "json" | "toml" | "yaml" | "yml"
        | "html" | "css" | "cs" | "java" | "go" => IconKind::Code,
        _ => IconKind::File,
    }
}

/// Vector icons painted directly: crisp at any DPI and no icon font to ship.
pub fn paint_file_icon(p: &egui::Painter, r: Rect, name: &str) {
    paint_icon(p, r, file_kind(name), false);
}

fn paint_icon(p: &egui::Painter, r: Rect, kind: IconKind, dim: bool) {
    let a = if dim { 0.5 } else { 1.0 };
    let s = r.width() / 14.0;
    match kind {
        IconKind::Folder => {
            let col = Color32::from_rgb(232, 184, 76).gamma_multiply(a);
            let tab = Rect::from_min_size(r.min + vec2(0.0, 1.5 * s), vec2(6.0 * s, 3.0 * s));
            p.rect_filled(tab, 1.5 * s, col);
            let body = Rect::from_min_max(r.min + vec2(0.0, 3.0 * s), r.max - vec2(0.0, 1.0 * s));
            p.rect_filled(body, 1.5 * s, col);
        }
        IconKind::Drive => {
            let col = Color32::from_rgb(150, 160, 175).gamma_multiply(a);
            let body = Rect::from_min_max(r.min + vec2(0.0, 4.0 * s), r.max - vec2(0.0, 3.0 * s));
            p.rect_filled(body, 2.0 * s, col);
            p.circle_filled(
                egui::pos2(body.right() - 3.0 * s, body.center().y),
                1.0 * s,
                Color32::from_rgb(90, 220, 120).gamma_multiply(a),
            );
        }
        _ => {
            let accent = match kind {
                IconKind::Image => Color32::from_rgb(90, 180, 120),
                IconKind::Audio => Color32::from_rgb(200, 110, 200),
                IconKind::Video => Color32::from_rgb(220, 90, 90),
                IconKind::Archive => Color32::from_rgb(180, 140, 90),
                IconKind::Program => Color32::from_rgb(90, 150, 230),
                IconKind::Document => Color32::from_rgb(110, 160, 220),
                IconKind::Code => Color32::from_rgb(120, 200, 200),
                _ => Color32::from_gray(150),
            }
            .gamma_multiply(a);
            let page = Rect::from_min_max(r.min + vec2(2.0 * s, 0.0), r.max - vec2(2.0 * s, 0.0));
            p.rect_filled(page, 1.5 * s, Color32::from_gray(215).gamma_multiply(a));
            let band =
                Rect::from_min_max(egui::pos2(page.left(), page.bottom() - 4.5 * s), page.max);
            p.rect_filled(band, 1.5 * s, accent);
        }
    }
}

#[derive(Clone, Copy)]
enum Glyph {
    Back,
    Forward,
    Up,
    Refresh,
}

/// Small toolbar button with a painted glyph (no icon font needed).
fn tool_button(ui: &mut Ui, glyph: Glyph, enabled: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(
        vec2(26.0, 22.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let vis = ui.visuals();
    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, 4.0, vis.widgets.hovered.weak_bg_fill);
    }
    let color = if enabled {
        vis.text_color()
    } else {
        vis.weak_text_color().gamma_multiply(0.6)
    };
    let stroke = Stroke::new(1.6, color);
    let c = rect.center();
    let p = ui.painter();
    let line = |a: egui::Vec2, b: egui::Vec2| p.line_segment([c + a, c + b], stroke);
    match glyph {
        Glyph::Back => {
            line(vec2(5.0, 0.0), vec2(-5.0, 0.0));
            line(vec2(-5.0, 0.0), vec2(-1.0, -4.0));
            line(vec2(-5.0, 0.0), vec2(-1.0, 4.0));
        }
        Glyph::Forward => {
            line(vec2(-5.0, 0.0), vec2(5.0, 0.0));
            line(vec2(5.0, 0.0), vec2(1.0, -4.0));
            line(vec2(5.0, 0.0), vec2(1.0, 4.0));
        }
        Glyph::Up => {
            line(vec2(0.0, 5.0), vec2(0.0, -5.0));
            line(vec2(0.0, -5.0), vec2(-4.0, -1.0));
            line(vec2(0.0, -5.0), vec2(4.0, -1.0));
        }
        Glyph::Refresh => {
            let r = 5.0;
            let pts: Vec<egui::Pos2> = (0..=20)
                .map(|k| {
                    let t = -0.6 + k as f32 / 20.0 * 5.0;
                    c + vec2(t.cos() * r, t.sin() * r)
                })
                .collect();
            let end = *pts.last().unwrap();
            p.add(egui::Shape::line(pts, stroke));
            p.line_segment([end, end + vec2(3.0, 0.5)], stroke);
            p.line_segment([end, end + vec2(0.5, -3.0)], stroke);
        }
    }
    resp
}

fn multi_summary(ui: &mut Ui, count: usize, files: usize, bytes: u64) {
    ui.vertical_centered(|ui| {
        ui.add_space(40.0);
        ui.label(
            RichText::new(format!("{count} items selected"))
                .strong()
                .size(16.0),
        );
        ui.add_space(6.0);
        if files > 0 {
            ui.label(
                RichText::new(format!(
                    "{files} file{}, {}",
                    if files == 1 { "" } else { "s" },
                    fs::format_size(bytes)
                ))
                .weak(),
            );
        }
    });
}

/// Steps a cursor position for keyboard navigation (Home/End use MIN/MAX).
fn step_pos(step: isize, cur: Option<usize>, len: usize) -> usize {
    match (step, cur) {
        (isize::MIN, _) => 0,
        (isize::MAX, _) => len - 1,
        (d, None) => {
            if d < 0 {
                len - 1
            } else {
                0
            }
        }
        (d, Some(c)) => (c as isize + d).clamp(0, len as isize - 1) as usize,
    }
}

fn native_hwnd(frame: &eframe::Frame) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

fn setup_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = vec2(6.0, 4.0);
        s.spacing.button_padding = vec2(6.0, 3.0);
        s.interaction.selectable_labels = false;
        s.visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    });
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.hwnd.is_none() {
            self.hwnd = native_hwnd(frame);
        }
        self.icons.poll(&ctx);
        self.handle_drops(&ctx);
        self.row_zones.clear();
        self.col_zones.clear();
        self.loader.poll();
        for r in self.ops.poll() {
            if let Some(p) = r.select {
                self.pending_select = Some(p);
            }
            self.status = Some((r.message, r.is_error));
            let dir = self.current_dir();
            self.loader.request(&dir);
        }
        self.text_clipboard_shortcuts(&ctx);
        self.handle_keys(&ctx);
        self.fixups();

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(4.0);
            self.tab_bar(ui);
            ui.add_space(2.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("sidebar")
            .resizable(true)
            .default_size(170.0)
            .show(ui, |ui| self.sidebar(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(ui.style()).inner_margin(0.0))
            .show(ui, |ui| match self.view {
                ViewMode::Columns => self.columns_view(ui),
                ViewMode::Details => self.details_view(ui),
            });
        self.dialogs(&ctx);

        for a in std::mem::take(&mut self.actions) {
            self.apply(a);
        }
        if let Some(t) = self.copy_text.take() {
            ctx.copy_text(t);
        }
    }

    fn auto_save_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(5)
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let p = Persisted {
            last_dir: Some(self.current_dir()).filter(|d| !d.as_os_str().is_empty()),
            view: self.view,
            show_hidden: self.show_hidden,
            sort: self.sort,
            miller_fields: self.miller_fields.clone(),
            details_fields: self.details_fields.clone(),
            views: self.views.clone(),
            default_view: self.default_view.clone(),
            last_tabs: self.tab_dirs(),
            last_active_tab: self.tab,
        };
        eframe::set_value(storage, eframe::APP_KEY, &p);
    }
}
