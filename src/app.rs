//! The CircleBack UI: Miller columns and a details view sharing one navigation model.
//!
//! Model: `columns` is the chain of directories from the virtual root to the
//! deepest open folder. Each column remembers its selected child. `active` is
//! the column with keyboard focus; the "current folder" is `columns[active].dir`.
//! The details view simply shows the active column, so switching views never
//! loses your place.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Align2, Color32, FontId, Id, Key, Modifiers, Rect, RichText, Sense, Stroke, Ui, Vec2, vec2};
use serde::{Deserialize, Serialize};

use crate::clipboard;
use crate::filter::{self, Filter};
use crate::fs::{self, Entry};
use crate::gap::Gap;
use crate::icons::Icons;
use crate::info::{Counts, Drives};
use crate::keymap::{self, Keymap};
use crate::quicklook::QuickLook;
use crate::loader::Loader;
use crate::i18n::LangChoice;
use crate::ops::{Op, Ops, TRASH_NAME};
use crate::preview::Preview;
use crate::search::Search;
use crate::shell;
use crate::theme::{self, Glyph, Look, LookPrefs, Palette, ThemeChoice, paint_glyph};

#[cfg(target_os = "linux")]
mod linux_ui;
mod extract_ui;
mod eject_ui;
mod health_ui;
mod rules_ui;
mod nearby_ui;
mod search_list_ui;
mod search_progress_ui;
mod drives_ui;
mod bin_ui;
mod list_tools;
pub(crate) use list_tools::Click;
mod cleanup_ui;
mod usage_ui;
mod results_ui;
mod news_ui;
mod compare_ui;
use news_ui::Spot;
use results_ui::{Picked, ResultCols, outermost, result_row, result_titles};

/// A drive's sidebar name: "Fedora Linux" for / on Linux.
fn platform_drive_name(d: &Path) -> String {
    #[cfg(target_os = "linux")]
    if d == Path::new("/") {
        return crate::linux::os_name();
    }
    fs::display_name(d)
}

/// Volumes for the sidebar's Drives section, other than Windows.
fn platform_drives(root: &Path) -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let _ = root;
        crate::linux::mounts().into_iter().map(|m| m.path).collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        vec![root.to_path_buf()]
    }
}

const ROW_H: f32 = 26.0;
/// What the other file manager is called, in menus.
fn system_fm() -> &'static str {
    if cfg!(windows) { tr!("File Explorer") } else { tr!("the system file manager") }
}
const MIN_THUMB: f32 = 56.0;
const MAX_ROW_H: f32 = 96.0;
const MAX_THUMB: f32 = 400.0;
/// Horizontal inset of a row's highlight and click area.
const ROW_INSET: f32 = 8.0;
/// Empty rows below the last item, so there is always blank space to click.
const BLANK_ROWS: usize = 3;
const COL_W: f32 = 176.0;
/// Automatic Miller columns grow to fit long names up to this width.
const MAX_AUTO_COL_W: f32 = 560.0;
const MIN_AUTO_COL_W: f32 = 220.0;
const MIN_COL_W: f32 = 140.0;
const MAX_COL_W: f32 = 900.0;
/// Squeezed columns leave out fields to keep this much of a name.
const READABLE_NAME_W: f32 = 160.0;
const TAB_STRIP_H: f32 = 38.0;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum ViewMode {
    #[default]
    Columns,
    Details,
    /// Big thumbnails in a grid.
    Grid,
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
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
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
            Field::Modified => tr!("Date modified"),
            Field::Created => tr!("Date created"),
            Field::Kind => tr!("Type"),
            Field::Size => tr!("Size"),
        }
    }

    fn width(self, miller: bool) -> f32 {
        match (self, miller) {
            (Field::Modified | Field::Created, true) => 70.0,
            (Field::Modified | Field::Created, false) => 132.0,
            (Field::Kind, _) => 92.0,
            (Field::Size, true) => 62.0,
            (Field::Size, false) => 80.0,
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

    /// `extra` is what a folder shows under Size: its size, item count, or the
    /// free space of a drive.
    fn text(self, e: &Entry, miller: bool, extra: Option<&str>) -> String {
        match self {
            Field::Modified if miller => fs::format_short_time(e.modified),
            Field::Created if miller => fs::format_short_time(e.created),
            Field::Modified => fs::format_time(e.modified),
            Field::Created => fs::format_time(e.created),
            Field::Kind => fs::kind_label(e),
            Field::Size if e.is_dir => extra.unwrap_or_default().to_owned(),
            Field::Size => fs::format_size(e.size),
        }
    }
}

/// Splits the space left of `right` into slots for `fields` (left, right edges).
fn field_slots(right: f32, fields: &[Field], miller: bool, over: &HashMap<Field, f32>) -> Vec<(Field, f32, f32)> {
    let mut x = right;
    let mut out: Vec<(Field, f32, f32)> = fields
        .iter()
        .rev()
        .map(|f| {
            let r = x;
            x -= if miller { f.width(true) } else { over.get(f).copied().unwrap_or(f.width(false)) };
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
    /// Further levels, used where the levels before them tie
    /// ("by date, then by name, then by type").
    #[serde(default)]
    then: [Option<(SortKey, bool)>; 2],
    /// Folders sort in with the files instead of coming first.
    #[serde(default)]
    mix_folders: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            ascending: true,
            then: [None; 2],
            mix_folders: false,
        }
    }
}

impl Sort {
    /// All levels in order: (key, ascending).
    fn levels(&self) -> Vec<(SortKey, bool)> {
        std::iter::once((self.key, self.ascending))
            .chain(self.then.iter().flatten().copied())
            .collect()
    }

    /// The 1-based level `key` sorts at, and its direction.
    fn level_of(&self, key: SortKey) -> Option<(usize, bool)> {
        self.levels()
            .iter()
            .position(|(k, _)| *k == key)
            .map(|i| (i + 1, self.levels()[i].1))
    }

    fn set_then(&mut self, levels: &[(SortKey, bool)]) {
        self.then = [levels.first().copied(), levels.get(1).copied()];
    }

    /// Click on a key: make it the main level (or flip it if it already is).
    /// Many files share a type, so by type the order there was goes on within
    /// each one, as the next level.
    fn with_primary(mut self, k: SortKey) -> Self {
        if self.key == k {
            self.ascending = !self.ascending;
        } else {
            let mut rest: Vec<_> = self.then.iter().flatten().copied().filter(|(x, _)| *x != k).collect();
            if k == SortKey::Kind && self.key != SortKey::Name {
                rest.insert(0, (self.key, self.ascending));
            }
            if k.is_date() {
                // Two dates in a row would sort the first by the day only.
                rest.retain(|(x, _)| !x.is_date());
            }
            self.key = k;
            self.ascending = k.natural_ascending();
            self.set_then(&rest);
        }
        self
    }

    /// Add `k` as the next level, flip it if it is one already, or (when it is
    /// already the main level) do nothing.
    fn with_then(mut self, k: SortKey) -> Self {
        if self.key == k {
            return self;
        }
        let mut rest: Vec<_> = self.then.iter().flatten().copied().collect();
        if let Some(l) = rest.iter_mut().find(|(x, _)| *x == k) {
            l.1 = !l.1;
        } else {
            if rest.len() == 2 {
                rest.pop();
            }
            rest.push((k, k.natural_ascending()));
        }
        self.set_then(&rest);
        self
    }

    fn without(mut self, k: SortKey) -> Self {
        let rest: Vec<_> = self.then.iter().flatten().copied().filter(|(x, _)| *x != k).collect();
        self.set_then(&rest);
        self
    }

    fn describe(&self) -> String {
        self.levels()
            .iter()
            .map(|(k, asc)| format!("{} ({})", k.label(), k.direction(*asc)))
            .collect::<Vec<_>>()
            .join(tr!(", then "))
            + if self.mix_folders { tr!(", folders mixed in") } else { "" }
    }
}

impl SortKey {
    const ALL: [SortKey; 5] = [
        SortKey::Name,
        SortKey::Modified,
        SortKey::Created,
        SortKey::Kind,
        SortKey::Size,
    ];

    fn is_date(self) -> bool {
        matches!(self, SortKey::Modified | SortKey::Created)
    }

    /// First click: names and types A to Z, dates newest first, sizes largest first.
    fn natural_ascending(self) -> bool {
        matches!(self, SortKey::Name | SortKey::Kind)
    }

    /// How a direction reads for this key: "A to Z", "newest first"...
    fn direction(self, ascending: bool) -> &'static str {
        match (self, ascending) {
            (SortKey::Modified | SortKey::Created, true) => tr!("oldest first"),
            (SortKey::Modified | SortKey::Created, false) => tr!("newest first"),
            (SortKey::Size, true) => tr!("smallest first"),
            (SortKey::Size, false) => tr!("largest first"),
            (_, true) => tr!("A to Z"),
            (_, false) => tr!("Z to A"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            SortKey::Name => tr!("Name"),
            SortKey::Modified => tr!("Date modified"),
            SortKey::Created => tr!("Date created"),
            SortKey::Kind => tr!("Type"),
            SortKey::Size => tr!("Size"),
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
    /// Folders visited, most recent first (address bar suggestions).
    recent_dirs: Vec<PathBuf>,
    /// Files opened from CircleBack, most recent first.
    recent_files: Vec<PathBuf>,
    starred: Vec<PathBuf>,
    /// Git badges on icons.
    git_status: bool,
    term_follow: bool,
    /// Sorting changes every folder instead of only the one in front.
    sort_global: bool,
    /// Top bar items in order, and whether each is shown.
    toolbar: Vec<(ToolItem, bool)>,
    /// Version of the toolbar defaults the saved toolbar was made from.
    toolbar_v: u32,
    /// The bar of file actions above the files.
    action_bar: bool,
    /// Thumbnail size in the Thumbnails layout, in points.
    thumb_size: f32,
    /// Small thumbnails in place of icons in the lists.
    list_thumbs: bool,
    row_h: f32,
    /// Width of Miller columns set by dragging (0: automatic).
    miller_w: f32,
    /// Widths of the Details columns set by dragging.
    field_w: Vec<(Field, f32)>,
    /// Widths of the columns of search results.
    result_cols: ResultCols,
    /// Widths of single Miller columns, by folder.
    col_w: Vec<(PathBuf, f32)>,
    last_active_tab: usize,
    theme: ThemeChoice,
    accent: usize,
    /// The visual language in use, and each one's own settings.
    look: Look,
    looks: Vec<(Look, LookPrefs)>,
    show_preview: bool,
    split: bool,
    split_dir: Option<PathBuf>,
    pins: Vec<PathBuf>,
    custom_titlebar: bool,
    /// Close, minimize and maximize on the left of the title bar.
    buttons_left: bool,
    /// The Drive map asks for administrator rights to scan faster.
    fast_scan: bool,
    /// Double-click or Enter on a program runs it without asking.
    run_without_asking: bool,
    /// CircleBack's own bin on drives without a Recycle Bin.
    bin_off: bool,
    /// Moves to another drive don't compare the copies with the originals.
    moves_unchecked: bool,
    /// Days until what is in there goes for good (0: never).
    bin_days: u32,
    /// Network folders without a drive letter that have such a bin.
    bin_shares: Vec<PathBuf>,
    language: LangChoice,
    /// Searches open in a tab of their own.
    search_new_tab: bool,
    collapsed: Vec<String>,
    /// Folder color choices (index into `theme::FOLDER_COLORS`).
    folder_colors: Vec<(PathBuf, u8)>,
    /// Sort order chosen for a single folder, most recent last.
    folder_sorts: Vec<(PathBuf, Sort)>,
    /// Shortcuts changed in Settings.
    shortcuts: Vec<(keymap::Command, Vec<keymap::Shortcut>)>,
    /// Look for a newer release on GitHub when CircleBack starts.
    update_check: bool,
    /// Windows: download updates quietly and install them on close.
    update_background: bool,
    /// Unix time of the last update check.
    update_last: i64,
    /// The version that last ran, for "What's new" after an update.
    last_version: String,
    /// That version had the cards for new features (see `news_ui`).
    news_cards: bool,
    /// Places with a "New" mark, and since when (Unix time).
    news_marks: Vec<String>,
    news_marked: i64,
    /// Rules that sort the Downloads folder.
    rules: crate::rules::RuleSet,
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
            theme: ThemeChoice::System,
            accent: 0,
            look: Look::Classic,
            looks: Vec::new(),
            show_preview: true,
            split: false,
            split_dir: None,
            pins: Vec::new(),
            custom_titlebar: true,
            buttons_left: false,
            fast_scan: true,
            run_without_asking: false,
            bin_off: false,
            moves_unchecked: false,
            bin_days: 0,
            bin_shares: Vec::new(),
            language: LangChoice::System,
            search_new_tab: true,
            recent_dirs: Vec::new(),
            recent_files: Vec::new(),
            starred: Vec::new(),
            git_status: true,
            term_follow: true,
            sort_global: false,
            toolbar: Vec::new(),
            toolbar_v: 3,
            action_bar: true,
            thumb_size: 128.0,
            list_thumbs: true,
            row_h: ROW_H,
            miller_w: 0.0,
            field_w: Vec::new(),
            result_cols: ResultCols::default(),
            col_w: Vec::new(),
            collapsed: Vec::new(),
            folder_colors: Vec::new(),
            folder_sorts: Vec::new(),
            shortcuts: Vec::new(),
            update_check: true,
            update_background: true,
            update_last: 0,
            last_version: String::new(),
            news_cards: false,
            news_marks: Vec::new(),
            news_marked: 0,
            rules: Default::default(),
        }
    }
}

struct ViewCache {
    generation: u64,
    filter: String,
    show_hidden: bool,
    /// None: as listed.
    sort: Option<Sort>,
    /// Only what a comparison found different, and which result that is.
    compare: Option<u64>,
    /// The sizes of folders it is sorted by (`usage_ui::Page::rev`), or 0.
    sizes: u64,
    indices: Arc<Vec<usize>>,
}

struct Column {
    dir: PathBuf,
    /// The list of drives as cards with their free space (see `drives_ui`),
    /// rather than in the layout picked for folders.
    overview: bool,
    selected: Option<PathBuf>,
    sel_hint: Option<usize>,
    /// Multi-selection. Empty means "just `selected`"; otherwise it holds
    /// every selected item, including `selected` (the cursor).
    marked: HashSet<PathBuf>,
    /// Start of a Shift range.
    anchor: Option<PathBuf>,
    /// Where the arrow keys go on while nothing is selected after a delete.
    gap: Option<Gap>,
    filter: String,
    cache: Option<ViewCache>,
    /// Bring the selection into view on the next frame.
    scroll_to_sel: bool,
    /// When that takes a scroll, put the selection in the middle ("Show in
    /// its folder") instead of just inside the edge.
    center_sel: bool,
    /// The selection was in full view when the list was last drawn.
    sel_in_view: bool,
    /// Items per line when last drawn.
    last_cols: usize,
    /// Select the first item once the listing arrives (used when entering a folder).
    select_first: bool,
    last_offset: f32,
    last_view_h: f32,
    /// Width of the longest name, and what it was measured for.
    name_w: Option<(u64, f32)>,
    /// Widest name on screen when the column was last drawn.
    vis_name_w: Option<f32>,
    /// Scroll to this offset on the next frame (rubber band near an edge).
    force_offset: Option<f32>,
}

impl Column {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            overview: false,
            selected: None,
            sel_hint: None,
            marked: HashSet::new(),
            anchor: None,
            gap: None,
            filter: String::new(),
            cache: None,
            scroll_to_sel: true,
            center_sel: false,
            sel_in_view: false,
            last_cols: 1,
            select_first: false,
            last_offset: 0.0,
            last_view_h: 400.0,
            name_w: None,
            vis_name_w: None,
            force_offset: None,
        }
    }
}

/// How a scrolled list lays out its items.
#[derive(Clone, Copy)]
struct Lines {
    /// From the top of one line to the top of the next, spacing included.
    pitch: f32,
    item_h: f32,
    /// Items per line.
    cols: usize,
}

impl Lines {
    /// Top of an item in the scrolled content.
    fn top(&self, pos: usize) -> f32 {
        (pos / self.cols) as f32 * self.pitch
    }

    fn in_view(&self, pos: usize, offset: f32, h: f32) -> bool {
        let top = self.top(pos);
        top >= offset - 0.5 && top + self.item_h <= offset + h + 0.5
    }

    /// Where to scroll so that an item is in full view; None when it is.
    fn reveal(&self, pos: usize, offset: f32, h: f32, center: bool) -> Option<f32> {
        if self.in_view(pos, offset, h) {
            return None;
        }
        let top = self.top(pos);
        let end = top + self.item_h - h;
        // An item taller than the view shows its top.
        Some(if center { (top + end) / 2.0 } else if top < offset { top } else { end.min(top) }.max(0.0))
    }
}

/// Where egui has a list scrolled to. `salt` is the list's id_salt.
fn scroll_state(ui: &Ui, salt: impl std::hash::Hash + std::fmt::Debug) -> f32 {
    let id = ui.make_persistent_id(egui::IdSalt::new(salt));
    egui::scroll_area::State::load(ui.ctx(), id).map_or(0.0, |s| s.clamped_offset().y)
}

impl Column {
    /// Remember how the list was just drawn.
    fn drawn(&mut self, offset: f32, h: f32, sel_pos: Option<usize>, lines: Lines) {
        self.last_offset = offset;
        self.last_view_h = h;
        self.last_cols = lines.cols;
        self.sel_in_view = sel_pos.is_some_and(|p| lines.in_view(p, offset, h));
    }

    /// Where the arrow keys go on after a delete, as a place in `view`.
    fn gap_pos(&self, view: &ColView) -> Option<usize> {
        self.gap.as_ref().filter(|_| self.selected.is_none())?.pos(|p| view.find(p))
    }

    /// Where a move by `step` lands, from `cur` or from where items were
    /// deleted. `view` must not be empty.
    fn step(&self, view: &ColView, step: isize, cur: Option<usize>) -> usize {
        let gap = self.gap.as_ref().filter(|_| cur.is_none() && self.selected.is_none());
        gap.and_then(|g| g.step(step, view.len(), |p| view.find(p)))
            .unwrap_or_else(|| step_pos(step, cur, view.len()))
    }
}

/// A snapshot of what a column shows this frame.
/// Cheap fingerprint of a column's listing, to know when cached widths are stale.
fn list_key(view: &ColView) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    view.len().hash(&mut h);
    for k in [0, view.len() / 2, view.len().saturating_sub(1)] {
        if k < view.len() {
            view.get(k).name.hash(&mut h);
        }
    }
    h.finish()
}

/// A rubber band: where it started (in the list's own coordinates, so it
/// survives scrolling) and what was selected before, when adding to it.
struct Marquee {
    col: usize,
    start: egui::Pos2,
    base: HashSet<PathBuf>,
}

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
    fn find(&self, p: &Path) -> Option<usize> {
        (0..self.len()).find(|&k| self.get(k).path == p)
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
        /// Why the items are not going to the Trash, when that was the plan.
        no_trash: bool,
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
    BatchRename {
        names: crate::renames::Reader,
        spec: crate::batch::Spec,
        focus: bool,
    },
    SelectPattern {
        pattern: String,
        add: bool,
        focus: bool,
    },
    #[cfg(not(windows))]
    Properties(Box<crate::props::Props>),
    /// "Run this program?" before starting an executable file.
    #[cfg(unix)]
    RunFile {
        path: PathBuf,
        script: bool,
        never_ask: bool,
    },
    Extract(Box<extract_ui::ExtractDlg>),
    /// How the disk behind this drive is doing.
    Health(PathBuf),
    /// What was deleted on drives without a Recycle Bin.
    Bin,
    /// What the folder rules are about to do.
    SortByRules(Box<rules_ui::SortDlg>),
    /// Undo something from before the last start?
    Undo(Box<crate::ops::UndoEntry>),
}

/// The Properties dialog (Linux; Windows opens the Explorer one).
#[cfg(not(windows))]
fn properties_ui(ui: &mut Ui, pr: &mut crate::props::Props, close: &mut bool, act: &mut Option<Action>) {
    use std::sync::atomic::Ordering;
    ui.heading(&pr.name);
    ui.add_space(theme::SP_S);
    let mut mode_change: Option<u32> = None;
    egui::Grid::new("props").num_columns(2).spacing(vec2(theme::SP_L, 6.0)).show(ui, |ui| {
        let row = |ui: &mut Ui, k: &str, v: String| {
            ui.label(RichText::new(k).color(ui.visuals().weak_text_color()));
            ui.add(egui::Label::new(v).wrap());
            ui.end_row();
        };
        row(ui, tr!("Type"), pr.kind.clone());
        if let Some(t) = &pr.link_target {
            row(ui, tr!("Link to"), t.display().to_string());
        }
        row(ui, tr!("Location"), pr.path.parent().map(|d| d.display().to_string()).unwrap_or_else(|| "/".into()));
        match &pr.tally {
            Some(t) => {
                let bytes = t.bytes.load(Ordering::Relaxed);
                let files = t.files.load(Ordering::Relaxed);
                let folders = t.folders.load(Ordering::Relaxed);
                let done = t.done.load(Ordering::Relaxed);
                let folders = if folders == 1 { tr!("1 folder").to_owned() } else { trf!("{folders} folders") };
                row(
                    ui,
                    tr!("Size"),
                    trf!(
                        "{} ({} bytes){}",
                        fs::format_size(bytes),
                        bytes,
                        if done { "" } else { tr!(", counting…") }
                    ),
                );
                row(ui, tr!("Contains"), format!("{}, {folders}", crate::i18n::files(files)));
            }
            None => row(ui, tr!("Size"), trf!("{} ({} bytes)", fs::format_size(pr.size), pr.size)),
        }
        if let Some((free, total)) = pr.free {
            row(ui, tr!("Free space"), trf!("{} of {}", fs::format_size(free), fs::format_size(total)));
        }
        row(ui, tr!("Modified"), fs::format_time(pr.modified));
        row(ui, tr!("Accessed"), fs::format_time(pr.accessed));
        if pr.created.is_some() {
            row(ui, tr!("Created"), fs::format_time(pr.created));
        }
        if !pr.owner.is_empty() {
            row(ui, tr!("Owner"), trf!("{} (group {})", pr.owner, pr.group));
        }
        if let Some(mode) = pr.mode {
            ui.label(RichText::new(tr!("Permissions")).color(ui.visuals().weak_text_color()));
            ui.vertical(|ui| {
                if !pr.is_dir {
                    // Like GNOME Files: run for whoever can read it, or for nobody.
                    let mut exec = mode & 0o111 != 0;
                    let r = ui.add_enabled(pr.can_chmod, egui::Checkbox::new(&mut exec, tr!("Executable as program")));
                    if r.changed() {
                        mode_change = Some(if exec { mode | ((mode & 0o444) >> 2) | 0o100 } else { mode & !0o111 });
                    }
                    ui.add_space(theme::SP_XS);
                }
                ui.label(RichText::new(format!("{}  ({:o})", crate::props::mode_string(mode), mode & 0o777)).monospace());
                egui::Grid::new("perm-bits").spacing(vec2(theme::SP_M, 2.0)).show(ui, |ui| {
                    ui.label("");
                    for h in [tr!("Read"), tr!("Write"), if pr.is_dir { tr!("Open") } else { tr!("Run") }] {
                        ui.label(RichText::new(h).size(theme::TEXT_S));
                    }
                    ui.end_row();
                    for (who, shift) in [(tr!("Owner"), 6), (tr!("Group"), 3), (tr!("Others"), 0)] {
                        ui.label(RichText::new(who).size(theme::TEXT_S));
                        for bit in [4u32, 2, 1] {
                            let mask = bit << shift;
                            let mut on = mode & mask != 0;
                            let r = ui.add_enabled(pr.can_chmod, egui::Checkbox::without_text(&mut on));
                            if r.changed() {
                                mode_change = Some(if on { mode | mask } else { mode & !mask });
                            }
                        }
                        ui.end_row();
                    }
                });
                if !pr.can_chmod {
                    ui.label(RichText::new(tr!("Only the owner can change these.")).size(theme::TEXT_S).color(ui.visuals().weak_text_color()));
                }
            });
            ui.end_row();
        }
    });
    if let Some(m) = mode_change {
        if let Err(e) = pr.set_mode(m) {
            pr.error = Some(trf!("Could not change permissions: {e}"));
        }
    }
    if let Some(e) = &pr.error {
        ui.label(RichText::new(e).color(ui.visuals().warn_fg_color));
    }
    ui.add_space(theme::SP_S);
    ui.horizontal(|ui| {
        if ui.button(tr!("Copy path")).clicked() {
            *act = Some(Action::CopyPath(pr.path.clone()));
        }
        if ui.button(tr!("Close")).clicked() || ui.input(|i| i.key_pressed(Key::Escape) || i.key_pressed(Key::Enter)) {
            *close = true;
        }
    });
}

/// UI interactions are collected while drawing and applied afterwards, which
/// keeps borrowing simple and makes every action go through one place.
/// Something that opens when a drag rests on it (spring-loaded).
#[derive(Clone, PartialEq)]
enum Spring {
    Tab(usize),
    /// A folder in pane `pane`, column `col`. `columns`: Miller columns,
    /// where opening selects it; otherwise the view goes into it.
    Folder { pane: usize, col: usize, path: PathBuf, columns: bool },
}

impl Spring {
    /// How long the drag has to rest before it opens, in seconds.
    fn delay(&self) -> f64 {
        match self {
            Spring::Tab(_) => 0.5,
            Spring::Folder { .. } => 0.75,
        }
    }
}

#[derive(Clone)]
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
        /// With the mouse, nothing inside the folder is selected for the user:
        /// the next Delete or Send would act on an item they never picked.
        mouse: bool,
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
    /// Clear the selection in a column (a click on blank space).
    ClearSelection(usize),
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
    /// Replace a folder's whole sort order.
    SetSort(PathBuf, Sort),
    OpenSettingsAt(SettingsPage),
    CloseSettings,
    /// Multiply the thumbnail size.
    ThumbSize(f32),
    /// Make the active Miller column wider (+) or narrower (-), in points.
    ColumnWidth(f32),
    /// All Miller columns back to the automatic width.
    ResetColumnWidths,
    /// Fit the active column (true: all columns) to its names and data.
    FitColumns(bool),
    ToggleListThumbs,
    ToggleHidden,
    GlobalSearch,
    Undo,
    /// Select or unselect the cursor item; `advance` then moves down.
    MarkCursor { advance: bool },
    ToggleSelectionMode,
    SelectPatternDialog,
    SelectPattern { pattern: String, add: bool },
    InvertSelection,
    PauseOp(u64, bool),
    CancelOp(u64),
    CancelAllOps,
    /// Stop the comparison before a removal, or the Clean up scan (None).
    CleanupStop(Option<u64>),
    DriveMapStop,
    AnswerConflict(u64, crate::ops::Choice, bool),
    /// Bring back a conflict question put off with "Later".
    ShowConflict,
    /// Left arrow: close the folder, or go to the sidebar from the first column.
    LeftKey,
    FocusSidebar,
    FocusZone(Zone),
    /// Alt+arrow: move the keyboard to the area in that direction.
    AltMove(Dir),
    ShowRecent,
    ToggleInfo,
    SortPicker,
    SetSortGlobal(bool),
    ToggleTerminal,
    FocusTerminal,
    ShowStarred,
    ToggleStar,
    FocusFiles,
    OpenMore,
    OpenPalette(String),
    OpenGuide,
    /// The new features, and where they are.
    WhatsNew,
    CheckUpdates,
    UpdateNow,
    /// Replace the active column's filter.
    SetFilter(String),
    OpenSettings,
    QuickLook,
    CopySelectedPaths,
    OpenWith(PathBuf),
    /// Open a folder in File Explorer / the system file manager, even when
    /// CircleBack is the default one.
    OpenInExplorer(PathBuf),
    /// Try reading a folder that failed again now.
    RetryDir(PathBuf),
    Properties(PathBuf),
    /// Properties of the selected item, or of the folder in front.
    PropertiesOfSelection,
    /// Start an executable file (after the user said yes; true: and stop asking).
    #[cfg(unix)]
    RunFile(PathBuf, bool),
    /// Open a script with its app instead of running it.
    #[cfg(unix)]
    OpenAsDocument(PathBuf),
    OpenTerminal(PathBuf),
    /// Zip the selection into a new archive next to it.
    Compress,
    /// Extract the selected archives: `here` puts their contents next to
    /// them, otherwise each goes into a folder named after it.
    Extract { here: bool },
    /// Open the Extract dialog for the selected archives.
    ExtractDialog,
    /// Preview, then sort the Downloads folder by the folder rules.
    SortByRules,
    UndoAutoSort,
    /// The Nearby window; `SendNearby` offers the selection there.
    Nearby,
    CloseNearby,
    SendNearby,
    /// The Clean up page, for one drive when given.
    Cleanup(Option<PathBuf>),
    /// What fills a drive; with the folder in front, when given.
    DriveMap(Option<PathBuf>),
    /// How the disk behind a drive is doing; without one, the drive in front.
    DiskHealth(Option<PathBuf>),
    /// These drives, which leave together.
    Eject(Vec<PathBuf>),
    OpenBin,
    /// Go to a file's folder with it selected.
    ShowFile(PathBuf),
    NewTextFile(PathBuf),
    /// Color the selected folders (None clears).
    FolderColor(Option<u8>),
    /// Make the active folder's sort the default and drop per-folder sorts.
    SortAll(PathBuf),
    /// Folders first, or sorted in with the files, for this folder.
    ToggleFoldersFirst(PathBuf),
    SortIn(PathBuf, SortKey),
    /// Add (or flip) a further sort level.
    SortThen(PathBuf, SortKey),
    SortDrop(PathBuf, SortKey),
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
    /// Omnibox click: show the current path selected; deleting it leaves a
    /// search box, typing a word searches, > runs a command.
    OmniPath,
    TogglePreview,
    ToggleSplit,
    /// Open the split view if it isn't.
    OpenSplit,
    /// Compare the two folders of the split view, or stop doing so.
    Compare,
    /// Compare the folders that are open now.
    CompareAgain,
    CompareStop,
    /// List only what is different, or everything.
    CompareOnly,
    /// Copy what the other side lacks or has older; `within`: only these.
    CompareCopy {
        from: crate::compare::Side,
        what: crate::compare::What,
        within: Option<Vec<PathBuf>>,
    },
    /// Give keyboard focus to pane 0 (left) or 1 (right) of the split view.
    FocusPane(usize),
    /// F5 / F6 in the split view: copy or move the selection to the other pane.
    CopyToOther {
        mv: bool,
    },
    SetTheme(ThemeChoice),
    SetLook(Look),
    SetAccent(theme::AccentChoice),
    Pin(PathBuf),
    Unpin(PathBuf),
    ToggleTitlebar,
    ToggleSearchTab,
    ToggleSection(&'static str),
    FocusSearch,
    ClearFilter,
    /// Search the subfolders for what is typed in the search box.
    StartSearch,
    CloseSearch,
    /// Go to a search result: open its folder with it selected.
    RevealResult(usize),
    OpenResult(usize),
}

/// Navigation state of a tab that is not in front. The tab in front keeps its
/// state directly in `App` (columns, active, back, forward).
#[derive(Default)]
struct TabState {
    columns: Vec<Column>,
    active: usize,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    /// Scroll the columns to the active one when next drawn.
    scroll: bool,
    /// The tab shows search results.
    search: Option<Search>,
    /// The Clean up page is open in this tab.
    cleanup: bool,
    /// The Drive map page is open in this tab.
    map: bool,
}

pub struct App {
    icons: Icons,
    /// Native window handle (Windows), for shell menus and drag and drop.
    hwnd: Option<isize>,
    on_screen: crate::onscreen::KeepOnScreen,
    /// Design and accent the window icon was last drawn for.
    logo_key: Option<(Look, Color32)>,
    /// In-app drag in progress (platforms without native drag and drop).
    dragging: Option<Vec<PathBuf>>,
    /// A native drag just ended: Windows kept the mouse release for itself,
    /// so egui still thinks the button is down. Send it a release so the
    /// next click and drag work.
    release_after_drag: bool,
    /// Wayland drag source, so files can be dragged out to other apps.
    #[cfg(target_os = "linux")]
    wl_drag: Option<crate::wl_drag::Dragger>,
    #[cfg(target_os = "linux")]
    wl_drag_tried: bool,
    /// Where things can be dropped, recorded while drawing: folder rows first,
    /// then whole columns. Used on the next frame.
    row_zones: Vec<(Rect, PathBuf)>,
    col_zones: Vec<(Rect, PathBuf)>,
    drop_hover: Option<PathBuf>,
    /// Spring-loaded folders and tabs: hovering one while dragging opens it.
    /// Recorded while drawing, used on the next frame.
    spring_zones: Vec<(Rect, Spring)>,
    /// What the drag is resting on, since when, and whether it has opened.
    spring: Option<(Spring, f64, bool)>,
    /// Where the pointer was when something last sprang open. Opening moves
    /// things around (a new column slides in), so nothing else opens until
    /// the pointer moves: otherwise it could tunnel through folders by itself.
    spring_at: Option<egui::Pos2>,
    tabs: Vec<TabState>,
    tab: usize,
    ctx: egui::Context,
    loader: Loader,
    ops: Ops,
    columns: Vec<Column>,
    active: usize,
    view: ViewMode,
    show_hidden: bool,
    sort: Sort,
    path_edit: Option<String>,
    /// The path box is also the search box and the command line (no separate search box).
    omni: bool,
    path_edit_focus: bool,
    /// Put the caret at the end instead of selecting the whole path.
    path_caret_end: bool,
    /// The path box was opened from the omnibox: what is typed there can
    /// still become a search or a command.
    path_omni: bool,
    /// Frames left to keep the whole path selected after a click opened it
    /// (the click that opened the box would otherwise place the caret).
    path_select_hold: u8,
    /// Put the search box caret after the text when it gets focus.
    search_caret_end: bool,
    recent_dirs: Vec<PathBuf>,
    recent_files: Vec<PathBuf>,
    starred: HashSet<PathBuf>,
    git: crate::git::Git,
    meta: crate::meta::Meta,
    term: Option<crate::terminal::Terminal>,
    show_term: bool,
    term_focus: bool,
    /// The shell follows the folder in front.
    term_follow: bool,
    term_error: Option<String>,
    /// Keys and text typed into the terminal, taken from the input.
    term_input: Vec<egui::Event>,
    term_rect: Option<Rect>,
    thumbs: crate::thumbs::Thumbs,
    toolbar: Vec<(ToolItem, bool)>,
    action_bar: bool,
    thumb_size: f32,
    list_thumbs: bool,
    /// Row height in Columns and Details (taller rows show bigger pictures).
    row_h: f32,
    /// Widest name of the Miller column being drawn (rows pack to it).
    packed_name_w: Option<f32>,
    /// Miller column width for all columns (0: automatic) and per column.
    miller_w: f32,
    /// Widths of single Miller columns, by the folder they show.
    col_w: HashMap<PathBuf, f32>,
    /// Details column widths changed by dragging.
    field_w: HashMap<Field, f32>,
    /// Widths of the columns of search results.
    result_cols: ResultCols,
    /// Items deleted for good while results may still show them.
    deleted: Vec<PathBuf>,
    /// Column divider being dragged: (column, width when the drag started).
    col_drag: Option<(usize, f32)>,
    /// Rubber-band selection being dragged over blank space.
    marquee: Option<Marquee>,
    /// Tiles per row in the Thumbnails layout, and rows on screen (last frame).
    grid_cols: usize,
    grid_rows: usize,
    sort_global: bool,
    /// The sort menu (Ctrl+Shift+S): highlighted row.
    sort_picker: Option<SortPick>,
    /// The right pane shows all details (F11) instead of a big preview.
    info_mode: bool,
    /// The folder in front and since when (it counts as visited after a moment).
    seen_dir: Option<(PathBuf, std::time::Instant)>,
    /// Highlighted address bar suggestion.
    path_sel: Option<usize>,
    /// Folders of the last listed parent, for suggestions.
    path_list: Option<(PathBuf, Vec<Entry>)>,
    /// Where the suggestion list was drawn (a click there keeps the editor open).
    path_drop: Option<Rect>,
    /// Tab was pressed in the address bar.
    path_tab: bool,
    dialog: Option<Dialog>,
    clipboard: Option<(Vec<PathBuf>, bool)>,
    /// System clipboard sequence number right after our last Copy/Cut.
    clip_seq: u32,
    status: Option<(String, bool)>,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    scroll_columns_to_active: bool,
    /// Scroll there once more when the folder being read is listed: its
    /// column gets its real width only then.
    scroll_columns_when_listed: bool,
    /// The Miller column being drawn is narrower than it wants to be.
    column_squeezed: bool,
    /// Width of the column area last frame (a resize keeps the active column in view).
    miller_area_w: f32,
    pending_select: Option<PathBuf>,
    places: Vec<(String, PathBuf)>,
    actions: Vec<Action>,
    copy_text: Option<String>,
    preview: Preview,
    miller_fields: Vec<Field>,
    details_fields: Vec<Field>,
    views: Vec<SavedView>,
    default_view: Option<String>,
    counts: Counts,
    drives: Drives,
    health: crate::health::Health,
    /// Drives being ejected, with the job's number.
    ejecting: Vec<(u64, Vec<PathBuf>)>,
    bins: bin_ui::Bins,
    /// MEGA, OneDrive, Dropbox, ... (found in the background at startup).
    cloud: std::sync::Arc<std::sync::Mutex<Vec<crate::places::Place>>>,
    /// The visual language in use, and the settings of every look.
    look: Look,
    looks: [LookPrefs; 5],
    backdrop: crate::backdrop::Backdrop,
    /// The title, action bar and files together, on screen.
    sheet: Rect,
    /// Look and font choice the loaded fonts were made for.
    fonts_for: (Look, bool, crate::i18n::Lang),
    /// Colors for this frame (follows the system theme when set to).
    pal: Palette,
    show_preview: bool,
    split: bool,
    /// Which pane of the split view has focus. The focused pane's navigation
    /// lives in `columns`/`active`/`back`/`forward`; the other one in `other`.
    pane: usize,
    other: Option<TabState>,
    /// The two folders of the split view are being compared.
    compare: Option<compare_ui::Comparison>,
    /// Whether hidden files were shown when they were compared.
    compare_hidden: bool,
    /// Whether the pane being drawn right now is the focused one.
    drawing_focused: bool,
    pins: Vec<PathBuf>,
    custom_titlebar: bool,
    buttons_left: bool,
    run_without_asking: bool,
    language: LangChoice,
    applied_titlebar: bool,
    collapsed: HashSet<String>,
    focus_search: bool,
    search: Option<Search>,
    /// The query changed while results are showing: search again soon.
    search_restart: Option<std::time::Instant>,
    /// Known folders (Desktop, Downloads...) by path, for their icons.
    specials: HashMap<PathBuf, shell::Special>,
    folder_colors: HashMap<PathBuf, u8>,
    /// Per-folder sort; folders without one use `sort`.
    folder_sorts: Vec<(PathBuf, Sort)>,
    keymap: Keymap,
    /// The search box searches everywhere (Ctrl+Shift+F) instead of here.
    global_search: bool,
    search_new_tab: bool,
    settings: Option<Settings>,
    quick_look: Option<QuickLook>,
    /// Keyboard cursor in the sidebar (None: the keyboard drives the files).
    side_focus: Option<usize>,
    side_scroll: bool,
    /// Sidebar entries as drawn last frame, in order, with their labels.
    side_items: Vec<(SideTarget, String)>,
    side_items_next: Vec<(SideTarget, String)>,
    /// Keyboard focus on the top or bottom bar, and which item.
    ring: Option<(Zone, usize)>,
    /// Where the keyboard was before Alt+Up/Down took it to a bar, so the
    /// opposite key brings it back there.
    ring_from: Option<Origin>,
    /// Programs the user chose to run this session (not asked again).
    #[cfg(unix)]
    run_ok: HashSet<PathBuf>,
    /// Where the top bar had the keyboard last (the next visit starts there).
    ring_last_top: Option<egui::Pos2>,
    /// Reachable items of the bars, from the last frame.
    ring_items: Vec<(Zone, Rect, Action)>,
    ring_items_next: Vec<(Zone, Rect, Action)>,
    /// Open the ⋯ menu (from the keyboard).
    open_more: bool,
    palette: Option<CmdPalette>,
    /// The full-screen "search everywhere" bar.
    global_bar: Option<GlobalBar>,
    /// File operations that can be undone, newest last.
    undo_stack: Vec<crate::ops::UndoEntry>,
    /// What earlier runs left to undo, while it is being read.
    undo_before: Option<std::thread::JoinHandle<Vec<crate::ops::UndoEntry>>>,
    /// Dolphin-style: arrows move a cursor, Space selects.
    selection_mode: bool,
    /// Set just before drawing the cursor row in selection mode.
    cursor_outline: bool,
    /// The conflict panel's "apply to all" box.
    conflict_all: bool,
    /// A conflict put off with "Later": (job id, existing path). The overlay
    /// stays hidden for it, and R/K/S type into the app again.
    conflict_later: Vec<(u64, PathBuf)>,
    /// The job whose question is showing. Its keys only count once nothing was
    /// typed for a moment: it can come up while the user types elsewhere.
    conflict_shown: Option<(u64, std::time::Instant, bool)>,
    /// The newest job seen, and where the user was when each one started:
    /// (job, folder, selected item).
    last_job: u64,
    job_from: Vec<(u64, PathBuf, Option<PathBuf>)>,
    /// The message from before the newest job started.
    old_status: Option<(String, bool)>,
    /// Items that can only be deleted for good, to ask about once no other
    /// question is open.
    ask_delete: Vec<PathBuf>,
    /// What the taskbar / dock icon shows now, to only tell the OS on change.
    task_state: crate::taskbar::State,
    updater: crate::update::Updater,
    /// "What's new", "Show me" and the "New" marks.
    news: news_ui::News,
    rules: crate::rules::RuleSet,
    organizer: crate::rules::Organizer,
    /// What the rules did by themselves: undone on its own, not by Ctrl+Z.
    auto_undo: Vec<crate::ops::UndoEntry>,
    auto_note: Option<(String, std::time::Instant)>,
    /// Sending to and receiving from devices on the network.
    nearby: nearby_ui::Nearby,
    cleanup: cleanup_ui::Page,
    usage: usage_ui::Page,
}

#[derive(Clone, PartialEq)]
enum SideTarget {
    /// A folder; true when it is a pinned favorite (Delete unpins it).
    Dir(PathBuf, bool),
    View(usize),
    SaveView,
    Recent,
    Starred,
    Cleanup,
    DriveMap,
    Bin,
}

/// Ctrl+K: every command, searchable.
struct CmdPalette {
    query: String,
    sel: usize,
    focus: bool,
    /// Bring the selected row into view (only after it changed).
    scroll: bool,
}

struct PaletteItem {
    group: &'static str,
    label: String,
    keys: String,
    acts: Vec<Action>,
}

/// The outer bars that Alt+Up / Alt+Down reach.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Zone {
    Top,
    Bottom,
}

/// The four Alt+arrow directions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// What had the keyboard before it moved to a bar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Origin {
    Files,
    Sidebar(usize),
}

/// Keys for jumping to a bar item (shown on the items).
const HINT_KEYS: &str = "abcdefghijklmnopqrstuvwxyz";

/// "Search everywhere": a big search bar over the window with live results.
struct GlobalBar {
    query: String,
    focus: bool,
    search: Option<Search>,
    /// When the query last changed (the search restarts after a short pause).
    changed: Option<std::time::Instant>,
}

/// Quick filters shown as chips under the global search bar.
fn search_chips() -> [(&'static str, &'static str); 8] {
    [
    (tr!("Folders"), "type:folder"),
    (tr!("Files"), "type:file"),
    (tr!("Documents"), "type:doc"),
    (tr!("Images"), "type:image"),
    (tr!("Music"), "type:audio"),
    (tr!("Videos"), "type:video"),
    (tr!("This week"), "date:week"),
    (tr!("Over 100 MB"), "size:>100MB"),
    ]
}

/// Add `token` to a query, or take it out if it is there.
fn toggle_token(query: &str, token: &str) -> String {
    let mut words: Vec<&str> = query.split_whitespace().collect();
    if let Some(k) = words.iter().position(|w| w.eq_ignore_ascii_case(token)) {
        words.remove(k);
    } else {
        words.push(token);
    }
    let mut out = words.join(" ");
    if !out.is_empty() && !out.ends_with(' ') {
        out.push(' ');
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GlobalAct {
    Reveal,
    Open,
    AllInTab,
    Close,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum SettingsPage {
    #[default]
    General,
    Search,
    Appearance,
    Toolbar,
    Rules,
    Keys,
    Help,
}

/// Choices on the General page, copied in and applied after drawing.
struct General {
    sort_global: bool,
    folders_first: bool,
    list_thumbs: bool,
    thumb_size: f32,
    row_h: f32,
    show_hidden: bool,
    git: bool,
    search_new_tab: bool,
    term_follow: bool,
    custom_titlebar: bool,
    buttons_left: bool,
    ask_to_run: bool,
    /// CircleBack's own bin on drives without one, and when it is emptied.
    bin: bool,
    check_moves: bool,
    bin_days: u32,
    language: LangChoice,
}

/// Things the top bar can show, in the order the user chose.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToolItem {
    Nav,
    Path,
    NewFolder,
    Cut,
    Copy,
    Paste,
    Rename,
    Delete,
    Views,
    Sort,
    Split,
    Preview,
    Info,
    Terminal,
    Star,
    Hidden,
    Settings,
    More,
    Search,
}

impl ToolItem {
    /// Default order; the bool says whether it is shown.
    const DEFAULT: [(ToolItem, bool); 19] = [
        (ToolItem::Nav, true),
        (ToolItem::Path, true),
        (ToolItem::Search, false),
        (ToolItem::Sort, true),
        (ToolItem::Views, true),
        (ToolItem::Split, true),
        (ToolItem::Preview, true),
        (ToolItem::NewFolder, false),
        (ToolItem::Cut, false),
        (ToolItem::Copy, false),
        (ToolItem::Paste, false),
        (ToolItem::Rename, false),
        (ToolItem::Delete, false),
        (ToolItem::Info, false),
        (ToolItem::Terminal, false),
        (ToolItem::Star, false),
        (ToolItem::Hidden, false),
        (ToolItem::Settings, false),
        (ToolItem::More, true),
    ];

    fn label(self) -> &'static str {
        match self {
            ToolItem::Nav => tr!("Back, Forward, Parent"),
            ToolItem::Path => tr!("Path (address bar)"),
            ToolItem::NewFolder => tr!("New folder"),
            ToolItem::Cut => tr!("Cut"),
            ToolItem::Copy => tr!("Copy"),
            ToolItem::Paste => tr!("Paste"),
            ToolItem::Rename => tr!("Rename"),
            ToolItem::Delete => tr!("Delete"),
            ToolItem::Views => tr!("Layouts (Columns, Details, Thumbnails)"),
            ToolItem::Sort => tr!("Sort"),
            ToolItem::Split => tr!("Split view"),
            ToolItem::Preview => tr!("Preview pane"),
            ToolItem::Info => tr!("Info panel"),
            ToolItem::Terminal => tr!("Terminal panel"),
            ToolItem::Star => tr!("Star"),
            ToolItem::Hidden => tr!("Show hidden files"),
            ToolItem::Settings => tr!("Settings"),
            ToolItem::More => tr!("More (⋯ menu)"),
            ToolItem::Search => tr!("Separate search box (otherwise the path box searches)"),
        }
    }

    /// Items next to each other in the same group share a frame of space;
    /// a separator goes between groups.
    fn group(self) -> u8 {
        match self {
            ToolItem::Nav => 0,
            ToolItem::Path => 1,
            ToolItem::NewFolder | ToolItem::Cut | ToolItem::Copy | ToolItem::Paste | ToolItem::Rename | ToolItem::Delete => 2,
            ToolItem::Views | ToolItem::Sort => 3,
            ToolItem::Search => 5,
            _ => 4,
        }
    }

    /// Width it takes, to leave room for the stretchy path and search box.
    fn width(self) -> f32 {
        match self {
            ToolItem::Nav => 3.0 * 32.0 + 6.0,
            ToolItem::Views => 96.0,
            ToolItem::Sort => 118.0,
            ToolItem::Path => 160.0,
            ToolItem::Search => 236.0,
            _ => 32.0,
        }
    }
}

/// The saved toolbar, completed with items added in later versions (hidden).
fn normalize_toolbar(saved: &[(ToolItem, bool)]) -> Vec<(ToolItem, bool)> {
    let mut v: Vec<(ToolItem, bool)> = Vec::new();
    for &(t, on) in saved {
        if !v.iter().any(|x| x.0 == t) {
            v.push((t, on));
        }
    }
    for (t, on) in ToolItem::DEFAULT {
        if !v.iter().any(|x| x.0 == t) {
            v.push((t, on && saved.is_empty()));
        }
    }
    // The ⋯ menu holds things found nowhere else.
    if let Some(m) = v.iter_mut().find(|x| x.0 == ToolItem::More) {
        m.1 = true;
    }
    v
}

/// The sort menu: highlighted row, the level (pill) picked with Left/Right,
/// and the pill being dragged.
#[derive(Clone)]
struct SortPick {
    row: usize,
    pill: Option<usize>,
    drag: Option<usize>,
}

/// The Settings window.
#[derive(Default)]
struct Settings {
    /// Waiting for a key press to bind to this command.
    capture: Option<keymap::Command>,
    filter: String,
    page: SettingsPage,
    /// Top bar page: the row being dragged, and the row picked.
    tb_drag: Option<usize>,
    tb_sel: Option<usize>,
    /// Whether CircleBack is the default file manager (Windows), once checked.
    default_fm: Option<bool>,
    rules: rules_ui::PageState,
}

/// The illustrated user guide (rendered by GitHub).
pub const GUIDE_URL: &str = "https://github.com/nannolo45/CircleBack/blob/main/docs/GUIDE.md";

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        setup_style(&ctx);
        egui_extras::install_image_loaders(&ctx);

        let persisted: Persisted = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();
        crate::i18n::set(persisted.language.lang());
        crate::drivebin::ON.store(!persisted.bin_off, std::sync::atomic::Ordering::Relaxed);
        crate::copy::CHECK_MOVES.store(!persisted.moves_unchecked, std::sync::atomic::Ordering::Relaxed);
        crate::drivebin::remember_shares(&persisted.bin_shares);
        let mut looks = Look::ALL.map(LookPrefs::defaults);
        // Settings from before looks existed belong to Classic.
        looks[0].mode = persisted.theme;
        if persisted.accent != 0 {
            looks[0].accent = theme::AccentChoice::Preset(persisted.accent);
        }
        for (l, p) in &persisted.looks {
            looks[l.index()] = *p;
        }
        let mut look = persisted.look;
        // For screenshots and tests: CIRCLEBACK_LOOK=swiss, or swiss:dark.
        if let Ok(v) = std::env::var("CIRCLEBACK_LOOK") {
            let mut it = v.split(':');
            let name = it.next().unwrap_or("");
            if let Some(l) = Look::ALL.iter().find(|l| l.label().eq_ignore_ascii_case(name)) {
                look = *l;
            }
            match it.next() {
                Some("dark") => looks[look.index()].mode = ThemeChoice::Dark,
                Some("light") => looks[look.index()].mode = ThemeChoice::Light,
                _ => {}
            }
        }
        if let Some(gl) = &cc.gl {
            crate::blur::init(gl);
        }
        let prefs = looks[look.index()];
        theme::load_fonts(&ctx, look, prefs.theme_font);
        theme::apply(&ctx, look, &prefs);
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(system_theme(prefs.mode)));
        if persisted.custom_titlebar {
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
        }

        let home = home_dir();
        let startup_view = persisted
            .default_view
            .as_ref()
            .and_then(|n| persisted.views.iter().position(|v| &v.name == n));
        let start = persisted
            .last_dir
            .clone()
            .filter(|p| p.is_dir() || fs::is_drives(p))
            .or_else(|| home.clone())
            .unwrap_or_else(fs::root);

        let mut places = Vec::new();
        let mut specials = HashMap::new();
        for k in shell::Special::ALL {
            let p = if k == shell::Special::Home {
                home.clone()
            } else {
                shell::known_folder(k)
            };
            let Some(p) = p.filter(|p| p.is_dir()) else {
                continue;
            };
            // Skip folders that fall back to home itself (unset XDG dirs).
            if k != shell::Special::Home && Some(&p) == home.as_ref() {
                continue;
            }
            specials.insert(p.clone(), k);
            places.push((k.label().to_owned(), p));
        }

        if let Some(dir) = crate::index::default_dir() {
            crate::index::start(dir);
        }
        let ops = Ops::new(ctx.clone());
        let mut app = Self {
            ctx: ctx.clone(),
            loader: Loader::new(ctx.clone(), ops.watches()),
            rules: persisted.rules,
            organizer: crate::rules::Organizer::new(ctx.clone(), ops.submitter()),
            auto_undo: Vec::new(),
            auto_note: None,
            ops,
            icons: Icons::new(&ctx),
            hwnd: None,
            on_screen: Default::default(),
            logo_key: None,
            dragging: None,
            release_after_drag: false,
            #[cfg(target_os = "linux")]
            wl_drag: None,
            #[cfg(target_os = "linux")]
            wl_drag_tried: false,
            row_zones: Vec::new(),
            col_zones: Vec::new(),
            spring_zones: Vec::new(),
            spring: None,
            spring_at: None,
            drop_hover: None,
            tabs: vec![TabState::default()],
            tab: 0,
            columns: Vec::new(),
            active: 0,
            view: persisted.view,
            show_hidden: persisted.show_hidden,
            sort: persisted.sort,
            path_edit: None,
            omni: true,
            path_edit_focus: false,
            path_caret_end: false,
            path_omni: false,
            path_select_hold: 0,
            search_caret_end: false,
            dialog: None,
            clipboard: None,
            clip_seq: 0,
            status: None,
            back: Vec::new(),
            forward: Vec::new(),
            scroll_columns_to_active: true,
            scroll_columns_when_listed: false,
            column_squeezed: false,
            miller_area_w: 0.0,
            pending_select: None,
            places,
            actions: Vec::new(),
            copy_text: None,
            preview: Preview::default(),
            miller_fields: persisted.miller_fields,
            details_fields: persisted.details_fields,
            views: persisted.views,
            default_view: persisted.default_view,
            counts: Counts::new(ctx.clone()),
            drives: Drives::new(ctx.clone()),
            health: crate::health::Health::new(ctx.clone()),
            ejecting: Vec::new(),
            bins: bin_ui::Bins::new(ctx.clone(), persisted.bin_days),
            cloud: {
                let cell = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                let (c2, ctx2) = (cell.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let v = crate::places::cloud_places();
                    if let Ok(mut g) = c2.lock() {
                        *g = v;
                    }
                    ctx2.request_repaint();
                });
                cell
            },
            look,
            looks,
            backdrop: Default::default(),
            sheet: Rect::NOTHING,
            fonts_for: (look, prefs.theme_font, crate::i18n::lang()),
            pal: Palette::new(true, look, &prefs),
            show_preview: persisted.show_preview,
            split: false,
            pane: 0,
            other: None,
            compare: None,
            compare_hidden: false,
            drawing_focused: true,
            pins: persisted.pins,
            recent_dirs: persisted.recent_dirs,
            recent_files: persisted.recent_files,
            meta: crate::meta::Meta::new(),
            term: None,
            show_term: false,
            term_focus: false,
            term_follow: persisted.term_follow,
            sort_global: persisted.sort_global,
            thumbs: crate::thumbs::Thumbs::new(&ctx),
            toolbar: if persisted.toolbar_v < 3 { ToolItem::DEFAULT.to_vec() } else { normalize_toolbar(&persisted.toolbar) },
            action_bar: persisted.action_bar,
            thumb_size: if persisted.thumb_size > 0.0 { persisted.thumb_size.clamp(MIN_THUMB, MAX_THUMB) } else { 128.0 },
            list_thumbs: persisted.list_thumbs,
            row_h: persisted.row_h.clamp(ROW_H, MAX_ROW_H),
            miller_w: persisted.miller_w,
            col_w: persisted.col_w.iter().cloned().collect(),
            field_w: persisted.field_w.iter().copied().collect(),
            result_cols: persisted.result_cols,
            deleted: Vec::new(),
            col_drag: None,
            marquee: None,
            packed_name_w: None,
            grid_cols: 1,
            grid_rows: 1,
            sort_picker: None,
            term_error: None,
            term_input: Vec::new(),
            term_rect: None,
            info_mode: false,
            git: {
                let mut g = crate::git::Git::new();
                g.enabled = persisted.git_status;
                g
            },
            starred: persisted.starred.into_iter().collect(),
            seen_dir: None,
            path_sel: None,
            path_list: None,
            path_drop: None,
            path_tab: false,
            custom_titlebar: persisted.custom_titlebar,
            buttons_left: persisted.buttons_left,
            run_without_asking: persisted.run_without_asking,
            language: persisted.language,
            search_new_tab: persisted.search_new_tab,
            applied_titlebar: persisted.custom_titlebar,
            collapsed: persisted.collapsed.into_iter().collect(),
            focus_search: false,
            search: None,
            search_restart: None,
            specials,
            folder_colors: persisted.folder_colors.into_iter().collect(),
            folder_sorts: persisted.folder_sorts,
            keymap: Keymap::new(&persisted.shortcuts),
            global_search: false,
            settings: None,
            quick_look: None,
            side_focus: None,
            side_scroll: false,
            side_items: Vec::new(),
            side_items_next: Vec::new(),
            ring: None,
            ring_items: Vec::new(),
            ring_items_next: Vec::new(),
            ring_from: None,
            #[cfg(unix)]
            run_ok: HashSet::new(),
            ring_last_top: None,
            open_more: false,
            palette: None,
            global_bar: None,
            undo_stack: Vec::new(),
            undo_before: eframe::storage_dir(nearby_ui::APP_ID).and_then(|d| {
                crate::undo::keep_in(d.join("undo"));
                std::thread::Builder::new().name("undo-load".into()).spawn(crate::undo::load).ok()
            }),
            selection_mode: false,
            cursor_outline: false,
            conflict_all: false,
            conflict_later: Vec::new(),
            conflict_shown: None,
            last_job: 0,
            job_from: Vec::new(),
            old_status: None,
            ask_delete: Vec::new(),
            task_state: crate::taskbar::State::default(),
            updater: crate::update::Updater::new(persisted.update_check, persisted.update_background, persisted.update_last),
            news: news_ui::News::new(&persisted.last_version, persisted.news_cards, persisted.news_marks.clone(), persisted.news_marked),
            nearby: nearby_ui::Nearby::default(),
            cleanup: cleanup_ui::Page::default(),
            usage: usage_ui::Page::new(&ctx, persisted.fast_scan),
        };
        app.organizer.set(&app.rules);
        app.nearby_startup();
        app.set_chain(&start);
        let last_tabs: Vec<PathBuf> = persisted
            .last_tabs
            .iter()
            .filter(|d| d.is_dir() || fs::is_drives(d))
            .cloned()
            .collect();
        if last_tabs.len() > 1 {
            app.open_tabs(&last_tabs, persisted.last_active_tab);
        }
        if let Some(k) = startup_view {
            app.apply_view(k, true);
            app.back.clear();
        }
        if persisted.split {
            let dir = persisted
                .split_dir
                .filter(|d| d.is_dir() || fs::is_drives(d))
                .unwrap_or_else(|| app.current_dir());
            app.open_split(&dir);
        }
        #[cfg(target_os = "linux")]
        std::thread::spawn(crate::linux::adopt_archives_once);
        // What was on the command line arrives as a new tab (see open_requests).
        crate::single::set_context(&ctx);
        app
    }

    // ------------------------------------------------------------------
    // Navigation model

    /// Set (or with None, forget) the width of column `i`: it is kept for
    /// the folder that column shows, and comes back whenever it is open.
    fn set_col_w(&mut self, i: usize, w: Option<f32>) {
        let Some(dir) = self.columns.get(i).map(|c| c.dir.clone()) else { return };
        match w {
            Some(w) => {
                self.col_w.insert(dir, w);
            }
            None => {
                self.col_w.remove(&dir);
            }
        }
    }

    /// Width of the longest name in Miller column `i` (cached per listing).
    fn widest_name(&mut self, ctx: &egui::Context, i: usize, view: &ColView) -> f32 {
        let key = list_key(view);
        if let Some((k, w)) = self.columns[i].name_w {
            if k == key {
                return w;
            }
        }
        let font = FontId::proportional(theme::TEXT_M);
        let w = ctx.fonts_mut(|f| {
            (0..view.len().min(3000))
                .map(|k| f.layout_no_wrap(view.get(k).name.clone(), font.clone(), Color32::WHITE).size().x)
                .fold(0.0f32, f32::max)
        });
        self.columns[i].name_w = Some((key, w));
        w
    }

    /// Width that wraps Miller column `i` around its names and data. With
    /// `on_screen`, only the names you can see count (what the rows pack to).
    fn fit_col_w(&mut self, ctx: &egui::Context, i: usize, on_screen: bool) -> Option<f32> {
        let view = self.column_view(i)?;
        let nw = if view.len() == 0 {
            120.0
        } else {
            match self.columns[i].vis_name_w.filter(|_| on_screen) {
                Some(w) => w,
                None => self.widest_name(ctx, i, &view),
            }
        };
        let name_x = if self.row_h > ROW_H + 2.0 { 16.0 + (self.row_h - 8.0) + 10.0 } else { 40.0 };
        let fw: f32 = self.column_fields().iter().map(|f| f.width(true)).sum();
        // Name, gap, fields, chevron, row inset, and a little air at the end.
        Some((name_x + nw + theme::SP_M + fw + 10.0 + ROW_INSET + theme::SP_M).clamp(MIN_COL_W, MAX_COL_W).round())
    }

    fn own_col_w(&self, i: usize) -> Option<f32> {
        self.columns.get(i).and_then(|c| self.col_w.get(&c.dir)).copied()
    }

    /// Width column `i` gets when there is room: set by hand, or wide enough
    /// for the longest name and the fields, within reason.
    fn wanted_col_w(&mut self, ctx: &egui::Context, i: usize, auto_w: f32) -> f32 {
        match self.own_col_w(i) {
            Some(w) => w,
            None if !self.split && self.miller_w <= 0.0 => {
                self.fit_col_w(ctx, i, false).map_or(auto_w, |f| f.clamp(MIN_AUTO_COL_W, MAX_AUTO_COL_W))
            }
            None => auto_w,
        }
    }

    /// Width of Miller column `i` as drawn last (for the keyboard resize).
    fn col_width(&self, i: usize) -> f32 {
        self.own_col_w(i).unwrap_or(if self.miller_w > 0.0 {
            self.miller_w
        } else {
            COL_W + self.miller_fields.iter().map(|f| f.width(true)).sum::<f32>()
        })
    }

    fn current_dir(&self) -> PathBuf {
        self.columns[self.active].dir.clone()
    }

    /// The item file actions work on. While results are on screen that is the
    /// picked result, never what is selected in the folder behind them.
    fn selected_path(&self) -> Option<PathBuf> {
        if let Some(s) = &self.search {
            return s.selected().map(|e| e.path.clone());
        }
        self.columns[self.active].selected.clone()
    }

    /// What the path box shows after the open folder: the one item selected
    /// in it, if any.
    fn path_tail(&self) -> Option<PathBuf> {
        if self.search.is_some() {
            return None;
        }
        single_selected(&self.columns[self.active]).map(Path::to_path_buf)
    }

    /// The path the path box shows, as text to edit or copy.
    fn shown_path(&self) -> String {
        self.path_tail().unwrap_or_else(|| self.current_dir()).display().to_string()
    }

    /// Everything selected in the active column, in display order; or the
    /// picked search results.
    fn selection(&mut self) -> Vec<PathBuf> {
        let a = self.active;
        if let Some(s) = &self.search {
            return s.selection().into_iter().map(|e| e.path.clone()).collect();
        }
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

    /// The selection for work on the files themselves. Among search results, a
    /// selected folder stands for the selected items inside it.
    fn work_selection(&mut self) -> Vec<PathBuf> {
        let sel = self.selection();
        if self.search.is_some() { outermost(sel) } else { sel }
    }

    /// Whether the list in front holds drives, which can't be copied, renamed
    /// or deleted. Search results are always files and folders.
    fn at_drives(&self) -> bool {
        self.search.is_none() && fs::is_root(&self.current_dir())
    }

    /// Remember where the user is as jobs start; `ended`: the newest one that
    /// is over already.
    fn note_new_jobs(&mut self, ended: Option<u64>) {
        let newest = self.ops.jobs.iter().map(|j| j.id).max().max(ended).unwrap_or(0);
        if newest <= self.last_job {
            return;
        }
        let selected = self.columns[self.active].selected.clone();
        for id in self.last_job + 1..=newest {
            self.job_from.push((id, self.current_dir(), selected.clone()));
        }
        self.last_job = newest;
        self.old_status = self.status.clone();
    }

    /// Bring search results up to date after files were moved, renamed or deleted.
    fn refresh_results(&mut self, undo: Option<&crate::ops::UndoEntry>) {
        use crate::ops::UndoStep;
        let gone = |p: &Path| p.symlink_metadata().is_err();
        let mut changes: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
        for s in undo.iter().flat_map(|u| &u.steps) {
            match s {
                UndoStep::MoveBack { now, was } => {
                    changes.insert(was.clone(), Some(now.clone()));
                }
                UndoStep::Restore(p) | UndoStep::FromBin { was: p, .. } if gone(p) => {
                    changes.insert(p.clone(), None);
                }
                _ => {}
            }
        }
        for p in std::mem::take(&mut self.deleted) {
            if gone(&p) {
                changes.insert(p, None);
            } else {
                // Perhaps still waiting for its turn.
                self.deleted.push(p);
            }
        }
        if self.ops.jobs.is_empty() {
            self.deleted.clear();
        }
        let others = self.other.iter_mut().chain(&mut self.tabs).filter_map(|t| t.search.as_mut());
        for s in self.search.iter_mut().chain(others) {
            s.update_paths(&changes);
        }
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
        if c.marked.remove(&path) {
            // Ctrl+click on a selected item takes it out. The cursor stays on
            // it (drawn as an outline only) unless that leaves one item or
            // none: then the one left is the selection, or nothing is.
            c.selected = match c.marked.len() {
                0 => None,
                1 => c.marked.iter().next().cloned(),
                _ => Some(path.clone()),
            };
        } else {
            c.marked.insert(path.clone());
            c.selected = Some(path.clone());
        }
        c.anchor = Some(path);
        c.gap = None;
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
        if let Some(s) = self.search.as_mut() {
            s.select_all();
            return;
        }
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
                if !c.overview && p.is_dir() && self.columns.len() == col + 1 {
                    self.columns.push(Column::new(p));
                }
            }
        }
    }

    /// Rebuild the column chain so that `dir` is the active column.
    fn set_chain(&mut self, dir: &Path) {
        self.columns = chain_columns(dir);
        self.active = self.columns.len() - 1;
        self.scroll_columns_to_active = true;
    }

    fn navigate(&mut self, dir: &Path, record: bool) {
        let cur = self.current_dir();
        if cur == dir {
            // The drives in the layout for folders: back to the overview.
            if fs::is_drives(dir) && !self.at_overview() {
                self.set_chain(dir);
            }
            return;
        }
        if record {
            self.back.push(cur);
            self.forward.clear();
        }
        self.set_chain(dir);
    }

    /// The drives overview is in front.
    fn at_overview(&self) -> bool {
        self.columns[self.active].overview
    }

    fn select(&mut self, col: usize, path: PathBuf, is_dir: bool) {
        self.active = col;
        // The overview has no next column to show a folder in.
        let is_dir = is_dir && !self.columns[col].overview;
        let c = &mut self.columns[col];
        c.anchor = Some(path.clone());
        c.gap = None;
        if !c.marked.is_empty() {
            c.marked.clear();
            c.selected = None;
        }
        if c.selected.as_ref() != Some(&path) {
            c.selected = Some(path.clone());
            // A folder left open by a click on blank space stays as it is.
            if open_child(&self.columns, col) != Some(path.as_path()) {
                self.columns.truncate(col + 1);
                if is_dir {
                    self.columns.push(Column::new(path));
                }
            }
        } else if is_dir && self.columns.len() == col + 1 {
            self.columns.push(Column::new(path));
        }
        self.columns[col].scroll_to_sel = true;
        self.scroll_columns_to_active = true;
    }

    /// Enter the selected folder, or open the selected file.
    /// Open a file with its app, or run it when it is a program (Linux:
    /// an executable binary, AppImage or script; asked once per file).
    fn open_file(&mut self, path: &Path) {
        #[cfg(unix)]
        if let Some(kind) = crate::props::runnable(path) {
            if self.run_ok.contains(path) || self.run_without_asking {
                self.run_file(path);
            } else {
                self.dialog = Some(Dialog::RunFile {
                    path: path.to_path_buf(),
                    script: kind == crate::props::Runnable::Script,
                    never_ask: false,
                });
            }
            return;
        }
        // Archives open the Extract window: always on Windows (Explorer
        // would open a zip as a folder), and on Linux while CircleBack's own
        // "Extract" entry is their default app.
        #[cfg(target_os = "linux")]
        let ours = crate::linux::extracts_by_default(path) || crate::volumes::joined_name(path).is_some();
        #[cfg(not(target_os = "linux"))]
        let ours = true;
        if ours && crate::archive::is_archive(path) {
            self.extract_dialog(vec![path.to_path_buf()]);
            return;
        }
        if let Err(e) = open::that_detached(path) {
            self.status = Some((trf!("Could not open {}: {e}", path.display()), true));
        }
    }

    /// Extract each archive next to itself (see [`Op::Extract`]).
    fn extract(&mut self, archives: Vec<PathBuf>, here: bool) {
        let archives = crate::archive::one_per_set(archives);
        if archives.is_empty() {
            self.status = Some((tr!("Select a zip, 7z or tar archive to extract").to_owned(), true));
            return;
        }
        for archive in archives {
            let Some(parent) = archive.parent().map(Path::to_path_buf) else {
                continue;
            };
            self.ops.submit(Op::Extract { archive, parent, here });
        }
    }

    #[cfg(unix)]
    fn run_file(&mut self, path: &Path) {
        self.run_ok.insert(path.to_path_buf());
        match crate::props::run(path) {
            Ok(()) => self.status = Some((trf!("Started {}", fs::display_name(path)), false)),
            Err(e) => self.status = Some((trf!("Could not run {}: {e}", fs::display_name(path)), true)),
        }
    }

    fn activate(&mut self, col: usize, path: PathBuf, is_dir: bool) {
        if is_dir && self.columns[col].overview {
            self.active = col;
            self.navigate(&path, true);
        } else if is_dir {
            self.select(col, path, true);
            if self.view != ViewMode::Columns {
                self.back.push(self.columns[col].dir.clone());
                self.forward.clear();
            }
            self.active = col + 1;
            let c = &mut self.columns[col + 1];
            if c.selected.is_none() {
                c.select_first = true;
            }
            self.scroll_columns_to_active = true;
        } else {
            self.remember_opened(&path);
            self.open_file(&path);
        }
    }

    /// Show a ready-made list (Recent, Starred) like search results.
    fn show_list(&mut self, title: &str, entries: Vec<Entry>, group: crate::search::Grouping, sort: crate::search::ResultSort) {
        let mut s = Search::fixed(title, entries, group);
        s.set_order(vec![(sort, true)], group);
        let dir = self.current_dir();
        let replace_own = self.search.as_ref().is_some_and(|x| x.own_tab);
        if self.search_new_tab && !replace_own {
            self.new_tab(&dir);
        }
        s.own_tab = self.search_new_tab || replace_own;
        let a = self.active;
        self.columns[a].filter.clear();
        self.search = Some(s);
    }

    /// A file opened from CircleBack goes to the top of Recent.
    fn remember_opened(&mut self, path: &Path) {
        self.recent_files.retain(|p| p != path);
        self.recent_files.insert(0, path.to_path_buf());
        self.recent_files.truncate(60);
    }

    fn go_up(&mut self) {
        if self.active > 0 {
            if self.view != ViewMode::Columns {
                self.back.push(self.current_dir());
                self.forward.clear();
            }
            self.active -= 1;
            // Close the folder we leave: the parent becomes the last column.
            self.columns.truncate(self.active + 1);
            self.columns[self.active].scroll_to_sel = true;
            self.scroll_columns_to_active = true;
            if self.view != ViewMode::Columns && fs::is_drives(&self.columns[self.active].dir) {
                self.columns[self.active].overview = true;
            }
        }
    }

    /// The color a folder is painted in: the user's choice or the default yellow.
    fn folder_tint(&self, p: &Path) -> Color32 {
        theme::folder_color(self.folder_colors.get(p).copied())
    }

    /// Color and emblem of a painted folder icon.
    fn folder_look(&self, p: &Path) -> (Color32, Option<Glyph>) {
        match self.specials.get(p) {
            Some(&k) => {
                let (g, c) = theme::special_glyph(k);
                let c = self.folder_colors.get(p).map_or(c, |&i| theme::folder_color(Some(i)));
                (c, Some(g))
            }
            None => (self.folder_tint(p), None),
        }
    }

    /// Whether a folder gets a painted icon instead of the system one.
    fn custom_folder(&self, p: &Path) -> bool {
        self.specials.contains_key(p) || self.folder_colors.contains_key(p)
    }

    /// The sort order of `dir`: its own if one was picked, else the default.
    fn sort_for(&self, dir: &Path) -> Sort {
        self.folder_sorts
            .iter()
            .rev()
            .find(|(p, _)| p == dir)
            .map(|(_, s)| *s)
            .unwrap_or(self.sort)
    }

    fn column_view(&mut self, i: usize) -> Option<ColView> {
        let show_hidden = self.show_hidden;
        // Drives stay in the order of their letters, unless sorted by hand.
        let dir = &self.columns[i].dir;
        let as_listed = fs::is_drives(dir) && !self.folder_sorts.iter().any(|(p, _)| p == dir);
        let sort = (!as_listed).then(|| self.sort_for(dir));
        let by_size = sort.is_some_and(|s| s.level_of(SortKey::Size).is_some());
        let sizes = if by_size { self.usage.rev } else { 0 };
        let col = &self.columns[i];
        let listing = self.loader.get(&col.dir)?;
        let generation = listing.generation;
        let entries = listing.entries.clone();
        let error = listing.error.clone();

        let compare = self.compare.as_ref().and_then(|c| c.filter(&col.dir).map(|v| (c, v)));
        let version = compare.map(|c| c.1);

        let valid = matches!(&col.cache, Some(c) if c.generation == generation
            && c.compare == version && c.filter == col.filter && c.show_hidden == show_hidden && c.sort == sort && c.sizes == sizes);
        let known: Vec<u64> = match sizes {
            0 => Vec::new(),
            _ if valid => Vec::new(),
            _ => entries.iter().map(|e| if e.is_dir { self.folder_size(e).map_or(0, |s| s.0) } else { e.size }).collect(),
        };
        let col = &mut self.columns[i];
        if !valid {
            let f = Filter::parse(&col.filter);
            let mut indices: Vec<usize> = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| (show_hidden || !e.hidden) && (f.is_empty() || f.matches(e)))
                .filter(|(_, e)| compare.is_none_or(|(c, _)| c.mark(&e.path).is_some()))
                .map(|(k, _)| k)
                .collect();
            if let Some(sort) = sort {
                sort_indices(&entries, &mut indices, sort, &known);
            }
            col.cache = Some(ViewCache {
                generation,
                filter: col.filter.clone(),
                show_hidden,
                sort,
                compare: version,
                sizes,
                indices: Arc::new(indices),
            });
            // What a comparison leaves out of the list must not stay selected:
            // Delete would take a file that nobody sees.
            if let Some((c, _)) = compare {
                col.marked.retain(|p| c.mark(p).is_some());
                if col.selected.as_ref().is_some_and(|p| c.mark(p).is_none()) {
                    col.selected = None;
                    col.anchor = None;
                }
            }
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
                self.columns[a].select_first = false;
                self.select(a, p, is_dir);
                self.columns[a].center_sel = true;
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

    /// Move the cursor without touching the selected (marked) items.
    fn move_cursor(&mut self, step: isize) {
        let a = self.active;
        let Some(view) = self.column_view(a) else { return };
        if view.len() == 0 {
            return;
        }
        let pos = self.columns[a].step(&view, step, view.sel_pos);
        let e = view.get(pos);
        let (p, is_dir) = (e.path.clone(), e.is_dir);
        let marked = std::mem::take(&mut self.columns[a].marked);
        self.columns[a].selected = None;
        self.select(a, p, is_dir);
        self.columns[a].marked = marked;
    }

    fn move_selection(&mut self, step: isize) {
        let a = self.active;
        let Some(view) = self.column_view(a) else {
            return;
        };
        if view.len() == 0 {
            return;
        }
        // Nothing selected but a folder still open: move on from that folder.
        let from = view.sel_pos.or_else(|| {
            let open = open_child(&self.columns, a)?;
            (0..view.len()).find(|&k| view.get(k).path == open)
        });
        let pos = self.columns[a].step(&view, step, from);
        let e = view.get(pos);
        self.select(a, e.path.clone(), e.is_dir);
    }

    fn page_rows(&self) -> usize {
        if self.view == ViewMode::Grid || self.at_overview() {
            return (self.grid_rows.saturating_sub(1).max(1)) * self.grid_cols.max(1);
        }
        ((self.columns[self.active].last_view_h / (self.row_h + self.row_gap())) as usize)
            .saturating_sub(1)
            .max(1)
    }

    // ------------------------------------------------------------------
    // Actions

    fn apply(&mut self, action: Action) {
        self.news.did(&action);
        if self.cleanup_gate(&action) || self.usage_gate(&action) {
            return;
        }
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
                    name: trf!("View {}", self.views.len() + 1),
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
                    self.status = Some((trf!("Updated view {}", v.name), false));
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
                self.scroll_columns_when_listed = false;
                let mut paths = self.selection();
                if !paths.contains(&path)
                    || self.columns[self.active].dir.as_path()
                        != path.parent().unwrap_or(Path::new(""))
                {
                    paths = vec![path];
                }
                // The drag stays inside CircleBack while the pointer does, so
                // tabs and folders can spring open under it. At the edge of
                // the window it becomes a native one (see `handle_drops`).
                self.dragging = Some(paths);
                self.spring = None;
            }
            Action::ClearSelection(col) => {
                if col < self.columns.len() {
                    self.active = col;
                    let c = &mut self.columns[col];
                    c.selected = None;
                    c.marked.clear();
                    c.anchor = None;
                    c.gap = None;
                    c.sel_hint = None;
                    if self.view == ViewMode::Columns {
                        close_past_child(&mut self.columns, col);
                    } else {
                        self.columns.truncate(col + 1);
                    }
                }
            }
            Action::ShellMenu => {
                let paths = self.selection();
                if let Some(hwnd) = self.hwnd {
                    if !paths.is_empty() {
                        if let Err(e) = shell::context_menu(hwnd, &paths) {
                            self.status = Some((trf!("Menu failed: {e}"), true));
                        }
                    }
                }
            }
            Action::OpenWith(p) => {
                if let Err(e) = shell::open_with(self.hwnd.unwrap_or(0), &p) {
                    self.status = Some((trf!("Open with failed: {e}"), true));
                }
            }
            Action::OpenInExplorer(p) => {
                if let Err(e) = shell::open_in_explorer(&p) {
                    self.status = Some((trf!("Could not open {}: {e}", system_fm()), true));
                }
            }
            Action::RetryDir(p) => {
                fs::forget_drive_names();
                self.loader.retry(&p);
                self.status = Some((trf!("Trying {} again…", fs::display_name(&p)), false));
            }
            #[cfg(unix)]
            Action::RunFile(p, never_ask) => {
                if never_ask {
                    self.run_without_asking = true;
                }
                self.run_file(&p);
            }
            #[cfg(unix)]
            Action::OpenAsDocument(p) => {
                if let Err(e) = open::that_detached(&p) {
                    self.status = Some((trf!("Could not open {}: {e}", p.display()), true));
                }
            }
            Action::PropertiesOfSelection => {
                let p = self.selected_path().unwrap_or_else(|| self.current_dir());
                self.apply(Action::Properties(p));
            }
            Action::Properties(p) => {
                #[cfg(not(windows))]
                {
                    self.dialog = Some(Dialog::Properties(Box::new(crate::props::Props::load(&p, &self.ctx))));
                }
                #[cfg(windows)]
                if let Err(e) = shell::properties(self.hwnd.unwrap_or(0), &p) {
                    self.status = Some((trf!("Properties failed: {e}"), true));
                }
            }
            Action::OpenTerminal(dir) => {
                let dir = if fs::is_drives(&dir) { home_dir().unwrap_or(dir) } else { dir };
                if let Err(e) = shell::open_terminal(&dir) {
                    self.status = Some((trf!("Could not open a terminal: {e}"), true));
                }
            }
            Action::Compress => {
                let sources = self.work_selection();
                let dir = self.current_dir();
                if sources.is_empty() || fs::is_drives(&dir) {
                    return;
                }
                let base = if sources.len() == 1 {
                    let p = &sources[0];
                    if p.is_dir() {
                        fs::display_name(p)
                    } else {
                        p.file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| fs::display_name(p))
                    }
                } else {
                    tr!("Archive").to_owned()
                };
                let dest = fs::unique_dest(&dir, &format!("{base}.zip"));
                self.ops.submit(Op::Compress { sources, dest });
            }
            Action::Cleanup(drive) => self.cleanup_open(drive),
            Action::DriveMap(at) => self.usage_open(at),
            Action::DiskHealth(drive) => self.health_open(drive),
            Action::Eject(roots) => self.eject(roots),
            Action::OpenBin => self.bin_open(),
            Action::Nearby => self.nearby_open(Vec::new()),
            Action::CloseNearby => self.nearby_close(),
            Action::SendNearby => {
                let dir = self.current_dir();
                let mut sel = if fs::is_drives(&dir) { Vec::new() } else { self.work_selection() };
                // Inside a folder with nothing selected: the folder itself.
                if sel.is_empty() && self.active > 0 && dir.file_name().is_some() {
                    sel = vec![dir];
                }
                self.nearby_open(sel);
            }
            Action::ShowFile(p) => {
                if let Some(dir) = p.parent() {
                    self.new_tab(dir);
                    self.mark_in_new_tab(p);
                }
            }
            Action::ExtractDialog => {
                let sel = self.selection();
                self.extract_dialog(sel);
            }
            Action::Extract { here } => {
                let archives: Vec<PathBuf> = self
                    .selection()
                    .into_iter()
                    .filter(|p| !p.is_dir() && crate::archive::is_archive(p))
                    .collect();
                self.extract(archives, here);
            }
            Action::NewTextFile(dir) => {
                if !fs::is_drives(&dir) {
                    let path = fs::unique_dest(&dir, tr!("New Text Document.txt"));
                    self.ops.submit(Op::NewFile { path });
                }
            }
            Action::FolderColor(c) => {
                for p in self.selection().into_iter().filter(|p| p.is_dir()) {
                    match c {
                        Some(c) => {
                            self.folder_colors.insert(p, c);
                        }
                        None => {
                            self.folder_colors.remove(&p);
                        }
                    }
                }
            }
            Action::CloseTab(k) => self.close_tab(k),
            Action::SwitchTab(k) => self.switch_tab(k),
            Action::Activate { col, path, is_dir, mouse } => {
                self.activate(col, path, is_dir);
                if mouse && is_dir {
                    self.columns[self.active].select_first = false;
                }
            }
            Action::FocusColumn(col) => {
                if col < self.columns.len() {
                    self.active = col;
                }
            }
            Action::Navigate(p) => {
                self.search = None;
                self.navigate(&p, true);
            }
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
            Action::LeftKey => {
                if self.active == 0 {
                    self.focus_sidebar();
                } else {
                    self.go_up();
                }
            }
            Action::FocusSidebar => {
                self.ring = None;
                self.term_focus = false;
                if self.side_focus.is_some() {
                    self.side_focus = None;
                } else {
                    self.ctx.memory_mut(|m| m.stop_text_input());
                    self.focus_sidebar();
                }
            }
            Action::FocusZone(z) => {
                self.term_focus = false;
                let items: Vec<usize> = (0..self.ring_items.len()).filter(|&k| self.ring_items[k].0 == z).collect();
                if items.is_empty() {
                    self.status = Some((tr!("Nothing to reach down there right now").to_owned(), false));
                    return;
                }
                self.side_focus = None;
                self.ctx.memory_mut(|m| m.stop_text_input());
                let from = self.ring_from;
                let start = match z {
                    // Top bar: where it was last, else the path box.
                    Zone::Top => self
                        .ring_last_top
                        .and_then(|p| {
                            items.iter().copied().min_by(|&a, &b| {
                                let da = self.ring_items[a].1.center().distance(p);
                                let db = self.ring_items[b].1.center().distance(p);
                                da.total_cmp(&db)
                            })
                        })
                        .or_else(|| {
                            items
                                .iter()
                                .copied()
                                .find(|&k| matches!(self.ring_items[k].2, Action::EditPath | Action::OmniPath | Action::FocusSearch))
                        })
                        .unwrap_or(items[0]),
                    // Bottom: under the sidebar the Settings button, under
                    // the files the first item of the status bar.
                    Zone::Bottom => {
                        let mut by_x = items.clone();
                        by_x.sort_by(|&a, &b| self.ring_items[a].1.left().total_cmp(&self.ring_items[b].1.left()));
                        match from {
                            Some(Origin::Sidebar(_)) => by_x[0],
                            _ => by_x
                                .iter()
                                .copied()
                                .find(|&k| !matches!(self.ring_items[k].2, Action::OpenSettings))
                                .unwrap_or(by_x[0]),
                        }
                    }
                };
                self.ring = Some((z, start));
            }
            Action::AltMove(d) => self.alt_move(d),
            Action::ToggleTerminal => {
                if self.show_term && self.term_focus {
                    self.show_term = false;
                    self.term_focus = false;
                } else {
                    self.show_term = true;
                    self.term_focus = true;
                    self.ring = None;
                    self.side_focus = None;
                    self.ctx.memory_mut(|m| m.stop_text_input());
                }
            }
            Action::FocusTerminal => {
                self.show_term = true;
                self.term_focus = true;
                self.ring = None;
                self.side_focus = None;
            }
            Action::SortPicker => {
                if let Some(s) = self.search.as_mut() {
                    // The results have an order of their own.
                    s.open_sort = true;
                } else if self.sort_picker.is_some() {
                    self.sort_picker = None;
                } else {
                    self.open_sort_picker();
                }
            }
            Action::SetSortGlobal(g) => {
                self.sort_global = g;
                if g {
                    // Start from the order of the folder in front.
                    let d = self.current_dir();
                    self.sort = self.sort_for(&d);
                    self.folder_sorts.clear();
                }
                self.status = Some((
                    if g { tr!("Sorting now applies to all folders").to_owned() } else { tr!("Sorting now applies to the folder in front only").to_owned() },
                    false,
                ));
            }
            Action::ToggleInfo => {
                if !self.show_preview {
                    self.show_preview = true;
                    self.info_mode = true;
                } else {
                    self.info_mode = !self.info_mode;
                }
            }
            Action::ShowRecent => {
                // Recent files and folders, newest first, grouped by day.
                let mut seen = HashSet::new();
                let entries: Vec<Entry> = self
                    .recent_files
                    .iter()
                    .chain(self.recent_dirs.iter())
                    .filter(|p| seen.insert((*p).clone()))
                    .filter_map(|p| fs::entry_of(p))
                    .collect();
                self.show_list(tr!("Recent"), entries, crate::search::Grouping::Date, crate::search::ResultSort::Best);
            }
            Action::ShowStarred => {
                let mut v: Vec<PathBuf> = self.starred.iter().cloned().collect();
                v.sort();
                let entries: Vec<Entry> = v.iter().filter_map(|p| fs::entry_of(p)).collect();
                self.show_list(tr!("Starred"), entries, crate::search::Grouping::Kind, crate::search::ResultSort::Name);
            }
            Action::ToggleStar => {
                let sel = self.selection();
                if sel.is_empty() {
                    return;
                }
                let star = sel.iter().any(|p| !self.starred.contains(p));
                for p in &sel {
                    if star {
                        self.starred.insert(p.clone());
                    } else {
                        self.starred.remove(p);
                    }
                }
                let what = if sel.len() == 1 { fs::display_name(&sel[0]) } else { crate::i18n::items(sel.len()) };
                self.status = Some((if star { trf!("Starred {what}") } else { trf!("Removed the star from {what}") }, false));
            }
            Action::FocusFiles => {
                self.term_focus = false;
                self.ring = None;
                self.ring_from = None;
                self.side_focus = None;
                self.ctx.memory_mut(|m| m.stop_text_input());
            }
            Action::OpenMore => self.open_more = true,
            Action::OpenPalette(q) => {
                self.palette = Some(CmdPalette {
                    query: q,
                    sel: 0,
                    focus: true,
                    scroll: false,
                });
            }
            Action::CheckUpdates => {
                self.updater.check(true);
                self.settings = Some(Settings { page: SettingsPage::General, ..Settings::default() });
            }
            Action::UpdateNow => {
                self.updater.update_now();
                if self.updater.wants_restart() {
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Action::OpenGuide => {
                if let Err(e) = crate::guide::open() {
                    self.status = Some((trf!("Could not open the guide: {e}"), true));
                }
            }
            Action::SetFilter(f) => {
                self.global_search = false;
                self.search = None;
                let a = self.active;
                let c = &mut self.columns[a];
                c.filter = f;
                c.marked.clear();
                c.selected = None;
                c.select_first = true;
                c.scroll_to_sel = true;
                self.columns.truncate(a + 1);
            }
            Action::Refresh => {
                self.loader.refresh_all();
                self.counts.clear();
                self.drives.expire();
                if let Some(c) = self.compare.as_mut() {
                    c.touch();
                }
                self.status = Some((tr!("Refreshed").to_owned(), false));
            }
            Action::ColumnWidth(d) if self.search.is_some() => {
                let w = self.search.as_ref().map_or(0.0, |s| s.last_view_w);
                self.result_cols.widen_name(d, w);
            }
            Action::ColumnWidth(d) => {
                if self.view != ViewMode::Columns {
                    self.status = Some((tr!("Column width: in Details, drag the edges of the column titles").to_owned(), false));
                    return;
                }
                let a = self.active;
                let w = (self.col_width(a) + d).clamp(MIN_COL_W, MAX_COL_W).round();
                self.set_col_w(a, Some(w));
                self.scroll_columns_to_active = true;
                self.status = Some((trf!("Column width {w:.0} px · Ctrl+Shift+Left/Right · Ctrl+Shift+W fits the content"), false));
            }
            Action::FitColumns(all) => {
                if self.view != ViewMode::Columns {
                    self.status = Some((tr!("Fit to content works in Columns view").to_owned(), false));
                    return;
                }
                let ctx = self.ctx.clone();
                let cols: Vec<usize> = if all { (0..self.columns.len()).collect() } else { vec![self.active] };
                for i in cols {
                    if let Some(w) = self.fit_col_w(&ctx, i, true) {
                        self.set_col_w(i, Some(w));
                    }
                }
                self.scroll_columns_to_active = true;
                self.status = Some((
                    if all { tr!("All columns fit to their content") } else { tr!("Column fits its content") }.to_owned(),
                    false,
                ));
            }
            Action::ResetColumnWidths => {
                self.miller_w = 0.0;
                self.col_w.clear();
                self.field_w.clear();
                self.result_cols = ResultCols::default();
                self.status = Some((tr!("Column widths back to automatic").to_owned(), false));
            }
            Action::ThumbSize(f) => {
                if self.view == ViewMode::Grid {
                    self.thumb_size = (self.thumb_size * f).clamp(MIN_THUMB, MAX_THUMB).round();
                } else {
                    // Lists: rows grow in steps, from plain to big pictures.
                    let next = if f > 1.0 { (self.row_h * 1.35).max(ROW_H + 10.0) } else { self.row_h / 1.35 };
                    self.row_h = if next < ROW_H + 6.0 { ROW_H } else { next.clamp(ROW_H, MAX_ROW_H).round() };
                }
                for c in &mut self.columns {
                    c.scroll_to_sel = true;
                }
            }
            Action::ToggleListThumbs => self.list_thumbs = !self.list_thumbs,
            Action::SetView(v) => {
                self.view = v;
                self.columns[self.active].overview = false;
                self.scroll_columns_to_active = true;
                for c in &mut self.columns {
                    c.scroll_to_sel = true;
                }
            }
            Action::ToggleHidden => self.show_hidden = !self.show_hidden,
            Action::SortIn(..) | Action::SortThen(..) | Action::SortDrop(..) => {
                let (dir, new) = match action {
                    Action::SortIn(dir, k) => {
                        let s = self.sort_for(&dir).with_primary(k);
                        (dir, s)
                    }
                    Action::SortThen(dir, k) => {
                        let s = self.sort_for(&dir).with_then(k);
                        (dir, s)
                    }
                    Action::SortDrop(dir, k) => {
                        let s = self.sort_for(&dir).without(k);
                        (dir, s)
                    }
                    _ => unreachable!(),
                };
                self.store_sort(dir, new);
            }
            Action::SetSort(dir, new) => self.store_sort(dir, new),
            Action::ToggleFoldersFirst(dir) => {
                let mut s = self.sort_for(&dir);
                s.mix_folders = !s.mix_folders;
                self.apply(Action::SetSort(dir, s));
            }
            Action::SortAll(dir) => {
                self.sort = self.sort_for(&dir);
                self.folder_sorts.clear();
                self.status = Some((tr!("Sort order applied to all folders").to_owned(), false));
            }
            Action::Copy | Action::Cut => {
                let cut = matches!(action, Action::Cut);
                let paths = self.work_selection();
                if paths.is_empty() || self.at_drives() {
                    return;
                }
                let what = if paths.len() == 1 {
                    fs::display_name(&paths[0])
                } else {
                    crate::i18n::items(paths.len())
                };
                let mut warn = None;
                if clipboard::SYSTEM {
                    // Keep the in-app clipboard even if Windows refuses, so
                    // pasting inside CircleBack still works.
                    if let Err(e) = clipboard::write(&paths, cut, self.hwnd) {
                        warn = Some(e);
                    }
                } else {
                    // No system file clipboard here: put the paths on the text
                    // clipboard so they can at least be pasted elsewhere.
                    let text: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                    self.copy_text = Some(text.join("\n"));
                }
                self.clipboard = Some((paths, cut));
                self.clip_seq = clipboard::seq();
                self.status = Some(match warn {
                    None => (if cut { trf!("Cut {what}") } else { trf!("Copied {what}") }, false),
                    Some(e) => (
                        if cut {
                            trf!("Cut {what} (only inside CircleBack: Windows clipboard {e})")
                        } else {
                            trf!("Copied {what} (only inside CircleBack: Windows clipboard {e})")
                        },
                        true,
                    ),
                });
            }
            Action::Paste(dir) => {
                if fs::is_drives(&dir) {
                    return;
                }
                // Files copied in Explorer since our last Copy/Cut win;
                // otherwise use what was copied here.
                let ours_newest = self.clipboard.is_some() && clipboard::seq() == self.clip_seq;
                let clip = if ours_newest {
                    self.clipboard.clone()
                } else {
                    clipboard::read().map(|c| (c.paths, c.cut)).or_else(|| self.clipboard.clone())
                };
                if clip.is_none() {
                    self.status = Some((tr!("Nothing to paste: copy or cut files first (Ctrl+C / Ctrl+X)").to_owned(), false));
                }
                if let Some((paths, cut)) = clip {
                    let what = if paths.len() == 1 { fs::display_name(&paths[0]) } else { crate::i18n::items(paths.len()) };
                    let to = fs::display_name(&dir);
                    self.status =
                        Some((if cut { trf!("Moving {what} to {to}") } else { trf!("Pasting {what} to {to}") }, false));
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
            Action::Rename if self.selection().len() > 1 => {
                let paths = self.work_selection();
                if self.at_drives() {
                    return;
                }
                let modified: HashMap<PathBuf, Option<std::time::SystemTime>> = if let Some(s) = &self.search {
                    s.selection().into_iter().map(|e| (e.path.clone(), e.modified)).collect()
                } else {
                    let Some(view) = self.column_view(self.active) else { return };
                    (0..view.len()).map(|k| view.get(k)).map(|e| (e.path.clone(), e.modified)).collect()
                };
                let items = paths
                    .into_iter()
                    .map(|p| crate::renames::Item { name: fs::display_name(&p), modified: modified.get(&p).copied().flatten(), path: p })
                    .collect();
                self.news.found(Spot::Rename);
                self.dialog = Some(Dialog::BatchRename {
                    names: crate::renames::Reader::new(&self.ctx, items),
                    spec: crate::batch::Spec::default(),
                    focus: true,
                });
            }
            Action::Rename => {
                if let Some(p) = self.selected_path() {
                    if p.parent().is_some() && !self.at_drives() {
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
                let paths = self.work_selection();
                if paths.is_empty() || self.at_drives() {
                    return;
                }
                // Windows can't delete the folder CircleBack itself runs from.
                if let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
                    if let Some(p) = paths.iter().find(|p| exe_dir.starts_with(p)) {
                        self.status = Some((
                            trf!(
                                "{} holds CircleBack.exe, which is running: close CircleBack first, then delete it from File Explorer{}",
                                fs::display_name(p),
                                if cfg!(windows) { tr!(" (or use Settings → General → Install, then delete the download)") } else { "" }
                            ),
                            true,
                        ));
                        return;
                    }
                }
                if permanent {
                    self.dialog = Some(Dialog::ConfirmDelete { paths, no_trash: false });
                } else {
                    self.deselect_deleted(&paths);
                    self.ops.submit(Op::Trash { paths });
                }
            }
            Action::NewFolder(dir) => {
                if !fs::is_drives(&dir) {
                    self.dialog = Some(Dialog::NewFolder {
                        dir,
                        name: tr!("New folder").to_owned(),
                        focus: true,
                    });
                }
            }
            Action::CopyPath(p) => self.copy_text = Some(p.display().to_string()),
            Action::EditPath => {
                self.path_edit = Some(self.shown_path());
                self.path_edit_focus = true;
                self.path_omni = false;
            }
            Action::OmniPath => {
                self.path_edit = Some(self.shown_path());
                self.path_edit_focus = true;
                self.path_omni = true;
                self.path_select_hold = 3;
            }
            Action::TogglePreview => self.show_preview = !self.show_preview,
            Action::ToggleSplit => {
                if self.split {
                    self.focus_pane(0);
                    self.split = false;
                    self.other = None;
                } else {
                    let dir = self.current_dir();
                    self.open_split(&dir);
                }
            }
            Action::OpenSplit => {
                if !self.split {
                    self.apply(Action::ToggleSplit);
                }
            }
            Action::Compare => self.compare_toggle(),
            Action::CompareAgain => self.compare_start(),
            Action::CompareStop => self.compare_stop(),
            Action::CompareOnly => self.compare_only(),
            Action::CompareCopy { from, what, within } => self.compare_copy(from, what, within),
            Action::FocusPane(k) => self.focus_pane(k),
            Action::CopyToOther { mv } => {
                let Some(dest) = self
                    .other
                    .as_ref()
                    .and_then(|o| o.columns.get(o.active))
                    .map(|c| c.dir.clone())
                else {
                    return;
                };
                let paths = self.work_selection();
                if self.search.is_none() && dest == self.current_dir() {
                    self.status = Some((tr!("Both panes show the same folder").to_owned(), true));
                    return;
                }
                if paths.is_empty()
                    || self.at_drives()
                    || fs::is_drives(&dest)
                {
                    return;
                }
                let what = if paths.len() == 1 { fs::display_name(&paths[0]) } else { crate::i18n::items(paths.len()) };
                let to = fs::display_name(&dest);
                self.status = Some((if mv { trf!("Moving {what} to {to}") } else { trf!("Copying {what} to {to}") }, false));
                self.ops.submit(if mv {
                    Op::Move {
                        sources: paths,
                        dest_dir: dest,
                    }
                } else {
                    Op::Copy {
                        sources: paths,
                        dest_dir: dest,
                    }
                });
            }
            Action::SetTheme(t) => {
                self.looks[self.look.index()].mode = t;
                self.restyle();
            }
            Action::SetAccent(k) => {
                self.looks[self.look.index()].accent = k;
                self.restyle();
            }
            Action::SetLook(l) => {
                self.look = l;
                self.restyle();
            }
            Action::Pin(p) => {
                if !self.pins.contains(&p) {
                    self.pins.push(p);
                }
            }
            Action::Unpin(p) => self.pins.retain(|x| *x != p),
            Action::ToggleTitlebar => self.custom_titlebar = !self.custom_titlebar,
            Action::ToggleSearchTab => self.search_new_tab = !self.search_new_tab,
            Action::ToggleSection(name) => {
                if !self.collapsed.remove(name) {
                    self.collapsed.insert(name.to_owned());
                }
            }
            Action::FocusSearch => {
                self.global_search = false;
                self.focus_search = true;
            }
            Action::Undo => {
                if !self.undo_last(false) {
                    self.status = Some((tr!("Nothing to undo").to_owned(), false));
                }
            },
            Action::SortByRules => self.sort_by_rules(),
            Action::UndoAutoSort => self.undo_auto_sort(),
            Action::MarkCursor { advance } if self.search.is_some() => {
                // Right after a delete the cursor is on nothing.
                if let Some((s, k)) = self.search.as_mut().and_then(|s| s.cursor().map(|k| (s, k))) {
                    s.toggle_mark(k);
                    if advance {
                        s.step_cursor(1);
                    }
                }
            }
            Action::MarkCursor { advance } => {
                let a = self.active;
                if let Some(p) = self.columns[a].selected.clone() {
                    let c = &mut self.columns[a];
                    if c.marked.is_empty() && !self.selection_mode {
                        // Start a selection with the cursor item.
                        c.marked.insert(p.clone());
                    } else if !c.marked.remove(&p) {
                        c.marked.insert(p);
                    }
                    if advance {
                        self.move_cursor(1);
                    }
                }
            }
            Action::ToggleSelectionMode => {
                self.selection_mode = !self.selection_mode;
                self.status = Some((
                    if self.selection_mode {
                        tr!("Selection mode: arrows move, Space selects, Esc ends").to_owned()
                    } else {
                        tr!("Selection mode off").to_owned()
                    },
                    false,
                ));
            }
            Action::SelectPatternDialog => {
                self.dialog = Some(Dialog::SelectPattern {
                    pattern: String::new(),
                    add: false,
                    focus: true,
                });
            }
            Action::SelectPattern { pattern, add } => {
                if let Some(s) = self.search.as_mut() {
                    let n = s.select_where(add, |e| crate::batch::glob_match(&pattern, &e.name));
                    self.status = Some((trf!("{n} item(s) match {pattern}"), false));
                    return;
                }
                let a = self.active;
                let Some(view) = self.column_view(a) else { return };
                let hits: Vec<PathBuf> = (0..view.len())
                    .map(|k| view.get(k))
                    .filter(|e| crate::batch::glob_match(&pattern, &e.name))
                    .map(|e| e.path.clone())
                    .collect();
                let c = &mut self.columns[a];
                if !add {
                    c.marked.clear();
                }
                let n = hits.len();
                if let Some(first) = hits.first() {
                    c.selected = Some(first.clone());
                }
                c.marked.extend(hits);
                self.columns.truncate(a + 1);
                self.status = Some((trf!("{n} item(s) match {pattern}"), false));
            }
            Action::InvertSelection => {
                if let Some(s) = self.search.as_mut() {
                    s.invert_selection();
                    return;
                }
                let a = self.active;
                let Some(view) = self.column_view(a) else { return };
                let all: Vec<PathBuf> = (0..view.len()).map(|k| view.get(k).path.clone()).collect();
                let c = &mut self.columns[a];
                if c.marked.is_empty() {
                    if let Some(s) = c.selected.clone() {
                        c.marked.insert(s);
                    }
                }
                let new: HashSet<PathBuf> = all.into_iter().filter(|p| !c.marked.contains(p)).collect();
                c.marked = new;
                self.columns.truncate(a + 1);
            }
            Action::PauseOp(id, p) => self.ops.set_paused(id, p),
            Action::CancelOp(id) => self.ops.cancel(id),
            Action::CancelAllOps => {
                self.ops.cancel_all();
                self.cleanup_stop_checks();
            }
            Action::CleanupStop(id) => self.cleanup_stop_work(id),
            Action::DriveMapStop => self.usage_stop(),
            Action::AnswerConflict(id, c, all) => {
                self.conflict_later.retain(|l| l.0 != id);
                self.ops.answer(id, c, all);
            }
            Action::ShowConflict => self.conflict_later.clear(),
            Action::GlobalSearch => {
                self.global_bar = Some(GlobalBar {
                    query: String::new(),
                    focus: true,
                    search: None,
                    changed: None,
                });
            }
            Action::OpenSettings => {
                self.settings = Some(Settings::default());
            }
            Action::WhatsNew => {
                self.settings = None;
                self.news.open();
            }
            Action::CloseSettings => self.settings = None,
            Action::OpenSettingsAt(page) => {
                self.settings = Some(Settings { page, ..Settings::default() });
            }
            Action::QuickLook => {
                if self.quick_look.is_some() {
                    self.quick_look = None;
                } else if let Some(e) = self.focused_entry() {
                    self.quick_look = Some(QuickLook::new(&self.ctx, &e));
                }
            }
            Action::CopySelectedPaths => {
                let paths = self.selection();
                if !paths.is_empty() {
                    let text: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                    self.copy_text = Some(text.join("\n"));
                    self.status = Some((
                        if paths.len() == 1 { tr!("Path copied").to_owned() } else { trf!("{} paths copied", paths.len()) },
                        false,
                    ));
                }
            }
            Action::ClearFilter => {
                self.global_search = false;
                let a = self.active;
                self.columns[a].filter.clear();
                self.columns[a].scroll_to_sel = true;
            }
            Action::StartSearch => {
                let a = self.active;
                let q = self.columns[a].filter.trim().to_owned();
                self.search_restart = None;
                if let Some(s) = self.search.as_mut().filter(|s| s.title.is_some()) {
                    // Recent and Starred are lists to look through, not a place to search.
                    s.narrow(&q);
                    return;
                }
                if q.is_empty() {
                    self.search = None;
                    return;
                }
                let global = self.global_search || self.search.as_ref().is_some_and(|s| s.is_global());
                let root = self.columns[a].dir.clone();
                // A new search gets a tab of its own; refining keeps the tab.
                let own_tab = match &self.search {
                    Some(s) => s.own_tab,
                    None if self.search_new_tab => {
                        self.columns[a].filter.clear();
                        self.new_tab(&root);
                        let a = self.active;
                        self.columns[a].filter = q.clone();
                        true
                    }
                    None => false,
                };
                let mut s = if global || fs::is_root(&root) {
                    Search::start_global(&self.ctx, home_dir(), q, self.show_hidden)
                } else {
                    Search::start(&self.ctx, root, q, self.show_hidden)
                };
                s.own_tab = own_tab;
                if let Some(old) = &self.search {
                    s.set_order(old.sort.clone(), old.group);
                }
                self.search = Some(s);
            }
            Action::CloseSearch => {
                // A search tab closes with its search.
                if self.search.as_ref().is_some_and(|s| s.own_tab) && self.tabs.len() > 1 {
                    let k = self.tab;
                    self.search = None;
                    self.close_tab(k);
                    if k > 0 {
                        self.switch_tab(k - 1);
                    }
                    return;
                }
                self.global_search = false;
                self.search = None;
                self.search_restart = None;
                let a = self.active;
                self.columns[a].filter.clear();
                self.columns[a].scroll_to_sel = true;
            }
            Action::RevealResult(k) => {
                let Some(e) = self.search.as_ref().and_then(|s| s.entry_at(k)).cloned() else {
                    return;
                };
                if let Some(par) = e.path.parent() {
                    self.new_tab_beside_search(par, Some(e.path.clone()));
                }
            }
            Action::OpenResult(k) => {
                if let Some(e) = self.search.as_ref().and_then(|s| s.entry_at(k)).cloned() {
                    if e.is_dir {
                        self.new_tab_beside_search(&e.path, None);
                    } else {
                        self.remember_opened(&e.path);
                        self.open_file(&e.path);
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Split view

    fn open_split(&mut self, dir: &Path) {
        let columns = chain_columns(dir);
        self.other = Some(TabState {
            active: columns.len() - 1,
            columns,
            back: Vec::new(),
            forward: Vec::new(),
            scroll: true,
            search: None,
            cleanup: false,
            map: false,
        });
        self.split = true;
        self.pane = 0;
        // The panes are narrower now: bring the open folder back into view.
        self.scroll_columns_to_active = true;
    }

    /// Exchange the navigation of the focused pane with the other pane.
    fn swap_other(&mut self) {
        if let Some(o) = self.other.as_mut() {
            std::mem::swap(&mut self.columns, &mut o.columns);
            std::mem::swap(&mut self.active, &mut o.active);
            std::mem::swap(&mut self.back, &mut o.back);
            std::mem::swap(&mut self.forward, &mut o.forward);
            std::mem::swap(&mut self.scroll_columns_to_active, &mut o.scroll);
        }
    }

    fn focus_pane(&mut self, k: usize) {
        if !self.split || k == self.pane || self.other.is_none() {
            return;
        }
        self.search = None;
        self.swap_other();
        self.pane = k;
        self.path_edit = None;
        self.pending_select = None;
        self.scroll_columns_to_active = true;
    }

    /// The folder shown in the left (0) or right (1) pane.
    fn pane_dir(&self, k: usize) -> Option<PathBuf> {
        if k == self.pane {
            Some(self.current_dir())
        } else {
            self.other
                .as_ref()
                .and_then(|o| o.columns.get(o.active))
                .map(|c| c.dir.clone())
        }
    }

    /// Items are being deleted: nothing is selected any more, so that a second
    /// Delete can't take an item nobody picked. The arrow keys go on from where
    /// the deleted items were.
    fn deselect_deleted(&mut self, deleted: &[PathBuf]) {
        let set: HashSet<&Path> = deleted.iter().map(PathBuf::as_path).collect();
        let gone = |p: &Path| p.ancestors().any(|a| set.contains(a));
        if let Some(s) = self.search.as_mut() {
            s.deselect_deleted(gone);
            return;
        }
        let a = self.active;
        let c = &self.columns[a];
        // Whoever went on to select something else keeps that.
        if !c.selected.iter().chain(&c.marked).any(|p| gone(p)) {
            return;
        }
        let gap = self
            .column_view(a)
            .and_then(|v| Gap::around((0..v.len()).map(|k| v.get(k).path.as_path()), gone));
        let c = &mut self.columns[a];
        c.selected = None;
        c.marked.clear();
        c.anchor = None;
        c.sel_hint = None;
        c.gap = gap;
        self.columns.truncate(a + 1);
        self.scroll_columns_to_active = true;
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
        self.status = Some((trf!("View: {}", v.name), false));
    }

    // ------------------------------------------------------------------
    // Tabs

    /// Show what other programs asked to open, each in a new tab.
    fn open_requests(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(true)))) {
            crate::single::focused();
        }
        // A dialog in use (a rename, another archive) is finished first.
        while self.dialog.is_none() {
            let Some(r) = crate::single::next() else { return };
            self.open_request(r);
        }
        if crate::single::any_waiting() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    fn open_request(&mut self, r: crate::single::Open) {
        let dir = match (&r.dir, &r.search) {
            (Some(d), _) => d.clone(),
            (None, Some(_)) => home_dir().unwrap_or_else(fs::root),
            (None, None) => return,
        };
        // Nothing may cover the new tab.
        self.settings = None;
        self.quick_look = None;
        self.palette = None;
        self.global_bar = None;
        self.sort_picker = None;
        self.path_edit = None;
        self.side_focus = None;
        self.ring = None;
        self.term_focus = false;
        self.new_tab(&dir);
        if let Some(p) = r.select {
            self.mark_in_new_tab(p.clone());
            if r.extract {
                self.extract_dialog(vec![p]);
            }
        }
        if let Some(q) = r.search {
            let search = Search::start_global(&self.ctx, home_dir(), q.clone(), self.show_hidden);
            self.global_bar = Some(GlobalBar {
                query: q,
                focus: true,
                search: Some(search),
                changed: None,
            });
        }
    }

    /// Select an item in the tab just opened on its folder. Marked right away,
    /// so that it stays with its tab when several come together; scrolled to
    /// once the folder is read.
    fn mark_in_new_tab(&mut self, p: PathBuf) {
        let a = self.active;
        self.columns[a].select_first = false;
        self.select(a, p.clone(), false);
        self.pending_select = Some(p);
    }

    fn stash(&mut self) -> TabState {
        TabState {
            columns: std::mem::take(&mut self.columns),
            active: self.active,
            back: std::mem::take(&mut self.back),
            forward: std::mem::take(&mut self.forward),
            scroll: true,
            search: self.search.take(),
            cleanup: std::mem::take(&mut self.cleanup.open),
            map: std::mem::take(&mut self.usage.open),
        }
    }

    fn load(&mut self, t: TabState) {
        self.columns = t.columns;
        self.active = t.active.min(self.columns.len().saturating_sub(1));
        self.back = t.back;
        self.forward = t.forward;
        self.search = t.search;
        self.cleanup.open = t.cleanup;
        self.cleanup.over = None;
        self.usage.open = t.map;
        self.usage.over = None;
        self.global_search = false;
        self.search_restart = None;
        self.path_edit = None;
        self.pending_select = None;
        self.scroll_columns_to_active = true;
        if let Some(c) = self.columns.get_mut(self.active) {
            c.scroll_to_sel = true;
        }
    }

    fn switch_tab(&mut self, k: usize) {
        self.focus_pane(0);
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
        self.focus_pane(0);
        let cur = self.stash();
        self.tabs[self.tab] = cur;
        self.tab += 1;
        self.tabs.insert(self.tab, TabState::default());
        self.set_chain(dir);
    }

    /// Go to a search result in a new tab: the search stays in its own.
    fn new_tab_beside_search(&mut self, dir: &Path, select: Option<PathBuf>) {
        // New tabs open in the left pane, and leaving the right pane drops its
        // search: that one gets a tab first.
        if self.pane != 0
            && let Some(mut s) = self.search.take()
        {
            let from = self.current_dir();
            let filter = std::mem::take(&mut self.columns[self.active].filter);
            self.new_tab(&from);
            let a = self.active;
            self.columns[a].filter = filter;
            s.own_tab = true;
            self.search = Some(s);
        }
        self.new_tab(dir);
        self.pending_select = select;
    }

    /// The results of Search everywhere go on in a tab.
    fn global_to_tab(&mut self, mut s: Search) {
        let dir = self.current_dir();
        if self.search_new_tab || self.search.is_some() {
            self.new_tab(&dir);
            s.own_tab = true;
        }
        let a = self.active;
        self.columns[a].filter = s.query.clone();
        // The list in the tab starts at the top: scroll to the cursor.
        s.last_offset = 0.0;
        s.scroll_to_sel = true;
        self.search = Some(s);
    }

    fn close_tab(&mut self, k: usize) {
        self.focus_pane(0);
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
        self.focus_pane(0);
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
            // With the right pane focused, the tab's own folder is the left pane.
            self.pane_dir(0).unwrap_or_else(|| self.current_dir())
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

    /// Browser-style tabs. With the custom title bar it is also the window's
    /// caption: drag to move, double-click to maximize, and the window buttons.
    fn tab_strip(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let full = ui.max_rect();
        let painter = ui.painter().clone();
        if !pal.glass() {
            painter.rect_filled(full, 0.0, pal.tabbar);
        }
        let cy = full.center().y;

        let caption_w = if self.custom_titlebar { 46.0 * 3.0 } else { 0.0 };
        let left_buttons = self.custom_titlebar && self.buttons_left;
        // With the buttons on the left, everything else moves right of them.
        let (lead, trail) = if left_buttons { (caption_w, 0.0) } else { (0.0, caption_w) };
        let mut x = full.left() + lead + 8.0;

        // The strip moves the window, the tabs on it included, so there is
        // always something to grab. Double-click on an empty part maximizes.
        let ctx = ui.ctx().clone();
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let grip = Rect::from_min_max(egui::pos2(full.left() + lead, full.top()), egui::pos2(full.right() - trail, full.bottom()));
        if self.moves_window(ui, grip).is_some_and(|d| d.double_clicked()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }

        let n = self.tabs.len();
        let avail = full.right() - trail - 48.0 - x;
        // Many tabs get narrow, so they never run under the window buttons.
        let tab_w = (avail / n as f32).clamp(4.0, 210.0);
        let top = full.top() + 6.0;
        for k in 0..n {
            let mut r = Rect::from_min_max(egui::pos2(x, top), egui::pos2(x + tab_w - 2.0, full.bottom()));
            if pal.glass() {
                r = r.translate(vec2(0.0, -1.0));
            }
            let resp = ui.interact(r, ui.scope_id().with(("tab", k)), Sense::click());
            let current = k == self.tab;
            self.spring_zones.push((r, Spring::Tab(k)));
            let springing = matches!(&self.spring, Some((Spring::Tab(t), _, false)) if *t == k);
            let radius = egui::CornerRadius {
                nw: 8,
                ne: 8,
                sw: 0,
                se: 0,
            };
            if current && pal.glass() {
                let body = r.shrink2(vec2(1.0, 1.0));
                painter.add(pal.glass_shape(body, body.height() / 2.0));
            } else if current {
                painter.rect_filled(r, radius, pal.chrome);
                painter.rect_filled(
                    Rect::from_min_size(r.min + vec2(6.0, 0.0), vec2(r.width() - 12.0, 2.0)),
                    1.0,
                    pal.accent,
                );
            } else if resp.hovered() || springing {
                painter.rect_filled(r.shrink2(vec2(0.0, 2.0)), pal.pill(6.0, r.height() - 4.0), pal.hover);
            }
            if springing {
                painter.rect_stroke(r.shrink2(vec2(0.0, 2.0)), 6.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
            }
            let dir = self.tab_dir(k);
            // Too narrow for a name: only the icon, in the middle.
            let icon_x = (r.width() / 2.0).min(18.0);
            let icon = Rect::from_center_size(r.left_center() + vec2(icon_x, 0.0), Vec2::splat(15.0f32.min(r.width())));
            let cleaning = if k == self.tab { self.cleanup.open } else { self.tabs[k].cleanup };
            let mapping = if k == self.tab { self.usage.open } else { self.tabs[k].map };
            let searching = if k == self.tab { self.search.as_ref() } else { self.tabs[k].search.as_ref() };
            let search_label = searching.map(|s| s.title.clone().unwrap_or_else(|| format!("“{}”", s.query)));
            if cleaning {
                paint_glyph(&painter, icon, Glyph::Broom, pal.accent);
            } else if mapping {
                paint_glyph(&painter, icon, Glyph::Map, pal.accent);
            } else if search_label.is_some() {
                paint_glyph(&painter, icon, Glyph::Search, pal.accent);
            } else if fs::is_drives(&dir) {
                paint_glyph(&painter, icon, Glyph::Drive, pal.accent);
            } else {
                let (fc, fe) = self.folder_look(&dir);
                theme::paint_folder(&painter, icon, fc, fe, false);
            }
            let show_close = n > 1 && tab_w >= 64.0 && (current || resp.hovered());
            let text_right = r.right() - if show_close { 28.0 } else { 10.0 };
            painter
                .with_clip_rect(Rect::from_min_max(r.min, egui::pos2(text_right, r.bottom())))
                .text(
                    r.left_center() + vec2(32.0, 0.0),
                    Align2::LEFT_CENTER,
                    match &search_label {
                        _ if cleaning => tr!("Clean up").to_owned(),
                        _ if mapping => tr!("Drive map").to_owned(),
                        Some(q) => q.clone(),
                        None => fs::display_name(&dir),
                    },
                    FontId::proportional(theme::TEXT_M),
                    if current { pal.text } else { pal.muted },
                );
            let mut closing = false;
            if show_close {
                let cr = Rect::from_center_size(r.right_center() - vec2(15.0, 0.0), vec2(18.0, 18.0));
                let c = ui.interact(cr, ui.scope_id().with(("tab_close", k)), Sense::click());
                if c.hovered() {
                    painter.rect_filled(cr, 4.0, pal.hover);
                }
                paint_glyph(&painter, cr.shrink(4.0), Glyph::Close, if c.hovered() { pal.text } else { pal.muted });
                if c.on_hover_text(trf!("Close tab ({})", self.keymap.label(keymap::Command::CloseTab))).clicked() {
                    closing = true;
                }
            }
            let resp = resp.on_hover_text(dir.display().to_string());
            self.ring_reg(Zone::Top, r.shrink2(vec2(0.0, 3.0)), Action::SwitchTab(k));
            if closing || resp.middle_clicked() {
                self.actions.push(Action::CloseTab(k));
            } else if resp.clicked() {
                self.actions.push(Action::SwitchTab(k));
            }
            x += tab_w;
        }
        let pr = Rect::from_center_size(egui::pos2(x + 18.0, cy + 2.0), vec2(28.0, 26.0));
        let plus = ui.interact(pr, ui.scope_id().with("new_tab"), Sense::click());
        self.ring_reg(Zone::Top, pr, Action::NewTab(self.current_dir()));
        if plus.hovered() {
            painter.rect_filled(pr, pal.pill(6.0, pr.height()), pal.hover);
        }
        paint_glyph(&painter, pr.shrink(7.0), Glyph::Plus, pal.muted);
        if plus.on_hover_text(trf!("New tab ({})", self.keymap.label(keymap::Command::NewTab))).clicked() {
            self.actions.push(Action::NewTab(self.current_dir()));
        }

        if !self.custom_titlebar {
            return;
        }
        let mut buttons = vec![
            (Glyph::Minimize, tr!("Minimize")),
            (
                if maximized {
                    Glyph::Restore
                } else {
                    Glyph::Maximize
                },
                if maximized { tr!("Restore") } else { tr!("Maximize") },
            ),
            (Glyph::Close, tr!("Close")),
        ];
        // On the left, close comes first (the outer corner), as on GNOME and macOS.
        let start = if left_buttons {
            buttons.reverse();
            buttons.swap(1, 2);
            full.left()
        } else {
            full.right() - caption_w
        };
        for (k, (g, tip)) in buttons.into_iter().enumerate() {
            let r = Rect::from_min_size(
                egui::pos2(start + 46.0 * k as f32, full.top()),
                vec2(46.0, full.height()),
            );
            let b = ui.interact(r, ui.scope_id().with(("caption", k)), Sense::click());
            let close = g == Glyph::Close;
            let mut col = pal.text;
            if b.hovered() {
                if close {
                    painter.rect_filled(r, 0.0, Color32::from_rgb(0xc4, 0x2b, 0x1c));
                    col = Color32::WHITE;
                } else {
                    painter.rect_filled(r, 0.0, pal.hover);
                }
            }
            paint_glyph(
                &painter,
                Rect::from_center_size(r.center(), vec2(11.0, 11.0)),
                g,
                col,
            );
            if b.on_hover_text(tip).clicked() {
                ctx.send_viewport_cmd(match g {
                    Glyph::Minimize => egui::ViewportCommand::Minimized(true),
                    Glyph::Close => egui::ViewportCommand::Close,
                    _ => egui::ViewportCommand::Maximized(!maximized),
                });
            }
        }
    }

    /// Makes a bar of the window something to grab the window by, when the
    /// system frame is off. Call it before adding the bar's widgets: they stay
    /// on top and keep their clicks, and egui gives a drag that starts on one
    /// that only takes clicks to the bar.
    fn moves_window(&mut self, ui: &Ui, bar: Rect) -> Option<egui::Response> {
        if !self.custom_titlebar {
            return None;
        }
        let r = ui.interact(bar, ui.scope_id().with("moves_window"), Sense::click_and_drag());
        if r.drag_started_by(egui::PointerButton::Primary) {
            let ctx = ui.ctx();
            // A press on the very edge is already resizing the window.
            let origin = ctx.input(|i| i.pointer.press_origin());
            if origin.is_some_and(|p| resize_edge(ctx, p).is_none()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                // The system takes the mouse from here, and may keep the release.
                self.release_after_drag = true;
            }
        }
        Some(r)
    }

    /// Resize handles along the window edges when the system frame is off.
    fn resize_edges(&mut self, ctx: &egui::Context) {
        if !self.custom_titlebar {
            return;
        }
        let Some(pos) = ctx.input(|i| i.pointer.latest_pos()) else {
            return;
        };
        if let Some((d, cursor)) = resize_edge(ctx, pos) {
            ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(d));
            }
        }
    }

    fn fields_for_view(&mut self) -> &mut Vec<Field> {
        match self.view {
            ViewMode::Columns => &mut self.miller_fields,
            ViewMode::Details | ViewMode::Grid => &mut self.details_fields,
        }
    }

    /// Folder under a point, from the zones recorded last frame.
    fn zone_at(&self, pos: egui::Pos2) -> Option<PathBuf> {
        self.row_zones
            .iter()
            .chain(self.col_zones.iter())
            .find(|(r, _)| r.contains(pos))
            .map(|(_, p)| p.clone())
            .filter(|p| !fs::is_drives(p))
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
            self.spring = None;
            return;
        }

        if let Some(paths) = self.dragging.clone() {
            let released = ctx.input(|i| i.pointer.any_released());
            let pos = self.drop_pointer(ctx);
            // Past the edge of the window the drag becomes a real one, which
            // other apps (Explorer, Firefox, Files, ...) can take.
            if let (Some(p), false) = (pos, released) {
                if !ctx.content_rect().shrink(2.0).contains(p) && ctx.input(|i| i.pointer.primary_down()) {
                    if let Some(native) = self.native_drag(ctx, &paths) {
                        self.dragging = None;
                        self.drop_hover = None;
                        self.spring = None;
                        if let Err(e) = native {
                            crate::crash::log(&format!("drag out of {} item(s) failed: {e}", paths.len()));
                            self.status = Some((trf!("Drag failed: {e}"), true));
                        }
                        ctx.request_repaint();
                        return;
                    }
                }
            }
            let target = pos
                .and_then(|p| self.zone_at(p))
                .filter(|t| !paths.contains(t));
            if released {
                self.dragging = None;
                self.drop_hover = None;
                self.spring = None;
                if let Some(t) = target {
                    self.drop_onto(paths, t, mods);
                }
                return;
            }
            self.drop_hover = target;
            self.spring_load(ctx, pos, &paths);
            if let Some(p) = pos {
                let label = if paths.len() == 1 {
                    fs::display_name(&paths[0])
                } else {
                    crate::i18n::items(paths.len())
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
            // Files dragged in from another app spring folders open too.
            self.spring_load(ctx, pos, &[]);
            ctx.request_repaint();
        } else {
            self.spring = None;
        }
    }

    /// Hand the drag over to the system once it leaves the window. Returns
    /// None where there is no native drag (the drag then stays in-app).
    #[allow(unused_variables)]
    fn native_drag(&mut self, ctx: &egui::Context, paths: &[PathBuf]) -> Option<Result<(), String>> {
        // Windows: a real OLE drag. It runs until the button is let go, and
        // Windows keeps the mouse release for itself.
        if let Some(hwnd) = self.hwnd.filter(|_| shell::NATIVE) {
            let result = shell::drag_out(hwnd, paths);
            self.release_after_drag = true;
            return Some(result);
        }
        #[cfg(target_os = "linux")]
        if let Some(d) = &self.wl_drag {
            // The compositor keeps the mouse release from here on.
            self.release_after_drag = true;
            return Some(d.start(paths));
        }
        None
    }

    /// Spring-loaded folders: a drag that rests on a tab switches to it, and
    /// one that rests on a folder opens it, so you can travel anywhere
    /// before letting go. `dragged` are never opened (can't drop into them).
    fn spring_load(&mut self, ctx: &egui::Context, pos: Option<egui::Pos2>, dragged: &[PathBuf]) {
        let hit = pos.and_then(|p| {
            self.spring_zones
                .iter()
                .find(|(r, _)| r.contains(p))
                .map(|(_, s)| s.clone())
        });
        let hit = hit.filter(|s| match s {
            Spring::Tab(_) => true,
            Spring::Folder { path, .. } => !dragged.contains(path),
        });
        let Some(hit) = hit else {
            self.spring = None;
            return;
        };
        let still = matches!((pos, self.spring_at), (Some(p), Some(a)) if p.distance(a) < 3.0);
        if !still && self.spring_at.take().is_some() {
            // The pointer moved on after an opening: start counting afresh.
            self.spring = None;
        }
        let now = ctx.input(|i| i.time);
        if self.spring.as_ref().map(|(s, ..)| s) != Some(&hit) {
            // Something new slid under a pointer that hasn't moved: wait for it to move.
            self.spring = Some((hit, now, still));
        }
        let Some((target, since, fired)) = self.spring.as_mut() else { return };
        if *fired {
            return;
        }
        let left = target.delay() - (now - *since);
        if left > 0.0 {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(left));
            return;
        }
        *fired = true;
        self.spring_at = pos;
        match target.clone() {
            Spring::Tab(k) => {
                if k != self.tab {
                    self.actions.push(Action::SwitchTab(k));
                }
            }
            Spring::Folder { pane, col, path, columns } => {
                if self.split && pane != self.pane {
                    self.actions.push(Action::FocusPane(pane));
                }
                self.actions.push(if columns {
                    Action::Select { col, path, is_dir: true }
                } else {
                    Action::Navigate(path)
                });
            }
        }
        ctx.request_repaint();
    }

    /// Spring target for a folder drawn in column `col` of the pane being drawn.
    fn spring_folder(&self, col: usize, path: &Path) -> Spring {
        let pane = if self.drawing_focused { self.pane } else { 1 - self.pane };
        Spring::Folder {
            pane,
            col,
            path: path.to_path_buf(),
            columns: self.view == ViewMode::Columns,
        }
    }

    fn can_paste(&self) -> bool {
        self.clipboard.is_some() || clipboard::has_files()
    }

    // ------------------------------------------------------------------
    // Keyboard

    /// eframe's built-in clipboard shortcuts are turned off (they swallow
    /// Ctrl+V when the clipboard holds files rather than text). Re-create them
    /// here for text fields only, so Ctrl+C/X/V still work in the path bar and
    /// rename box.
    fn text_clipboard_shortcuts(&self, ctx: &egui::Context) {
        if !text_has_focus(ctx) {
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
                                let text = paste_text();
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

    /// Keys while the top or bottom bar has the keyboard. Returns true when
    /// the keys were for the bar.
    fn ring_keys(&mut self, ctx: &egui::Context) -> bool {
        let Some((zone, cur)) = self.ring else { return false };
        let items: Vec<usize> = (0..self.ring_items.len()).filter(|&k| self.ring_items[k].0 == zone).collect();
        if items.is_empty() {
            self.ring = None;
            return false;
        }
        let pos = items.iter().position(|&k| k == cur).unwrap_or(0);
        let keys = self.keymap.clone();
        let (mut step, mut go, mut leave) = (0isize, false, false);
        let mut row = 0isize;
        let mut jump: Option<Action> = None;
        let mut hint: Option<char> = None;
        ctx.input_mut(|i| {
            use keymap::Command as C;
            // The edge keys first (they use Alt+arrows).
            if keys.pressed(i, C::FocusSidebar) {
                jump = Some(Action::AltMove(Dir::Left));
            } else if keys.pressed(i, C::FocusFiles) {
                jump = Some(Action::AltMove(Dir::Right));
            } else if keys.pressed(i, C::FocusTop) {
                jump = Some(Action::AltMove(Dir::Up));
            } else if keys.pressed(i, C::FocusBottom) {
                jump = Some(Action::AltMove(Dir::Down));
            }
            // A letter (shown on each item) goes straight to it.
            for e in &i.events {
                if let egui::Event::Text(t) = e {
                    if let Some(c) = t.chars().next().filter(|c| c.is_ascii_alphabetic()) {
                        hint = Some(c.to_ascii_lowercase());
                    }
                }
            }
            i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
            for (k, m, d) in [
                (Key::ArrowRight, Modifiers::NONE, 1),
                (Key::ArrowLeft, Modifiers::NONE, -1),
                (Key::Tab, Modifiers::NONE, 1),
                (Key::Tab, Modifiers::SHIFT, -1),
                (Key::Home, Modifiers::NONE, -1000),
                (Key::End, Modifiers::NONE, 1000),
            ] {
                if i.consume_key(m, k) {
                    step += d;
                }
            }
            go = i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Space);
            leave |= i.consume_key(Modifiers::NONE, Key::Escape);
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                row = 1;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                row = -1;
            }
        });
        if let Some(c) = hint {
            let order = self.ring_hint_order(zone);
            if let Some(k) = HINT_KEYS.find(c).and_then(|n| order.get(n).copied()) {
                self.ring = Some((zone, k));
                let a = self.ring_items[k].2.clone();
                if matches!(a, Action::EditPath | Action::OmniPath | Action::FocusSearch | Action::GlobalSearch) {
                    self.ring = None;
                }
                self.apply(a);
            }
            return true;
        }
        if jump.is_none() && row != 0 && !self.ring_row(row) {
            // Past the last row toward the files: back where the keyboard was.
            let toward_files = (zone == Zone::Top && row > 0) || (zone == Zone::Bottom && row < 0);
            if toward_files {
                self.ring_return();
            }
            return true;
        }
        if row != 0 && jump.is_none() {
            return true;
        }
        if let Some(a) = jump {
            self.apply(a);
            return true;
        }
        if leave {
            self.ring_return();
            return true;
        }
        if step != 0 {
            let p = (pos as isize + step).clamp(0, items.len() as isize - 1) as usize;
            self.ring = Some((zone, items[p]));
        }
        if go {
            let a = self.ring_items[items[pos]].2.clone();
            // Typing places take the keyboard; buttons keep the bar focused.
            if matches!(a, Action::EditPath | Action::OmniPath | Action::FocusSearch | Action::GlobalSearch) {
                self.ring = None;
            }
            self.apply(a);
        }
        true
    }

    /// Move the bar cursor one row up (-1) or down (1). False if there is
    /// no row that way.
    fn ring_row(&mut self, row: isize) -> bool {
        let Some((zone, cur)) = self.ring else { return false };
        let Some(here) = self.ring_items.get(cur).map(|r| r.1) else { return false };
        let items: Vec<usize> = (0..self.ring_items.len()).filter(|&k| self.ring_items[k].0 == zone).collect();
        let cy = here.center().y;
        let target_y = items
            .iter()
            .map(|&k| self.ring_items[k].1.center().y)
            .filter(|y| if row > 0 { *y > cy + 8.0 } else { *y < cy - 8.0 })
            .min_by(|a, b| (a - cy).abs().total_cmp(&(b - cy).abs()));
        let Some(ty) = target_y else { return false };
        let best = items
            .iter()
            .copied()
            .filter(|&k| (self.ring_items[k].1.center().y - ty).abs() <= 8.0)
            .min_by(|&a, &b| {
                let da = (self.ring_items[a].1.center().x - here.center().x).abs();
                let db = (self.ring_items[b].1.center().x - here.center().x).abs();
                da.total_cmp(&db)
            });
        if let Some(k) = best {
            self.ring = Some((zone, k));
        }
        true
    }

    /// Leave a bar for wherever the keyboard came from.
    fn ring_return(&mut self) {
        self.ring = None;
        match self.ring_from.take() {
            Some(Origin::Sidebar(k)) if !self.side_items.is_empty() => {
                self.side_focus = Some(k.min(self.side_items.len() - 1));
                self.side_scroll = true;
            }
            _ => self.apply(Action::FocusFiles),
        }
    }

    /// Alt+arrows: one model everywhere. Up and Down go between the rows of
    /// the window (tabs, top bar, action bar, files or sidebar, bottom bar),
    /// and back the same way; Left is the sidebar, Right the files.
    fn alt_move(&mut self, d: Dir) {
        let text = text_has_focus(&self.ctx);
        if let Some((zone, _)) = self.ring {
            match (zone, d) {
                (_, Dir::Left) => {
                    self.ring = None;
                    self.ring_from = None;
                    self.side_focus = None;
                    self.focus_sidebar();
                }
                (_, Dir::Right) => self.apply(Action::FocusFiles),
                (Zone::Top, Dir::Up) => {
                    self.ring_row(-1);
                }
                (Zone::Top, Dir::Down) => {
                    if !self.ring_row(1) {
                        self.ring_return();
                    }
                }
                (Zone::Bottom, Dir::Up) => self.ring_return(),
                (Zone::Bottom, Dir::Down) => {}
            }
            return;
        }
        if text && (self.path_edit.is_some() || self.ctx.memory(|m| m.focused()).is_some()) {
            // Typing in the top bar (path or search box): Up reaches the
            // row above it, Down goes back to the files.
            match d {
                Dir::Up => {
                    let path = (0..self.ring_items.len()).find(|&k| {
                        self.ring_items[k].0 == Zone::Top
                            && matches!(self.ring_items[k].2, Action::EditPath | Action::OmniPath | Action::FocusSearch)
                    });
                    self.ctx.memory_mut(|m| m.stop_text_input());
                    self.path_edit = None;
                    if let Some(k) = path {
                        if self.ring_from.is_none() {
                            self.ring_from = Some(Origin::Files);
                        }
                        self.ring = Some((Zone::Top, k));
                        self.ring_row(-1);
                    }
                }
                Dir::Down | Dir::Right => {
                    self.path_edit = None;
                    self.apply(Action::FocusFiles);
                }
                Dir::Left => {
                    self.ctx.memory_mut(|m| m.stop_text_input());
                    self.path_edit = None;
                    self.focus_sidebar();
                }
            }
            return;
        }
        let from = match self.side_focus {
            Some(k) => Origin::Sidebar(k),
            None => Origin::Files,
        };
        match d {
            Dir::Up | Dir::Down => {
                self.ring_from = Some(from);
                self.apply(Action::FocusZone(if d == Dir::Up { Zone::Top } else { Zone::Bottom }));
                if self.ring.is_none() {
                    self.ring_from = None;
                }
            }
            Dir::Left => {
                if self.side_focus.is_none() {
                    self.term_focus = false;
                    self.ctx.memory_mut(|m| m.stop_text_input());
                    self.focus_sidebar();
                }
            }
            Dir::Right => {
                if self.side_focus.is_some() || self.term_focus {
                    self.apply(Action::FocusFiles);
                }
            }
        }
    }

    /// The bar's items in reading order (row by row, left to right): the
    /// order of their letter hints.
    fn ring_hint_order(&self, zone: Zone) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.ring_items.len()).filter(|&k| self.ring_items[k].0 == zone).collect();
        v.sort_by(|&a, &b| {
            let (ra, rb) = (self.ring_items[a].1, self.ring_items[b].1);
            let row = |r: Rect| (r.center().y / 16.0).round() as i32;
            row(ra).cmp(&row(rb)).then(ra.left().total_cmp(&rb.left()))
        });
        v.truncate(HINT_KEYS.len());
        v
    }

    /// Make a bar item reachable from the keyboard.
    fn ring_reg(&mut self, zone: Zone, rect: Rect, act: Action) {
        self.ring_items_next.push((zone, rect, act));
    }

    /// Outline the bar item that has the keyboard.
    fn ring_paint(&mut self, ctx: &egui::Context) {
        let Some((zone, k)) = self.ring else { return };
        let Some((z, r, _)) = self.ring_items.get(k) else { return };
        if *z != zone {
            return;
        }
        let pal = self.pal;
        let r = *r;
        if zone == Zone::Top {
            self.ring_last_top = Some(r.center());
        }
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("ring")));
        // A letter on every item: press it to go straight there.
        for (n, k) in self.ring_hint_order(zone).into_iter().enumerate() {
            let ir = self.ring_items[k].1;
            let ch = HINT_KEYS[n..].chars().next().unwrap_or(' ').to_ascii_uppercase().to_string();
            let g = p.layout_no_wrap(ch, FontId::monospace(theme::TEXT_XS), pal.bg);
            let b = Rect::from_min_size(ir.left_top() + vec2(-3.0, -3.0), g.size() + vec2(6.0, 2.0));
            p.rect_filled(b, 3.0, if k == self.ring.map(|x| x.1).unwrap_or(usize::MAX) { pal.accent } else { pal.muted });
            p.galley(b.min + vec2(3.0, 1.0), g, pal.bg);
        }
        p.rect_stroke(r.expand(1.5), 6.0, Stroke::new(2.0, pal.accent), egui::StrokeKind::Outside);
        let back = match self.ring_from {
            Some(Origin::Sidebar(_)) => tr!("sidebar"),
            _ => tr!("files##back to"),
        };
        let hint = match zone {
            Zone::Top => trf!("Arrows move · letters jump · Enter · Alt+Up tabs · Alt+Down or Esc back to {back}"),
            Zone::Bottom => trf!("Arrows move · letters jump · Enter · Alt+Up or Esc back to {back}"),
        };
        // Clear of the whole bar, so it never hides the letters.
        let zone_rects = self.ring_items.iter().filter(|i| i.0 == zone).map(|i| i.1);
        let anchor = match zone {
            Zone::Top => egui::pos2(r.center().x, zone_rects.map(|x| x.bottom()).fold(r.bottom(), f32::max) + 8.0),
            Zone::Bottom => egui::pos2(r.center().x, zone_rects.map(|x| x.top()).fold(r.top(), f32::min) - 8.0),
        };
        let g = p.layout_no_wrap(hint, FontId::proportional(theme::TEXT_S), pal.text);
        let size = g.size() + vec2(14.0, 8.0);
        let screen = ctx.content_rect();
        let mut tip = match zone {
            Zone::Top => Rect::from_min_size(egui::pos2(anchor.x - size.x / 2.0, anchor.y), size),
            Zone::Bottom => Rect::from_min_size(egui::pos2(anchor.x - size.x / 2.0, anchor.y - size.y), size),
        };
        let dx = (screen.right() - 6.0 - tip.right()).min(0.0) + (screen.left() + 6.0 - tip.left()).max(0.0);
        tip = tip.translate(vec2(dx, 0.0));
        p.rect(tip, 5.0, pal.chrome, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
        p.galley(tip.min + vec2(7.0, 4.0), g, pal.text);
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        let mut text_focused = text_has_focus(ctx);
        if self.dialog.is_some() || self.nearby_keys(ctx) || self.news_keys(ctx, text_focused) {
            return;
        }
        // A button or other non-text widget can end up with keyboard focus
        // (a click on a terminal panel, egui focus moves). That must not eat
        // Ctrl+C/V and the other file keys: give the keyboard back to the files.
        if !text_focused && self.settings.is_none() {
            if let Some(id) = ctx.memory(|m| m.focused()) {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
            text_focused = false;
        }
        if self.settings.is_some() {
            if !text_focused && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                // Esc leaves the rule editor first.
                let editing = self.settings.as_mut().is_some_and(|s| s.rules.edit.take().is_some());
                if !editing {
                    self.settings = None;
                }
            }
            return;
        }
        if self.quick_look.is_some() {
            self.quick_look_keys(ctx);
            return;
        }
        if self.palette.is_some() {
            self.palette_keys(ctx);
            return;
        }
        if self.global_bar.is_some() {
            self.global_bar_keys(ctx);
            return;
        }
        if self.sort_picker.is_some() {
            self.sort_picker_keys(ctx);
            return;
        }
        if !text_focused && self.conflict_keys(ctx) {
            return;
        }
        if self.ring.is_some() && !text_focused && self.ring_keys(ctx) {
            return;
        }
        // Mouse back and forward buttons.
        let (b1, b2) = ctx.input(|i| (i.pointer.button_pressed(egui::PointerButton::Extra1), i.pointer.button_pressed(egui::PointerButton::Extra2)));
        if b1 {
            self.apply(Action::Back);
        }
        if b2 {
            self.apply(Action::Forward);
        }
        // Shortcuts that work everywhere.
        let mut acts = Vec::new();
        let (dir0, tab, ntabs) = (self.current_dir(), self.tab, self.tabs.len());
        let split = self.split;
        let keys = self.keymap.clone();
        let filter_empty = self.columns[self.active].filter.is_empty();
        let selection_mode = self.selection_mode;
        let searching = self.search.is_some();
        let cleaning = self.page_open();
        ctx.input_mut(|i| {
            use keymap::Command as C;
            // Split view: F5/F6 copy or move across (Total Commander style).
            if split && !text_focused {
                if keys.pressed(i, C::CopyToOther) {
                    acts.push(Action::CopyToOther { mv: false });
                }
                if keys.pressed(i, C::MoveToOther) {
                    acts.push(Action::CopyToOther { mv: true });
                }
            }
            for c in keymap::Command::ALL {
                if !c.global() {
                    continue;
                }
                if !keys.pressed(i, c) {
                    continue;
                }
                acts.push(match c {
                    C::Search => Action::FocusSearch,
                    C::GlobalSearch => Action::GlobalSearch,
                    C::EditPath => Action::EditPath,
                    C::Refresh => Action::Refresh,
                    C::NewTab => Action::NewTab(dir0.clone()),
                    C::CloseTab => Action::CloseTab(tab),
                    C::NextTab => Action::SwitchTab((tab + 1) % ntabs),
                    C::PrevTab => Action::SwitchTab((tab + ntabs - 1) % ntabs),
                    C::ToggleSplit => Action::ToggleSplit,
                    C::Compare => Action::Compare,
                    C::ColumnsView => Action::SetView(ViewMode::Columns),
                    C::DetailsView => Action::SetView(ViewMode::Details),
                    C::GridView => Action::SetView(ViewMode::Grid),
                    C::Drives => Action::Navigate(fs::drives_dir()),
                    C::Cleanup => Action::Cleanup(None),
                    C::DriveMap => Action::DriveMap(None),
                    C::TogglePreview => Action::TogglePreview,
                    C::InfoPanel => Action::ToggleInfo,
                    C::Terminal => Action::ToggleTerminal,
                    C::ToggleHidden => Action::ToggleHidden,
                    C::Settings => Action::OpenSettings,
                    C::Palette => Action::OpenPalette(String::new()),
                    C::FocusSidebar => Action::AltMove(Dir::Left),
                    C::FocusTop => Action::AltMove(Dir::Up),
                    C::FocusBottom => Action::AltMove(Dir::Down),
                    C::FocusFiles => Action::AltMove(Dir::Right),
                    _ => continue,
                });
            }
            if text_focused || cleaning {
                return;
            }
            // Item commands: only when no text box has focus. A plain Space
            // types into a filter that is already started.
            for c in keymap::Command::ALL {
                if c.global()
                    || matches!(c, C::CopyToOther | C::MoveToOther)
                    || (c == C::QuickLook && !filter_empty)
                    // These sort the results instead (see `search_keys`).
                    || (searching && matches!(c, C::SortName | C::SortDate | C::SortType | C::SortSize))
                {
                    continue;
                }
                if !keys.pressed(i, c) {
                    continue;
                }
                acts.push(match c {
                    C::QuickLook if selection_mode => Action::MarkCursor { advance: false },
                    C::QuickLook => Action::QuickLook,
                    C::SelectAll => Action::SelectAll,
                    C::Rename => Action::Rename,
                    C::Delete => Action::Delete { permanent: false },
                    C::DeletePermanently => Action::Delete { permanent: true },
                    C::NewFolder => Action::NewFolder(dir0.clone()),
                    C::CopyPath => Action::CopySelectedPaths,
                    C::Properties => Action::PropertiesOfSelection,
                    C::Compress => Action::Compress,
                    C::ExtractHere => Action::Extract { here: true },
                    C::ExtractToFolder => Action::Extract { here: false },
                    C::ExtractTo => Action::ExtractDialog,
                    C::SortByRules => Action::SortByRules,
                    C::SendNearby => Action::SendNearby,
                    C::Undo => Action::Undo,
                    C::Back => Action::Back,
                    C::Forward => Action::Forward,
                    C::Up => Action::Up,
                    C::ToggleStar => Action::ToggleStar,
                    C::SortMenu => Action::SortPicker,
                    C::ToggleMark => Action::MarkCursor { advance: false },
                    C::MarkAndDown => Action::MarkCursor { advance: true },
                    C::SelectionMode => Action::ToggleSelectionMode,
                    C::SelectPattern => Action::SelectPatternDialog,
                    C::InvertSelection => Action::InvertSelection,
                    C::SortName => Action::SortIn(dir0.clone(), SortKey::Name),
                    C::SortDate => Action::SortIn(dir0.clone(), SortKey::Modified),
                    C::SortType => Action::SortIn(dir0.clone(), SortKey::Kind),
                    C::SortSize => Action::SortIn(dir0.clone(), SortKey::Size),
                    C::WiderColumn => Action::ColumnWidth(40.0),
                    C::NarrowerColumn => Action::ColumnWidth(-40.0),
                    C::FitColumn => Action::FitColumns(false),
                    C::FitAllColumns => Action::FitColumns(true),
                    _ => continue,
                });
            }
        });
        for a in acts {
            self.apply(a);
        }
        if text_focused || self.path_edit.is_some() {
            return;
        }
        if self.side_focus.is_some() {
            self.sidebar_keys(ctx);
            return;
        }
        if self.cleanup.open {
            self.cleanup_keys(ctx);
            return;
        }
        if self.usage.open {
            self.usage_keys(ctx);
            return;
        }
        if self.search_keys(ctx) {
            return;
        }

        let page = self.page_rows();
        // Thumbnails layout: Up/Down move a whole row, Left/Right one tile.
        let grid = (self.view == ViewMode::Grid || self.at_overview()) && self.search.is_none();
        let gcols = if grid { self.grid_cols.max(1) as isize } else { 1 };
        let row_start = !grid
            || self
                .column_view(self.active)
                .and_then(|v| v.sel_pos.or_else(|| self.columns[self.active].gap_pos(&v)))
                .is_none_or(|p| p % gcols as usize == 0);
        let mut acts = Vec::new();
        let mut right_only = false;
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
            for (key, f) in [(Key::Plus, 1.25), (Key::Equals, 1.25), (Key::Minus, 0.8)] {
                if i.consume_key(Modifiers::COMMAND, key) {
                    acts.push(Action::ThumbSize(f));
                }
            }
            if grid {
                if i.consume_key(Modifiers::SHIFT, Key::ArrowRight) {
                    range_moves.push(1);
                }
                if i.consume_key(Modifiers::SHIFT, Key::ArrowLeft) {
                    range_moves.push(-1);
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                    moves.push(1);
                }
                if !row_start && i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                    moves.push(-1);
                }
            }
            for (key, step) in [
                (Key::ArrowDown, gcols),
                (Key::ArrowUp, -gcols),
                (Key::PageDown, page as isize),
                (Key::PageUp, -(page as isize)),
                (Key::Home, isize::MIN),
                (Key::End, isize::MAX),
            ] {
                if i.consume_key(Modifiers::SHIFT, key) {
                    range_moves.push(step);
                }
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                moves.push(gcols);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                moves.push(-gcols);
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
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                acts.push(Action::EditPath); // placeholder, replaced below
            } else if i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                right_only = true;
                acts.push(Action::EditPath);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                acts.push(Action::LeftKey);
            }
            backspace = i.consume_key(Modifiers::NONE, Key::Backspace);
            escape = i.consume_key(Modifiers::NONE, Key::Escape);
        });

        for m in range_moves {
            let a = self.active;
            if let Some(view) = self.column_view(a) {
                if view.len() > 0 {
                    let to = self.columns[a].step(&view, m, view.sel_pos);
                    let p = view.get(to).path.clone();
                    self.range_to(a, p);
                }
            }
        }
        for m in moves {
            if self.selection_mode {
                self.move_cursor(m);
            } else {
                self.move_selection(m);
            }
        }
        for a in acts {
            match a {
                Action::EditPath => {
                    // Right / Enter: enter folder or open file.
                    let a = self.active;
                    if let Some(view) = self.column_view(a) {
                        // Nothing here matches what was typed: look in subfolders.
                        if view.len() == 0 && !self.columns[a].filter.is_empty() {
                            self.apply(Action::StartSearch);
                            continue;
                        }
                        if let Some(pos) = view.sel_pos {
                            let e = view.get(pos);
                            let (p, d) = (e.path.clone(), e.is_dir);
                            // Right only goes into folders; files open with Enter.
                            if right_only && !d {
                                continue;
                            }
                            self.activate(a, p, d);
                        } else if let Some(p) = open_child(&self.columns, a).map(Path::to_path_buf) {
                            // Nothing selected, but a folder is still open
                            // after a click on blank space: go into it.
                            if self.view == ViewMode::Columns {
                                self.activate(a, p, true);
                            }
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
        let mut typed: String = typed.chars().filter(|c| !c.is_control()).collect();
        // A leading space never starts a filter.
        if self.columns[a].filter.is_empty() {
            typed = typed.trim_start().to_owned();
        }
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
        if escape && self.selection_mode {
            self.selection_mode = false;
            self.status = Some((tr!("Selection mode off").to_owned(), false));
        } else if escape && !self.columns[a].filter.is_empty() {
            self.columns[a].filter.clear();
            self.columns[a].scroll_to_sel = true;
        }
    }

    // ------------------------------------------------------------------
    // Drawing

    fn toolbar(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let items: Vec<ToolItem> = self.toolbar.iter().filter(|x| x.1).map(|x| x.0).collect();
        self.omni = items.contains(&ToolItem::Path) && !items.contains(&ToolItem::Search);
        let bar = ui.max_rect();
        self.moves_window(ui, bar.expand2(vec2(8.0, 7.0)));
        // Right-click on an empty part of the bar: customize it. Made before
        // the buttons, so they sit on top and get their clicks.
        let bg = ui.interact(bar, ui.scope_id().with("toolbar_bg"), Sense::click());
        bg.context_menu(|ui| {
            menu_look(ui);
            if ui.button(tr!("Customize the top bar…")).clicked() {
                self.actions.push(Action::OpenSettingsAt(SettingsPage::Toolbar));
                ui.close();
            }
        });
        ui.horizontal(|ui| {
            ui.set_height(30.0);
            ui.spacing_mut().item_spacing.x = 2.0;
            let km = self.keymap.clone();
            let dir = self.current_dir();
            let at_root = fs::is_drives(&dir);
            let has_sel = self.columns[self.active].selected.is_some() && !at_root;
            let can_paste = !at_root && self.can_paste();
            let single = |i: ToolItem| matches!(i, ToolItem::Path | ToolItem::Search | ToolItem::Sort | ToolItem::Views);
            let gap = |a: ToolItem, b: ToolItem| -> f32 {
                if pal.glass() && (single(a) || single(b)) {
                    // Between two pills.
                    8.0
                } else if a.group() == b.group() {
                    0.0
                } else if (1..=4).contains(&a.group()) && (2..=4).contains(&b.group()) {
                    14.0
                } else {
                    6.0
                }
            };
            // Glass: runs of icon buttons share a pill, painted under them once
            // its width is known.
            let sort_w = self.sort_button_width(ui, &dir);
            let mut pill: Option<(egui::layers::ShapeIdx, f32)> = None;
            for (n, &item) in items.iter().enumerate() {
                if pal.glass() && !single(item) && pill.is_none() {
                    pill = Some((ui.painter().add(egui::Shape::Noop), ui.cursor().left() + if n > 0 { gap(items[n - 1], item) } else { 0.0 }));
                }
                if n > 0 {
                    let prev = items[n - 1];
                    match gap(prev, item) {
                        g if g > 10.0 && pal.glass() => ui.add_space(g),
                        g if g > 10.0 => toolbar_sep(ui, &pal),
                        g if g > 0.0 => ui.add_space(g),
                        _ => {}
                    }
                }
                // Room the items after this one need.
                let rest = |from: usize| -> f32 {
                    let mut w = 0.0;
                    for k in from..items.len() {
                        // The pills line up with the panes below, so Glass measures the Sort button.
                        let iw = if pal.glass() && items[k] == ToolItem::Sort { sort_w } else { items[k].width() };
                        w += iw + 2.0 + if k > 0 { gap(items[k - 1], items[k]) } else { 0.0 };
                    }
                    w
                };
                match item {
                    ToolItem::Nav => {
                        for (g, enabled, tip, act) in [
                            (Glyph::Back, !self.back.is_empty(), trf!("Back ({})", km.label(keymap::Command::Back)), Action::Back),
                            (Glyph::Forward, !self.forward.is_empty(), trf!("Forward ({})", km.label(keymap::Command::Forward)), Action::Forward),
                            (Glyph::Up, self.active > 0, trf!("Parent folder ({})", km.label(keymap::Command::Up)), Action::Up),
                        ] {
                            let r = icon_button(ui, &pal, g, enabled, false).on_hover_text(tip);
                            self.ring_reg(Zone::Top, r.rect, act.clone());
                            if r.clicked() {
                                self.actions.push(act);
                            }
                        }
                    }
                    ToolItem::Path => {
                        // Path and search share what the fixed items leave.
                        let search_after = items[n + 1..].contains(&ToolItem::Search);
                        let free = ui.available_width() - rest(n + 1);
                        let path_w = if search_after { (free + ToolItem::Search.width()) * 0.54 } else { free }.max(160.0);
                        let at = ui.cursor().min;
                        let searching = self.omni
                            && self.path_edit.is_none()
                            && (self.focus_search
                                || ui.ctx().memory(|m| m.has_focus(Id::unique("search_box")))
                                || !self.columns[self.active].filter.is_empty()
                                || self.search.is_some());
                        if searching {
                            self.search_box(ui, path_w);
                        } else {
                            self.breadcrumb(ui, path_w);
                        }
                        self.ring_reg(Zone::Top, Rect::from_min_size(at, vec2(path_w, 30.0)), if self.omni { Action::OmniPath } else { Action::EditPath });
                    }
                    ToolItem::NewFolder | ToolItem::Cut | ToolItem::Copy | ToolItem::Paste | ToolItem::Rename | ToolItem::Delete => {
                        let (g, tip, enabled, act) = match item {
                            ToolItem::NewFolder => (Glyph::NewFolder, trf!("New folder ({})", km.label(keymap::Command::NewFolder)), !at_root, Action::NewFolder(dir.clone())),
                            ToolItem::Cut => (Glyph::Cut, tr!("Cut (Ctrl+X)").to_owned(), has_sel, Action::Cut),
                            ToolItem::Copy => (Glyph::Copy, tr!("Copy (Ctrl+C)").to_owned(), has_sel, Action::Copy),
                            ToolItem::Paste => (Glyph::Paste, tr!("Paste (Ctrl+V)").to_owned(), can_paste, Action::Paste(dir.clone())),
                            ToolItem::Rename => (Glyph::Rename, trf!("Rename ({})", km.label(keymap::Command::Rename)), has_sel, Action::Rename),
                            _ => (Glyph::Delete, trf!("Delete ({})", km.label(keymap::Command::Delete)), has_sel, Action::Delete { permanent: false }),
                        };
                        let r = icon_button(ui, &pal, g, enabled, false).on_hover_text(tip);
                        if enabled {
                            self.ring_reg(Zone::Top, r.rect, act.clone());
                        }
                        if matches!(act, Action::Rename) {
                            self.news.place(ui, &pal, Spot::Rename, &r, false);
                        }
                        if r.clicked() {
                            self.actions.push(act);
                        }
                    }
                    ToolItem::Views => {
                        let under = ui.painter().add(egui::Shape::Noop);
                        let (fill, line) = if pal.glass() { (Color32::TRANSPARENT, Color32::TRANSPARENT) } else { (pal.field, pal.border) };
                        let seg = egui::Frame::new()
                            .fill(fill)
                            .stroke(Stroke::new(1.0, line))
                            .corner_radius(6.0)
                            .inner_margin(2.0)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                for (g, v, c) in [
                                    (Glyph::Columns, ViewMode::Columns, keymap::Command::ColumnsView),
                                    (Glyph::Details, ViewMode::Details, keymap::Command::DetailsView),
                                    (Glyph::Grid, ViewMode::Grid, keymap::Command::GridView),
                                ] {
                                    let on = self.view == v && !self.at_overview() && !self.page_open();
                                    let r = small_toggle(ui, &pal, g, on).on_hover_text(format!("{} ({})", c.label(), km.label(c)));
                                    self.ring_reg(Zone::Top, r.rect, Action::SetView(v));
                                    if r.clicked() {
                                        self.actions.push(Action::SetView(v));
                                    }
                                }
                            });
                        if pal.glass() {
                            let r = seg.response.rect.expand2(vec2(2.0, 1.0));
                            ui.painter().set(under, pal.glass_shape(r, r.height() / 2.0));
                        }
                    }
                    ToolItem::Sort => self.sort_button(ui, &dir),
                    ToolItem::Split | ToolItem::Preview | ToolItem::Info | ToolItem::Terminal | ToolItem::Star | ToolItem::Hidden | ToolItem::Settings => {
                        let starred = self.focused_entry().is_some_and(|e| self.starred.contains(&e.path));
                        let (g, on, c, act) = match item {
                            ToolItem::Split => (Glyph::Split, self.split, keymap::Command::ToggleSplit, Action::ToggleSplit),
                            ToolItem::Preview => (Glyph::Preview, self.show_preview, keymap::Command::TogglePreview, Action::TogglePreview),
                            ToolItem::Info => (Glyph::Info, self.info_mode, keymap::Command::InfoPanel, Action::ToggleInfo),
                            ToolItem::Terminal => (Glyph::Terminal, self.show_term, keymap::Command::Terminal, Action::ToggleTerminal),
                            ToolItem::Star => (if starred { Glyph::StarFilled } else { Glyph::Star }, starred, keymap::Command::ToggleStar, Action::ToggleStar),
                            ToolItem::Hidden => (Glyph::Eye, self.show_hidden, keymap::Command::ToggleHidden, Action::ToggleHidden),
                            _ => (Glyph::Gear, false, keymap::Command::Settings, Action::OpenSettings),
                        };
                        let r = icon_button(ui, &pal, g, true, on).on_hover_text(format!("{} ({})", c.label(), km.label(c)));
                        self.ring_reg(Zone::Top, r.rect, act.clone());
                        if item == ToolItem::Split {
                            self.news.place(ui, &pal, Spot::Split, &r, false);
                        }
                        if r.clicked() {
                            self.actions.push(act);
                        }
                    }
                    ToolItem::More => {
                        let more = icon_button(ui, &pal, Glyph::More, true, false).on_hover_text(tr!("More"));
                        self.ring_reg(Zone::Top, more.rect, Action::OpenMore);
                        if std::mem::take(&mut self.open_more) {
                            egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&more));
                        }
                        egui::Popup::menu(&more).show(|ui| self.more_menu(ui));
                    }
                    ToolItem::Search => {
                        let at = ui.cursor().min;
                        let path_after = items[n + 1..].contains(&ToolItem::Path);
                        let w = if path_after { 300.0 } else { (ui.available_width() - rest(n + 1)).max(140.0) };
                        self.search_box(ui, w);
                        self.ring_reg(Zone::Top, Rect::from_min_size(at, vec2(w.max(140.0), 30.0)), Action::FocusSearch);
                    }
                }
                let ends = items.get(n + 1).is_none_or(|&next| single(next) || gap(item, next) > 10.0);
                if let Some((idx, left)) = pill.take_if(|_| ends) {
                    let right = ui.min_rect().right();
                    let r = Rect::from_min_max(egui::pos2(left, bar.center().y - 16.0), egui::pos2(right, bar.center().y + 16.0));
                    ui.painter().set(idx, pal.glass_shape(r, 16.0));
                }
            }
        });
    }

    /// File actions above the files, with words: what you can do with the
    /// selection, or in the folder when nothing is picked.
    /// The big folder name above the files (Swiss look; any look can turn it on).
    fn title_header(&mut self, ui: &mut Ui) {
        self.moves_window(ui, ui.max_rect().expand2(vec2(22.0, 12.0)));
        let pal = self.pal;
        let dir = self.current_dir();
        let parts: Vec<String> = dir
            .components()
            .map(|c| c.as_os_str().to_string_lossy().trim_end_matches(['\\', '/']).to_owned())
            .filter(|c| !c.is_empty())
            .collect();
        let (name, parents) = match parts.split_last() {
            Some((n, rest)) => (n.clone(), rest.to_vec()),
            None => (dir.to_string_lossy().into_owned(), Vec::new()),
        };
        let name = if fs::is_drives(&dir) { fs::display_name(&dir) } else { name };
        let crumbs = if fs::is_drives(&dir) {
            tr!("This computer").to_owned()
        } else if parents.is_empty() {
            "/".to_owned()
        } else {
            format!("{} /", parents.join(" / "))
        };
        ui.label(RichText::new(crumbs.to_uppercase()).size(theme::TEXT_S).color(pal.muted));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add(egui::Label::new(RichText::new(name).font(theme::heading(42.0)).color(pal.text)).truncate());
            ui.label(RichText::new(".").font(theme::heading(42.0)).color(pal.accent));
        });
    }

    fn action_bar_ui(&mut self, ui: &mut Ui) {
        self.moves_window(ui, ui.max_rect().expand2(vec2(8.0, 4.0)));
        let pal = self.pal;
        let km = self.keymap.clone();
        let dir = self.current_dir();
        let at_root = fs::is_drives(&dir);
        let sel = self.selection();
        let n = if self.at_drives() { 0 } else { sel.len() };
        let can_paste = !at_root && self.can_paste();
        ui.horizontal(|ui| {
            ui.set_height(28.0);
            ui.spacing_mut().item_spacing.x = 2.0;
            let starred = n == 1 && self.starred.contains(&sel[0]);
            let star = if starred { tr!("Unstar") } else { tr!("Star") };
            let picked = if n == 1 { tr!("1 selected").to_owned() } else { trf!("{n} selected") };
            // Too narrow for all the words: only the icons then, with the word in the tip.
            let mut words = vec![tr!("New folder")];
            if n > 0 {
                words.extend([tr!("Cut"), tr!("Copy"), tr!("Rename"), tr!("Delete"), star, tr!("Send")]);
            }
            if can_paste {
                words.push(tr!("Paste"));
            }
            let mut need: f32 = words.iter().map(|w| label_button_width(ui, w) + 2.0).sum();
            if n > 0 {
                need += ui.fonts_mut(|f| f.layout_no_wrap(picked.clone(), FontId::proportional(theme::TEXT_S), pal.accent).size().x) + theme::SP_S + 4.0;
            }
            if n > 0 || can_paste {
                need += TOOLBAR_SEP_W + 2.0;
            }
            let icons_only = need > ui.available_width();
            let item = |this: &mut Self, ui: &mut Ui, g: Glyph, text: &str, tip: String, enabled: bool, act: Action| {
                let r = label_button(ui, &pal, g, if icons_only { "" } else { text }, enabled).on_hover_text(tip);
                if enabled {
                    this.ring_reg(Zone::Top, r.rect, act.clone());
                }
                if matches!(act, Action::Rename) {
                    this.news.place(ui, &pal, Spot::Rename, &r, false);
                }
                if r.clicked() {
                    this.actions.push(act);
                }
            };
            item(self, ui, Glyph::NewFolder, tr!("New folder"), trf!("New folder ({})", km.label(keymap::Command::NewFolder)), !at_root, Action::NewFolder(dir.clone()));
            if n > 0 || can_paste {
                toolbar_sep(ui, &pal);
            }
            if n > 0 {
                ui.label(RichText::new(picked).size(theme::TEXT_S).color(pal.accent).strong());
                ui.add_space(theme::SP_S);
                item(self, ui, Glyph::Cut, tr!("Cut"), tr!("Cut (Ctrl+X)").into(), true, Action::Cut);
                item(self, ui, Glyph::Copy, tr!("Copy"), tr!("Copy (Ctrl+C)").into(), true, Action::Copy);
            }
            if can_paste {
                item(self, ui, Glyph::Paste, tr!("Paste"), tr!("Paste (Ctrl+V)").into(), true, Action::Paste(dir.clone()));
            }
            if n > 0 {
                item(self, ui, Glyph::Rename, tr!("Rename"), trf!("Rename ({})", km.label(keymap::Command::Rename)), true, Action::Rename);
                item(self, ui, Glyph::Delete, tr!("Delete"), trf!("Delete ({})", km.label(keymap::Command::Delete)), true, Action::Delete { permanent: false });
                item(self, ui, if starred { Glyph::StarFilled } else { Glyph::Star }, star, trf!("Star ({})", km.label(keymap::Command::ToggleStar)), true, Action::ToggleStar);
                item(self, ui, Glyph::Send, tr!("Send"), trf!("Send to a nearby computer or phone ({})", km.label(keymap::Command::SendNearby)), true, Action::SendNearby);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.selection_mode {
                    // Only where it fits beside the buttons; the status bar says it too.
                    let t = tr!("Selection mode: Space marks, Esc ends");
                    let w = ui.painter().layout_no_wrap(t.to_owned(), FontId::proportional(theme::TEXT_S), pal.accent).size().x;
                    if w <= ui.available_width() {
                        ui.label(RichText::new(t).size(theme::TEXT_S).color(pal.accent));
                    }
                }
            });
        });
    }

    /// The Sort button: current order and direction; opens the sort menu.
    fn sort_button(&mut self, ui: &mut Ui, dir: &Path) {
        let pal = self.pal;
        let cur = self.sort_for(dir);
        // Search results and the lists of Clean up have an order of their own.
        let (label, up, extra) = match self.list_sort() {
            Some((by, up, more)) => (sort_text(by.label()), up, more),
            None => (sort_label(cur.key), cur.ascending, cur.then.iter().flatten().count()),
        };
        let width = self.sort_button_width(ui, dir);
        let font = FontId::proportional(theme::TEXT_S);
        let tw = width - 32.0 - if extra > 0 { 18.0 } else { 0.0 };
        let (br, r) = ui.allocate_exact_size(vec2(width, 28.0), Sense::click());
        let hovered = r.hovered();
        if pal.glass() {
            let pr = br.expand2(vec2(0.0, 2.0));
            ui.painter().add(pal.glass_shape(pr, pr.height() / 2.0));
            if hovered {
                ui.painter().rect_filled(pr, pr.height() / 2.0, pal.hover);
            }
        } else {
            ui.painter().rect(br, 6.0, if hovered { pal.hover_solid() } else { pal.field }, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
        }
        ui.painter().text(br.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, label, font, pal.text);
        paint_arrow(ui.painter(), Rect::from_center_size(br.left_center() + vec2(tw + 18.0, 0.0), vec2(11.0, 13.0)), up, pal.accent);
        if extra > 0 {
            ui.painter().text(br.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, format!("+{extra}"), FontId::proportional(theme::TEXT_XS), pal.muted);
        }
        let order = self.list_sort().map_or_else(|| cur.describe(), |(by, up, _)| if by == crate::search::ResultSort::Best { by.label().to_owned() } else { format!("{} ({})", by.label(), by.direction(up)) });
        let r = r.on_hover_text(trf!("Sorted by {} ({})", order, self.keymap.label(keymap::Command::SortMenu)));
        self.ring_reg(Zone::Top, r.rect, Action::SortPicker);
        if r.clicked() {
            self.actions.push(Action::SortPicker);
        }
    }

    /// The order of the list in front, when that isn't a folder: the first
    /// level, and how many more there are.
    fn list_sort(&self) -> Option<(crate::search::ResultSort, bool, usize)> {
        if self.cleanup.open {
            return self.cleanup_sort();
        }
        if self.usage.open {
            return self.usage_sort();
        }
        let l = &self.search.as_ref()?.sort;
        l.first().map(|&(by, up)| (by, up, l.len() - 1))
    }

    fn sort_button_width(&self, ui: &Ui, dir: &Path) -> f32 {
        let cur = self.sort_for(dir);
        let font = FontId::proportional(theme::TEXT_S);
        let sorted = self.list_sort();
        let label = sorted.map_or_else(|| sort_label(cur.key), |(by, ..)| sort_text(by.label()));
        let tw = ui.fonts_mut(|f| f.layout_no_wrap(label, font, self.pal.text).size().x);
        tw + 32.0 + if sorted.map_or(cur.then.iter().flatten().count(), |s| s.2) > 0 { 18.0 } else { 0.0 }
    }

    fn more_menu(&mut self, ui: &mut Ui) {
        menu_look(ui);
        ui.set_min_width(240.0);
        let pal = self.pal;
        let km = self.keymap.clone();
        ui.menu_button(tr!("Fields"), |ui| {
            menu_look(ui);
            let fields = match self.view {
                ViewMode::Columns => self.miller_fields.clone(),
                ViewMode::Details | ViewMode::Grid => self.details_fields.clone(),
            };
            menu_caption(ui, &pal, tr!("Shown in this layout"));
            for f in Field::ALL {
                if menu_toggle(ui, &pal, f.label(), fields.contains(&f), "").clicked() {
                    self.actions.push(Action::ToggleField(f));
                }
            }
        });
        let dir = self.current_dir();
        self.sort_menu(ui, &dir);
        if menu_toggle(ui, &pal, tr!("Show hidden files"), self.show_hidden, &km.label(keymap::Command::ToggleHidden)).clicked() {
            self.actions.push(Action::ToggleHidden);
        }
        ui.separator();
        let prefs = self.prefs();
        ui.menu_button(tr!("Design"), |ui| {
            menu_look(ui);
            for l in Look::ALL {
                if menu_pick(ui, &pal, l.label(), self.look == l).clicked() {
                    self.actions.push(Action::SetLook(l));
                }
            }
            ui.separator();
            if menu_pick(ui, &pal, tr!("Customize…"), false).clicked() {
                self.actions.push(Action::OpenSettingsAt(SettingsPage::Appearance));
            }
        });
        ui.menu_button(tr!("Theme"), |ui| {
            menu_look(ui);
            for t in ThemeChoice::ALL {
                if menu_pick(ui, &pal, t.label(), prefs.mode == t).clicked() {
                    self.actions.push(Action::SetTheme(t));
                }
            }
        });
        ui.menu_button(tr!("Accent color"), |ui| {
            menu_look(ui);
            if menu_pick(ui, &pal, &trf!("{} default", self.look.label()), prefs.accent == theme::AccentChoice::Theme).clicked() {
                self.actions.push(Action::SetAccent(theme::AccentChoice::Theme));
            }
            for (k, (name, ..)) in theme::ACCENTS.iter().enumerate() {
                if menu_pick(ui, &pal, crate::i18n::color(name), prefs.accent == theme::AccentChoice::Preset(k)).clicked() {
                    self.actions.push(Action::SetAccent(theme::AccentChoice::Preset(k)));
                }
            }
        });
        if menu_toggle(ui, &pal, tr!("Show git status on icons"), self.git.enabled, "").clicked() {
            self.git.enabled = !self.git.enabled;
        }
        if menu_toggle(ui, &pal, tr!("Open searches in a new tab"), self.search_new_tab, "").clicked() {
            self.actions.push(Action::ToggleSearchTab);
        }
        if menu_toggle(ui, &pal, tr!("Tabs in the title bar"), self.custom_titlebar, "")
            .on_hover_text(if cfg!(windows) {
                tr!("Off: use the standard Windows title bar (keeps Snap Layouts on the maximize button)")
            } else {
                tr!("Off: use the desktop's standard title bar")
            })
            .clicked()
        {
            self.actions.push(Action::ToggleTitlebar);
        }
        ui.separator();
        if self.menu_item(ui, tr!("Refresh"), keymap::Command::Refresh).clicked() {
            self.actions.push(Action::Refresh);
            ui.close();
        }
        if ui.button(tr!("Save current view…")).clicked() {
            self.actions.push(Action::SaveViewDialog);
            ui.close();
        }
        ui.separator();
        if self.menu_item(ui, tr!("Settings and shortcuts…"), keymap::Command::Settings).clicked() {
            self.actions.push(Action::OpenSettings);
            ui.close();
        }
        if ui.button(tr!("What's new")).clicked() {
            self.actions.push(Action::WhatsNew);
            ui.close();
        }
        if ui.button(tr!("User guide")).clicked() {
            self.actions.push(Action::OpenGuide);
            ui.close();
        }
    }

    /// A folder that stays in front for a moment counts as visited.
    fn track_recent(&mut self) {
        let dir = self.current_dir();
        match &self.seen_dir {
            Some((d, _)) if *d == dir => {}
            _ => {
                self.seen_dir = Some((dir, std::time::Instant::now()));
                return;
            }
        }
        let Some((d, t)) = &self.seen_dir else { return };
        if t.elapsed() < std::time::Duration::from_millis(1200) || self.recent_dirs.first() == Some(d) {
            return;
        }
        let d = d.clone();
        if d.as_os_str().is_empty() {
            return;
        }
        self.recent_dirs.retain(|x| *x != d);
        self.recent_dirs.insert(0, d);
        self.recent_dirs.truncate(40);
    }

    /// Address bar suggestions for `text`: matching subfolders of the typed
    /// folder, then recent and favorite folders. (path, section)
    fn path_suggestions(&mut self, text: &str) -> Vec<(PathBuf, &'static str)> {
        let mut out: Vec<(PathBuf, &'static str)> = Vec::new();
        let t = text.trim();
        let expanded = match (t.strip_prefix('~'), home_dir()) {
            (Some(rest), Some(h)) => format!("{}{}", h.display(), rest),
            _ => t.to_owned(),
        };
        let cur = self.current_dir();
        let unchanged = t == cur.display().to_string() || t == self.shown_path();
        let looks_like_path = expanded.contains('/') || expanded.contains('\\') || (cfg!(windows) && expanded.len() >= 2 && expanded.as_bytes()[1] == b':');
        if looks_like_path && !unchanged {
            // The folder typed so far, and the start of the next name.
            let (parent, part) = match expanded.rfind(std::path::is_separator) {
                Some(k) => (Some(fs::typed_path_from(&expanded[..=k], &cur)), expanded[k + 1..].to_lowercase()),
                None => (None, String::new()),
            };
            if let Some(parent) = parent.filter(|d| d.is_dir()) {
                if self.path_list.as_ref().map(|(d, _)| d != &parent).unwrap_or(true) {
                    let mut v: Vec<Entry> = fs::list_dir(&parent)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|e| e.is_dir)
                        .collect();
                    v.sort_by(|a, b| fs::natural_cmp(&a.name_lower, &b.name_lower));
                    self.path_list = Some((parent.clone(), v));
                }
                if let Some((_, list)) = &self.path_list {
                    let show_hidden = self.show_hidden || part.starts_with('.');
                    let ok = |e: &&Entry| show_hidden || !e.hidden;
                    let starts = list.iter().filter(ok).filter(|e| e.name_lower.starts_with(&part));
                    let contains = list
                        .iter()
                        .filter(ok)
                        .filter(|e| !part.is_empty() && !e.name_lower.starts_with(&part) && e.name_lower.contains(&part));
                    for e in starts.chain(contains).take(12) {
                        out.push((e.path.clone(), tr!("Folders")));
                    }
                }
            }
        }
        // Recent and favorite folders whose path contains what was typed.
        let needle = fs::own_slashes(&t.to_lowercase());
        let mut extra: Vec<(PathBuf, &'static str)> = Vec::new();
        for d in &self.recent_dirs {
            extra.push((d.clone(), tr!("Recent")));
        }
        for d in &self.pins {
            extra.push((d.clone(), tr!("Favorites")));
        }
        let limit = if out.is_empty() { 10 } else { 5 };
        let mut n = 0;
        for (d, sec) in extra {
            if n >= limit {
                break;
            }
            if d == cur || out.iter().any(|(x, _)| *x == d) {
                continue;
            }
            let hit = unchanged || needle.is_empty() || {
                let full = d.display().to_string().to_lowercase();
                let name = fs::display_name(&d).to_lowercase();
                name.contains(&needle) || (!looks_like_path && full.contains(&needle)) || (looks_like_path && full.starts_with(&needle))
            };
            if hit {
                out.push((d, sec));
                n += 1;
            }
        }
        out
    }

    /// Path as clickable segments; click the empty part (or Ctrl+L) to type.
    fn breadcrumb(&mut self, ui: &mut Ui, width: f32) {
        let pal = self.pal;
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
        if self.path_edit.is_some() {
            let id = Id::unique("path_edit");
            let text0 = self.path_edit.clone().unwrap_or_default();
            let sugg = self.path_suggestions(&text0);
            if self.path_sel.is_some_and(|k| k >= sugg.len()) {
                self.path_sel = None;
            }
            // Keys for the list, taken before the text box sees them.
            let focused = ui.ctx().memory(|m| m.has_focus(id));
            let (mut down, mut up) = (false, false);
            let tab = std::mem::take(&mut self.path_tab);
            if focused {
                ui.input_mut(|i| {
                    down = i.consume_key(Modifiers::NONE, Key::ArrowDown);
                    up = i.consume_key(Modifiers::NONE, Key::ArrowUp);
                });
            }
            let n = sugg.len();
            if n > 0 && down {
                self.path_sel = Some(self.path_sel.map_or(0, |k| (k + 1).min(n - 1)));
            }
            if up {
                self.path_sel = match self.path_sel {
                    Some(0) | None => None,
                    Some(k) => Some(k - 1),
                };
            }
            let mut set_text: Option<String> = None;
            if tab && n > 0 {
                // Complete to the highlighted (or first) folder, ready for the next level.
                let p = &sugg[self.path_sel.unwrap_or(0)].0;
                let mut t = p.display().to_string();
                if !t.ends_with(std::path::MAIN_SEPARATOR) {
                    t.push(std::path::MAIN_SEPARATOR);
                }
                // Typed with "/" on Windows: it stays that way.
                if cfg!(windows) && text0.contains('/') && !text0.contains('\\') {
                    t = t.replace('\\', "/");
                }
                set_text = Some(t);
                self.path_sel = None;
            }
            let text = self.path_edit.as_mut().unwrap();
            if let Some(t) = set_text.take() {
                *text = t;
                let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                let end = text.chars().count();
                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(end))));
                state.store(ui.ctx(), id);
            }
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let te = child.add_sized(
                rect.size(),
                egui::TextEdit::singleline(text)
                    .id(id)
                    .margin(vec2(10.0, 6.0))
                    .align(egui::Align2::LEFT_CENTER),
            );
            if te.changed() {
                self.path_sel = None;
                if self.path_omni {
                    // Opened from the omnibox: the path is only a starting point.
                    let t = text.clone();
                    if t.is_empty() || !looks_like_path(&t) {
                        self.path_edit = None;
                        self.path_omni = false;
                        self.path_drop = None;
                        if let Some(q) = t.strip_prefix('>') {
                            te.surrender_focus();
                            self.actions.push(Action::OpenPalette(q.trim_start().to_owned()));
                        } else {
                            let a = self.active;
                            let c = &mut self.columns[a];
                            c.filter = t;
                            c.marked.clear();
                            c.selected = None;
                            c.select_first = true;
                            self.columns.truncate(a + 1);
                            self.search_caret_end = true;
                            self.actions.push(Action::FocusSearch);
                        }
                        return;
                    }
                }
            }
            if self.path_select_hold > 0 {
                self.path_select_hold -= 1;
                if te.changed() {
                    self.path_select_hold = 0;
                } else if !self.path_edit_focus {
                    self.path_edit_focus = true;
                }
            }
            if self.path_edit_focus {
                te.request_focus();
                self.path_edit_focus = false;
                // Select the whole path, so typing replaces it.
                let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                let n = text.chars().count();
                let from = if std::mem::take(&mut self.path_caret_end) { n } else { 0 };
                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(from),
                    egui::text::CCursor::new(n),
                )));
                state.store(ui.ctx(), id);
            }
            if tab {
                te.request_focus();
            }
            // The suggestion list.
            let mut picked: Option<PathBuf> = None;
            if !sugg.is_empty() {
                let row_h = 26.0;
                let area = egui::Area::new(Id::unique("path_suggest"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(rect.left_bottom() + vec2(0.0, 4.0))
                    .show(ui.ctx(), |ui| {
                        egui::Frame::new()
                            .fill(pal.chrome)
                            .stroke(Stroke::new(1.0, pal.border))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::same(6))
                            .shadow(egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(90) })
                            .show(ui, |ui| {
                                ui.set_width(rect.width() - 12.0);
                                ui.spacing_mut().item_spacing.y = 0.0;
                                let mut last = "";
                                for (k, (p, sec)) in sugg.iter().enumerate() {
                                    if *sec != last {
                                        last = sec;
                                        ui.add_space(if k == 0 { 0.0 } else { 4.0 });
                                        ui.label(RichText::new(*sec).size(theme::TEXT_S).color(pal.muted));
                                        ui.add_space(2.0);
                                    }
                                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
                                    let on = self.path_sel == Some(k);
                                    if on {
                                        ui.painter().rect_filled(r, pal.r, pal.sel_fill());
                                    } else if resp.hovered() {
                                        ui.painter().rect_filled(r, 5.0, pal.hover);
                                    }
                                    paint_icon(ui.painter(), Rect::from_center_size(r.left_center() + vec2(14.0, 0.0), vec2(14.0, 14.0)), IconKind::Folder, false);
                                    let name = fs::display_name(p);
                                    let g = ui.painter().layout_no_wrap(name, FontId::proportional(theme::TEXT_M), if on { pal.sel_text } else { pal.text });
                                    let nw = g.size().x;
                                    ui.painter().galley(r.left_center() + vec2(30.0, -g.size().y / 2.0), g, pal.text);
                                    ui.painter().with_clip_rect(r.shrink2(vec2(8.0, 0.0))).text(
                                        r.left_center() + vec2(30.0 + nw + 12.0, 0.0),
                                        Align2::LEFT_CENTER,
                                        p.display().to_string(),
                                        FontId::proportional(theme::TEXT_S),
                                        if on { pal.sel_text.gamma_multiply(0.7) } else { pal.muted },
                                    );
                                    if resp.clicked() {
                                        picked = Some(p.clone());
                                    }
                                }
                                ui.add_space(theme::SP_XS);
                                ui.label(RichText::new(tr!("Up/Down choose   Tab complete   Enter go   Esc cancel")).size(theme::TEXT_XS).color(pal.faint));
                            });
                    });
                self.path_drop = Some(area.response.rect);
            } else {
                self.path_drop = None;
            }
            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if let Some(p) = picked {
                self.actions.push(Action::Navigate(p));
                self.path_edit = None;
                self.path_sel = None;
            } else if enter {
                if let Some(k) = self.path_sel.take() {
                    self.actions.push(Action::Navigate(sugg[k].0.clone()));
                    self.path_edit = None;
                    return;
                }
                let text = self.path_edit.clone().unwrap_or_default();
                let typed = match (text.trim().strip_prefix('~'), home_dir()) {
                    (Some(rest), Some(h)) => format!("{}{}", h.display(), rest),
                    _ => text.trim().to_owned(),
                };
                let p = fs::typed_path_from(&typed, &self.current_dir());
                if p.is_dir() || fs::is_unc_server(&p) || typed.is_empty() {
                    self.actions.push(Action::Navigate(p));
                } else if p.is_file() {
                    if let Some(par) = p.parent() {
                        self.actions.push(Action::Navigate(par.to_path_buf()));
                        self.pending_select = Some(p);
                    }
                } else if let Some((first, _)) = sugg.first().filter(|_| !typed.contains(['/', '\\'])) {
                    // A plain word: go to the best matching recent folder.
                    self.actions.push(Action::Navigate(first.clone()));
                } else {
                    self.status = Some((trf!("Not found: {}", text.trim()), true));
                }
                self.path_edit = None;
            } else if te.lost_focus() {
                let over_list = ui.input(|i| i.pointer.interact_pos()).zip(self.path_drop).is_some_and(|(p, r)| r.contains(p));
                if over_list {
                    te.request_focus();
                } else {
                    self.path_edit = None;
                    self.path_sel = None;
                }
            }
            return;
        }
        let painter = ui.painter().clone();
        if pal.glass() {
            painter.add(pal.glass_shape(rect.expand2(vec2(0.0, 1.0)), rect.height() / 2.0 + 1.0));
        } else {
            painter.rect(
                rect,
                6.0,
                pal.field,
                Stroke::new(1.0, pal.border),
                egui::StrokeKind::Inside,
            );
        }
        paint_glyph(
            &painter,
            Rect::from_center_size(rect.left_center() + vec2(16.0, 0.0), vec2(15.0, 15.0)),
            Glyph::Drive,
            pal.muted,
        );
        let mut chain: Vec<PathBuf> = self.columns[..=self.active]
            .iter()
            .map(|c| c.dir.clone())
            .collect();
        // The selected item comes last, in the accent color: the folder you
        // are in stays the bright one before it.
        let here = chain.len() - 1;
        chain.extend(self.path_tail());
        let font = FontId::proportional(theme::TEXT_M);
        let galleys: Vec<_> = chain
            .iter()
            .enumerate()
            .map(|(k, d)| {
                let color = match k.cmp(&here) {
                    std::cmp::Ordering::Less => pal.muted,
                    std::cmp::Ordering::Equal => pal.text,
                    std::cmp::Ordering::Greater => pal.accent,
                };
                let mut job = egui::text::LayoutJob::simple_singleline(fs::display_name(d), font.clone(), color);
                if k > here {
                    // A long file name leaves room for the folder it is in.
                    job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() * 0.55).max(60.0));
                }
                painter.layout_job(job)
            })
            .collect();
        // Show as many trailing segments as fit; the rest become "…".
        let chev = 14.0;
        let pad = 6.0;
        // The omnibox says what typing does, where there is room.
        let hint = trf!("Type to search · / path · > command   {}", self.keymap.label(keymap::Command::Search));
        let hint_g = painter.layout_no_wrap(hint, FontId::proportional(theme::TEXT_S), pal.muted);
        let hint_w = if self.omni { hint_g.size().x + 16.0 } else { 0.0 };
        let total: f32 = galleys.iter().map(|g| g.size().x + 2.0 * 6.0 + 14.0).sum();
        let show_hint = self.omni && total + hint_w < rect.width() - 40.0;
        if show_hint {
            painter.galley(egui::pos2(rect.right() - 10.0 - hint_g.size().x, rect.center().y - hint_g.size().y / 2.0), hint_g, pal.muted);
        }
        let space = rect.width() - 40.0 - if show_hint { hint_w } else { 0.0 };
        let mut first = chain.len();
        let mut used = 0.0;
        while first > 0 {
            let w = galleys[first - 1].size().x + 2.0 * pad + chev;
            if used + w > space && first < chain.len() {
                break;
            }
            used += w;
            first -= 1;
        }
        let mut x = rect.left() + 28.0;
        let cy = rect.center().y;
        if first > 0 {
            painter.text(
                egui::pos2(x + 4.0, cy),
                Align2::LEFT_CENTER,
                "…",
                font.clone(),
                pal.muted,
            );
            x += 18.0;
        }
        let clip = rect.shrink(1.0);
        for k in first..chain.len() {
            let g = galleys[k].clone();
            let seg = Rect::from_min_size(
                egui::pos2(x, rect.top() + 4.0),
                vec2(g.size().x + 2.0 * pad, rect.height() - 8.0),
            );
            let r = ui.interact(seg, ui.scope_id().with(("crumb", k)), Sense::click());
            if r.hovered() {
                painter.rect_filled(seg.intersect(clip), pal.pill(4.0, seg.height()), pal.hover);
            }
            painter.with_clip_rect(clip).galley(
                egui::pos2(seg.left() + pad, cy - g.size().y / 2.0),
                g,
                pal.text,
            );
            if r.clicked() {
                if k <= here || chain[k].is_dir() {
                    self.actions.push(Action::Navigate(chain[k].clone()));
                } else {
                    // A file has nowhere to go to: its path, ready to copy.
                    self.actions.push(if self.omni { Action::OmniPath } else { Action::EditPath });
                }
            }
            x = seg.right();
            if k + 1 < chain.len() {
                paint_glyph(
                    &painter.with_clip_rect(clip),
                    Rect::from_center_size(egui::pos2(x + chev / 2.0, cy), vec2(10.0, 10.0)),
                    Glyph::Chevron,
                    pal.faint,
                );
                x += chev;
            }
        }
        if self.omni {
            if resp
                .on_hover_text(trf!(
                    "Click to edit the path ({}). Delete it or type a word to search here ({}), > for a command ({})",
                    self.keymap.label(keymap::Command::EditPath),
                    self.keymap.label(keymap::Command::Search),
                    self.keymap.label(keymap::Command::Palette)
                ))
                .clicked()
            {
                self.actions.push(Action::OmniPath);
            }
        } else if resp.on_hover_text(trf!("Click to type a path ({})", self.keymap.label(keymap::Command::EditPath))).clicked() {
            self.actions.push(Action::EditPath);
        }
    }

    /// Filters the focused column. Understands ext:, type:, size: and date:.
    fn search_box(&mut self, ui: &mut Ui, width: f32) {
        let pal = self.pal;
        let a = self.active;
        let id = Id::unique("search_box");
        let focused = ui.ctx().memory(|m| m.has_focus(id));
        let (rect, _) = ui.allocate_exact_size(vec2(width.max(140.0), 30.0), Sense::hover());
        if pal.glass() {
            ui.painter().add(pal.glass_shape(rect.expand2(vec2(0.0, 1.0)), rect.height() / 2.0 + 1.0));
        }
        ui.painter().rect(
            rect,
            pal.pill(6.0, rect.height()),
            if pal.glass() { Color32::TRANSPARENT } else { pal.field },
            Stroke::new(
                if focused { 1.5 } else { 1.0 },
                if focused {
                    pal.accent
                } else if pal.glass() {
                    Color32::TRANSPARENT
                } else {
                    pal.border
                },
            ),
            egui::StrokeKind::Inside,
        );
        paint_glyph(
            ui.painter(),
            Rect::from_center_size(rect.left_center() + vec2(15.0, 0.0), vec2(14.0, 14.0)),
            Glyph::Search,
            pal.muted,
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    rect.min + vec2(28.0, 0.0),
                    rect.max - vec2(6.0, 0.0),
                ))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let before = self.columns[a].filter.clone();
        if self.focus_search {
            // Take the keyboard before the box reads this frame's keys, so
            // nothing typed while it opens is lost.
            ui.ctx().memory_mut(|m| m.request_focus(id));
            if std::mem::take(&mut self.search_caret_end) {
                let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                let end = self.columns[a].filter.chars().count();
                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(end))));
                state.store(ui.ctx(), id);
            }
        }
        let resp = child.add(
            egui::TextEdit::singleline(&mut self.columns[a].filter)
                .id(id)
                .frame(egui::Frame::NONE)
                .hint_text(if focused && self.global_search {
                    tr!("Search everywhere · Enter").to_owned()
                } else if focused && self.omni {
                    tr!("Search here · Enter searches subfolders · / path · > command").to_owned()
                } else if focused {
                    tr!("Filter · Enter searches subfolders").to_owned()
                } else {
                    trf!("Search     {}", self.keymap.label(keymap::Command::Search))
                })
                .desired_width(f32::INFINITY)
                .font(FontId::proportional(theme::TEXT_M)),
        );
        let chips = filter::chips(&self.columns[a].filter);
        if !chips.is_empty() && !focused {
            let list: Vec<String> = chips.iter().map(|c| format!("{}:{}", c.key, c.value)).collect();
            resp.clone().on_hover_text(trf!("Filters: {}", list.join("  ")));
        }
        if std::mem::take(&mut self.focus_search) {
            resp.request_focus();
        }
        // Omnibox: a path or a command typed here goes where it belongs.
        if self.omni && self.columns[a].filter != before && before.is_empty() {
            let t = self.columns[a].filter.clone();
            let is_path = looks_like_path(&t);
            if let Some(q) = t.strip_prefix('>') {
                self.columns[a].filter.clear();
                resp.surrender_focus();
                self.actions.push(Action::OpenPalette(q.trim_start().to_owned()));
                return;
            } else if is_path {
                self.columns[a].filter.clear();
                resp.surrender_focus();
                let text = if t == "~" {
                    let mut d = home_dir().map(|h| h.display().to_string()).unwrap_or_default();
                    d.push(std::path::MAIN_SEPARATOR);
                    d
                } else {
                    t
                };
                self.path_edit = Some(text);
                self.path_edit_focus = true;
                self.path_caret_end = true;
                self.path_omni = true;
                return;
            }
        }
        if self.columns[a].filter != before && self.search.is_some() {
            self.search_restart = Some(std::time::Instant::now());
        } else if self.columns[a].filter != before {
            let c = &mut self.columns[a];
            c.marked.clear();
            c.selected = None;
            c.select_first = true;
            self.columns.truncate(a + 1);
        }
        if resp.has_focus() {
            let (esc, enter, down) = ui.input(|i| {
                (
                    i.key_pressed(Key::Escape),
                    i.key_pressed(Key::Enter),
                    i.key_pressed(Key::ArrowDown),
                )
            });
            if esc {
                self.actions.push(if let Some(s) = self.search.as_mut().filter(|s| s.is_narrowed()) {
                    s.narrow("");
                    Action::ClearFilter
                } else if self.search.is_some() {
                    Action::CloseSearch
                } else {
                    Action::ClearFilter
                });
                resp.surrender_focus();
            } else if enter {
                // Enter: search all subfolders (or go to the results).
                if self.search.is_none() || self.search_restart.is_some() {
                    self.actions.push(Action::StartSearch);
                }
                resp.surrender_focus();
            } else if down {
                resp.surrender_focus();
            }
        } else if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            // egui drops focus on Enter before we see it.
            if self.search.is_none() || self.search_restart.is_some() {
                self.actions.push(Action::StartSearch);
            }
        }
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        // No folder is lit up while a page is in front of it.
        let paged = self.page_open();
        let cur = if paged { PathBuf::from("\0") } else { self.current_dir() };
        self.side_items_next.clear();
        // Settings, always at the bottom left.
        egui::Panel::bottom("side_settings")
            .frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 6, bottom: 2 }))
            .show_separator_line(true)
            .show(ui, |ui| {
                let meta = if self.nearby_always() { "receiving" } else { "" };
                let r = side_item(ui, &pal, SideIcon::Glyph(Glyph::Send), tr!("Nearby"), meta, self.nearby_is_open())
                    .on_hover_text(tr!("Send files to and from other computers and phones"));
                self.news.place(ui, &pal, Spot::Nearby, &r, meta.is_empty());
                self.ring_reg(Zone::Bottom, r.rect, Action::Nearby);
                if r.clicked() {
                    self.actions.push(if self.nearby_is_open() { Action::CloseNearby } else { Action::Nearby });
                }
                let label = trf!("Settings   {}", self.keymap.label(keymap::Command::Settings));
                let r = side_item(ui, &pal, SideIcon::Glyph(Glyph::Gear), tr!("Settings"), &self.keymap.label(keymap::Command::Settings), self.settings.is_some());
                let r = r.on_hover_text(label);
                self.news.place(ui, &pal, Spot::Settings, &r, false);
                self.ring_reg(Zone::Bottom, r.rect, Action::OpenSettings);
                if r.clicked() {
                    self.actions.push(if self.settings.is_some() { Action::CloseSettings } else { Action::OpenSettings });
                }
            });
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let home = self
                    .places
                    .first()
                    .filter(|p| self.specials.get(&p.1) == Some(&shell::Special::Home))
                    .map(|p| p.1.clone());
                if let Some(h) = home.clone() {
                    let r = side_item(ui, &pal, SideIcon::Glyph(Glyph::Home), tr!("Home"), "", cur == h);
                    self.side_register(&r, SideTarget::Dir(h.clone(), false), tr!("Home"));
                    if r.clicked() {
                        self.actions.push(Action::Navigate(h));
                    }
                }
                let showing = self.search.as_ref().filter(|_| !paged).and_then(|s| s.title.clone());
                let r = side_item(ui, &pal, SideIcon::Glyph(Glyph::Clock), tr!("Recent"), "", showing.as_deref() == Some(tr!("Recent")));
                self.side_register(&r, SideTarget::Recent, tr!("Recent"));
                if r.clicked() {
                    self.actions.push(Action::ShowRecent);
                }
                let n = self.starred.len();
                let r = side_item(ui, &pal, SideIcon::Glyph(Glyph::Star), tr!("Starred"), &if n > 0 { n.to_string() } else { String::new() }, showing.as_deref() == Some(tr!("Starred")));
                self.side_register(&r, SideTarget::Starred, tr!("Starred"));
                if r.clicked() {
                    self.actions.push(Action::ShowStarred);
                }
                let all = fs::drives_dir();
                let r = side_item(ui, &pal, SideIcon::Glyph(Glyph::Drive), tr!("Drives"), "", cur == all && showing.is_none())
                    .on_hover_text(trf!("All drives and their free space ({})", self.keymap.label(keymap::Command::Drives)));
                self.news.place(ui, &pal, Spot::Drives, &r, true);
                self.side_register(&r, SideTarget::Dir(all.clone(), false), tr!("Drives"));
                if r.clicked() {
                    self.actions.push(Action::Navigate(all.clone()));
                }
                if r.middle_clicked() {
                    self.actions.push(Action::NewTab(all));
                }
                let r = side_item(ui, &pal, SideIcon::Glyph(Glyph::Broom), tr!("Clean up"), "", self.cleanup.open)
                    .on_hover_text(trf!("Find duplicates, large files and more ({})", self.keymap.label(keymap::Command::Cleanup)));
                self.news.place(ui, &pal, Spot::Cleanup, &r, true);
                self.side_register(&r, SideTarget::Cleanup, tr!("Clean up"));
                if r.clicked() {
                    self.actions.push(Action::Cleanup(None));
                }
                let r = side_item(ui, &pal, SideIcon::Glyph(Glyph::Map), tr!("Drive map"), "", self.usage.open)
                    .on_hover_text(trf!("See what fills a drive, and which folders grew ({})", self.keymap.label(keymap::Command::DriveMap)));
                self.news.place(ui, &pal, Spot::DriveMap, &r, true);
                self.side_register(&r, SideTarget::DriveMap, tr!("Drive map"));
                if r.clicked() {
                    self.actions.push(Action::DriveMap(None));
                }
                let n = self.bins.count();
                if n > 0 || self.bins.possible() || self.news.is_new(Spot::Bin) || self.news.aim() == Some(Spot::Bin) {
                    let meta = if n > 0 && !self.news.is_new(Spot::Bin) { n.to_string() } else { String::new() };
                    let r = side_item(ui, &pal, SideIcon::Glyph(Glyph::Delete), tr!("CircleBack bin"), &meta, false)
                        .on_hover_text(tr!("What you deleted on drives without a Recycle Bin"));
                    self.side_register(&r, SideTarget::Bin, tr!("CircleBack bin"));
                    self.news.place(ui, &pal, Spot::Bin, &r, true);
                    if r.clicked() {
                        self.actions.push(Action::OpenBin);
                    }
                }

                if self.section(ui, tr!("Favorites"), tr!("Favorites")) {
                    let places: Vec<(String, PathBuf)> = self
                        .places
                        .iter()
                        .filter(|p| Some(&p.1) != home.as_ref())
                        .cloned()
                        .collect();
                    for (name, p) in places {
                        let icon = match self.specials.get(&p) {
                            Some(&k) => {
                                let (g, c) = theme::special_glyph(k);
                                SideIcon::Tinted(g, self.folder_colors.get(&p).map_or(c, |&i| theme::folder_color(Some(i))))
                            }
                            None => SideIcon::Folder(self.folder_tint(&p), None),
                        };
                        let r = side_item(ui, &pal, icon, &name, "", cur == p);
                        self.folder_item_actions(&r, &p, false, false);
                    }
                    for p in self.pins.clone() {
                        let (c, e) = self.folder_look(&p);
                        let r = side_item(
                            ui,
                            &pal,
                            SideIcon::Folder(c, e),
                            &fs::display_name(&p),
                            "",
                            cur == p,
                        )
                        .on_hover_text(p.display().to_string());
                        self.folder_item_actions(&r, &p, true, false);
                    }
                }

                if self.section(ui, tr!("Saved views"), tr!("Saved views")) {
                    for (k, v) in self.views.clone().into_iter().enumerate() {
                        let is_default = self.default_view.as_ref() == Some(&v.name);
                        let meta = if is_default {
                            tr!("startup").to_owned()
                        } else if v.tabs.len() > 1 {
                            trf!("{} tabs", v.tabs.len())
                        } else {
                            String::new()
                        };
                        let hover = if !v.tabs.is_empty() {
                            let names: Vec<String> =
                                v.tabs.iter().map(|d| d.display().to_string()).collect();
                            trf!("Opens {} tab(s):\n{}", v.tabs.len(), names.join("\n"))
                        } else if let Some(f) = &v.folder {
                            trf!("Opens {}", f.display())
                        } else {
                            tr!("Layout only (keeps the current folders)").to_owned()
                        };
                        let resp = side_item(ui, &pal, SideIcon::Glyph(Glyph::Views), &v.name, &meta, false)
                            .on_hover_text(hover);
                        self.side_register(&resp, SideTarget::View(k), &v.name);
                        if resp.clicked() {
                            self.actions.push(Action::ApplyView(k));
                        }
                        resp.context_menu(|ui| {
                            menu_look(ui);
                            if is_default {
                                if ui.button(tr!("Don't open at startup")).clicked() {
                                    self.actions.push(Action::SetDefaultView(None));
                                    ui.close();
                                }
                            } else if ui.button(tr!("Open at startup")).clicked() {
                                self.actions
                                    .push(Action::SetDefaultView(Some(v.name.clone())));
                                ui.close();
                            }
                            if ui.button(tr!("Update with current settings")).clicked() {
                                self.actions.push(Action::UpdateView(k));
                                ui.close();
                            }
                            if ui.button(tr!("Rename")).clicked() {
                                self.actions.push(Action::RenameViewDialog(k));
                                ui.close();
                            }
                            if ui.button(tr!("Delete")).clicked() {
                                self.actions.push(Action::DeleteView(k));
                                ui.close();
                            }
                        });
                    }
                    let r = side_item_muted(ui, &pal, Glyph::Plus, tr!("Save current view"));
                    self.side_register(&r, SideTarget::SaveView, tr!("Save current view"));
                    if r.clicked() {
                        self.actions.push(Action::SaveViewDialog);
                    }
                }

                if self.section(ui, tr!("Drives"), tr!("Drives")) {
                    let root = fs::root();
                    let drives: Vec<PathBuf> = if cfg!(windows) {
                        self.loader
                            .get(&root)
                            .map(|l| l.entries.iter().map(|e| e.path.clone()).collect())
                            .unwrap_or_default()
                    } else {
                        platform_drives(&root)
                    };
                    self.drives.refresh(&drives);
                    for d in drives {
                        let info = self.drives.get(&d).cloned();
                        // "Windows (C:)": label, or the kind of drive.
                        let name = platform_drive_name(&d);
                        let meta = info
                            .as_ref()
                            .map(|i| fs::format_size(i.free))
                            .unwrap_or_default();
                        let on = cur == d;
                        let r = side_item(ui, &pal, SideIcon::Glyph(Glyph::Drive), &name, &meta, on);
                        if let Some((i, used)) = info.and_then(|i| i.used().map(|u| (i, u))) {
                            let bar = Rect::from_min_size(
                                egui::pos2(r.rect.left() + 36.0, r.rect.bottom() - 3.0),
                                vec2(r.rect.width() - 44.0, 3.0),
                            );
                            ui.painter().rect_filled(bar, 1.5, pal.text.gamma_multiply(0.18));
                            let fill = if i.nearly_full() {
                                drives_ui::FULL
                            } else {
                                pal.faint
                            };
                            ui.painter().rect_filled(
                                Rect::from_min_size(bar.min, vec2(bar.width() * used, 3.0)),
                                1.5,
                                fill,
                            );
                            r.clone().on_hover_text(trf!(
                                "{} free of {}",
                                fs::format_size(i.free),
                                fs::format_size(i.total)
                            ));
                        }
                        ui.add_space(theme::SP_XS);
                        self.folder_item_actions(&r, &d, false, true);
                    }
                    let cloud = self.cloud.lock().map(|g| g.clone()).unwrap_or_default();
                    for c in cloud {
                        let (col, e) = self.folder_look(&c.path);
                        let r = side_item(ui, &pal, SideIcon::Folder(col, e), &c.name, "", cur == c.path)
                            .on_hover_text(c.path.display().to_string());
                        self.folder_item_actions(&r, &c.path, false, false);
                    }
                }
            });
        self.side_items = std::mem::take(&mut self.side_items_next);
    }

    /// Everything the command palette offers, for the current state.
    fn palette_items(&mut self) -> Vec<PaletteItem> {
        use keymap::Command as C;
        let km = self.keymap.clone();
        let k = |c: C| km.label(c);
        let ejectable = self.ejectable();
        let mut v: Vec<PaletteItem> = Vec::new();
        let mut add = |group: &'static str, label: String, keys: String, acts: Vec<Action>| {
            v.push(PaletteItem { group, label, keys, acts });
        };
        let dir = self.current_dir();
        let at_root = fs::is_drives(&dir);
        let sel = self.focused_entry();
        let nsel = self.selection().len();

        // The selected item.
        if let Some(e) = &sel {
            let p = e.path.clone();
            let a = self.active;
            add(tr!("Selection"), trf!("Open {}", e.name), tr!("Enter").into(), vec![Action::Activate { col: a, path: p.clone(), is_dir: e.is_dir, mouse: false }]);
            add(tr!("Selection"), tr!("Full-screen preview").into(), k(C::QuickLook), vec![Action::QuickLook]);
            if !e.is_dir && shell::NATIVE {
                add(tr!("Selection"), tr!("Open with…").into(), String::new(), vec![Action::OpenWith(p.clone())]);
            }
            if e.is_dir {
                add(tr!("Selection"), tr!("Open in new tab").into(), String::new(), vec![Action::NewTab(p.clone())]);
                if !self.pins.contains(&p) && !at_root {
                    add(tr!("Selection"), tr!("Add to Favorites").into(), String::new(), vec![Action::Pin(p.clone())]);
                }
                for (i, (name, _)) in theme::FOLDER_COLORS.iter().enumerate() {
                    add(tr!("Folder color"), trf!("Color folder {}", crate::i18n::color(name)), String::new(), vec![Action::FolderColor(Some(i as u8))]);
                }
                add(tr!("Folder color"), tr!("Remove folder color").into(), String::new(), vec![Action::FolderColor(None)]);
            }
            let t = if e.is_dir { p.clone() } else { dir.clone() };
            add(tr!("Selection"), tr!("Open in Terminal").into(), String::new(), vec![Action::OpenTerminal(t)]);
            if !at_root {
                add(tr!("Selection"), tr!("Rename").into(), k(C::Rename), vec![Action::Rename]);
                add(tr!("Selection"), trf!("Delete ({TRASH_NAME})"), k(C::Delete), vec![Action::Delete { permanent: false }]);
                add(tr!("Selection"), tr!("Delete permanently").into(), k(C::DeletePermanently), vec![Action::Delete { permanent: true }]);
                add(tr!("Selection"), tr!("Cut").into(), tr!("Ctrl+X").into(), vec![Action::Cut]);
                add(tr!("Selection"), tr!("Copy").into(), tr!("Ctrl+C").into(), vec![Action::Copy]);
                add(tr!("Selection"), tr!("Compress to ZIP file").into(), k(C::Compress), vec![Action::Compress]);
                add(tr!("Selection"), tr!("Send to a nearby device\u{2026}").into(), k(C::SendNearby), vec![Action::SendNearby]);
                if self.selection().iter().any(|p| !p.is_dir() && crate::archive::is_archive(p)) {
                    let to = trf!("Extract to \u{201c}{}\u{201d}", crate::archive::stem(&p));
                    let to = if nsel > 1 { tr!("Extract each to its own folder").to_owned() } else { to };
                    add(tr!("Selection"), tr!("Extract here").into(), k(C::ExtractHere), vec![Action::Extract { here: true }]);
                    add(tr!("Selection"), to, k(C::ExtractToFolder), vec![Action::Extract { here: false }]);
                    add(tr!("Selection"), tr!("Extract to\u{2026} (choose where)").into(), k(C::ExtractTo), vec![Action::ExtractDialog]);
                }
                if self.split {
                    add(tr!("Selection"), tr!("Copy to other pane").into(), k(C::CopyToOther), vec![Action::CopyToOther { mv: false }]);
                    add(tr!("Selection"), tr!("Move to other pane").into(), k(C::MoveToOther), vec![Action::CopyToOther { mv: true }]);
                }
            }
            add(tr!("Selection"), if nsel > 1 { tr!("Copy paths").into() } else { tr!("Copy path").into() }, k(C::CopyPath), vec![Action::CopySelectedPaths]);
            add(tr!("Selection"), tr!("Properties").into(), k(C::Properties), vec![Action::Properties(p.clone())]);
        }

        // This folder.
        if !at_root {
            if self.can_paste() {
                add(tr!("Folder"), tr!("Paste").into(), tr!("Ctrl+V").into(), vec![Action::Paste(dir.clone())]);
            }
            add(tr!("Folder"), tr!("New folder").into(), k(C::NewFolder), vec![Action::NewFolder(dir.clone())]);
            if !fs::is_drives(&dir) {
                add(tr!("Folder"), trf!("Open this folder in {}", system_fm()), String::new(), vec![Action::OpenInExplorer(dir.clone())]);
            }
            add(tr!("Folder"), tr!("New text document").into(), String::new(), vec![Action::NewTextFile(dir.clone())]);
        }
        add(tr!("Folder"), tr!("Select all").into(), k(C::SelectAll), vec![Action::SelectAll]);
        add(tr!("Select"), tr!("Select by pattern (*.jpg)…").into(), k(C::SelectPattern), vec![Action::SelectPatternDialog]);
        add(tr!("Select"), tr!("Invert selection").into(), k(C::InvertSelection), vec![Action::InvertSelection]);
        add(tr!("Select"), if self.selection_mode { tr!("Leave selection mode").into() } else { tr!("Selection mode (select without Ctrl)").into() }, k(C::SelectionMode), vec![Action::ToggleSelectionMode]);
        add(tr!("Select"), tr!("Mark item").into(), k(C::ToggleMark), vec![Action::MarkCursor { advance: false }]);
        if let Some(u) = self.undo_stack.last() {
            add(tr!("Edit"), trf!("Undo {}", u.label), k(C::Undo), vec![Action::Undo]);
        }
        add(tr!("Folder"), tr!("Sort Downloads by your folder rules…").into(), k(C::SortByRules), vec![Action::SortByRules]);
        add(tr!("Folder"), tr!("Edit folder rules").into(), String::new(), vec![Action::OpenSettingsAt(SettingsPage::Rules)]);
        if let Some(u) = self.auto_undo.last() {
            add(tr!("Edit"), trf!("Undo the automatic {}", u.label), String::new(), vec![Action::UndoAutoSort]);
        }
        if !self.ops.jobs.is_empty() {
            add(tr!("Edit"), tr!("Cancel all file operations").into(), String::new(), vec![Action::CancelAllOps]);
        }
        add(tr!("Folder"), tr!("Refresh").into(), k(C::Refresh), vec![Action::Refresh]);
        add(tr!("Folder"), tr!("Open in Terminal here").into(), String::new(), vec![Action::OpenTerminal(dir.clone())]);
        add(tr!("Folder"), tr!("Copy this folder's path").into(), String::new(), vec![Action::CopyPath(dir.clone())]);
        add(tr!("Search"), tr!("Search / filter this folder").into(), k(C::Search), vec![Action::FocusSearch]);
        add(tr!("Search"), tr!("Search everywhere").into(), k(C::GlobalSearch), vec![Action::GlobalSearch]);

        // Sorting (this folder).
        let cur = self.sort_for(&dir);
        for key in SortKey::ALL {
            let label = if cur.key == key {
                trf!("Sort by {}: {}", key.label(), key.direction(!cur.ascending))
            } else {
                trf!("Sort by {} ({})", key.label(), key.direction(key.natural_ascending()))
            };
            let keys = match key {
                SortKey::Name => k(C::SortName),
                SortKey::Modified => k(C::SortDate),
                SortKey::Kind => k(C::SortType),
                SortKey::Size => k(C::SortSize),
                SortKey::Created => String::new(),
            };
            add(tr!("Sort"), label, keys, vec![Action::SortIn(dir.clone(), key)]);
        }
        for key in SortKey::ALL.into_iter().filter(|x| *x != cur.key) {
            let label = match cur.level_of(key) {
                Some((_, asc)) => trf!("Then by {}: {}", key.label(), key.direction(!asc)),
                None => trf!("Then by {}", key.label()),
            };
            add(tr!("Sort"), label, tr!("Shift+click title").into(), vec![Action::SortThen(dir.clone(), key)]);
        }
        if cur.then.iter().any(|t| t.is_some()) {
            add(tr!("Sort"), tr!("Clear further sort levels").into(), String::new(), SortKey::ALL.iter().map(|&x| Action::SortDrop(dir.clone(), x)).collect());
        }
        add(tr!("Sort"), tr!("Use this sort for all folders").into(), String::new(), vec![Action::SortAll(dir.clone())]);

        // Filters for this folder.
        for (label, f) in [
            (tr!("Only folders"), "type:folder"),
            (tr!("Only files"), "type:file"),
            (tr!("Only pictures"), "type:image"),
            (tr!("Only documents"), "type:doc"),
            (tr!("Only videos"), "type:video"),
            (tr!("Only music"), "type:audio"),
            (tr!("Only archives"), "type:archive"),
            (tr!("Changed today"), "date:today"),
            (tr!("Changed this week"), "date:week"),
            (tr!("Changed this month"), "date:month"),
            (tr!("Larger than 100 MB"), "size:>100MB"),
            (tr!("Smaller than 1 MB"), "size:<1MB"),
        ] {
            add(tr!("Filter"), format!("{label}  ({f})"), String::new(), vec![Action::SetFilter(f.to_owned())]);
        }
        if !self.columns[self.active].filter.is_empty() {
            add(tr!("Filter"), tr!("Clear filter").into(), tr!("Esc").into(), vec![Action::ClearFilter]);
        }

        // Places.
        for (name, p) in self.places.clone() {
            add(tr!("Go to"), name, String::new(), vec![Action::Navigate(p)]);
        }
        for p in self.pins.clone() {
            add(tr!("Go to"), fs::display_name(&p), String::new(), vec![Action::Navigate(p)]);
        }
        if cfg!(windows) {
            if let Some(l) = self.loader.get(&fs::root()) {
                for e in l.entries.iter() {
                    add(tr!("Go to"), trf!("Drive {}", e.name), String::new(), vec![Action::Navigate(e.path.clone())]);
                }
            }
        }
        for (i, view) in self.views.iter().enumerate() {
            add(tr!("Saved view"), trf!("Open view {}", view.name), String::new(), vec![Action::ApplyView(i)]);
        }
        add(tr!("Saved view"), tr!("Save current view…").into(), String::new(), vec![Action::SaveViewDialog]);
        add(tr!("Go to"), tr!("Drives: free space on all drives").into(), k(C::Drives), vec![Action::Navigate(fs::drives_dir())]);
        add(tr!("Go to"), tr!("Clean up: duplicates, large files and more").into(), k(C::Cleanup), vec![Action::Cleanup(None)]);
        add(tr!("Go to"), tr!("Drive map: what fills a drive, and which folders grew").into(), k(C::DriveMap), vec![Action::DriveMap(None)]);
        add(tr!("Go to"), tr!("Disk health: is this drive about to fail?").into(), String::new(), vec![Action::DiskHealth(None)]);
        for roots in ejectable {
            add(tr!("Go to"), trf!("Eject {}", platform_drive_name(&roots[0])), String::new(), vec![Action::Eject(roots)]);
        }
        add(tr!("Go to"), tr!("CircleBack bin: deleted files on network drives and USB sticks").into(), String::new(), vec![Action::OpenBin]);
        add(tr!("Go to"), tr!("Back").into(), k(C::Back), vec![Action::Back]);
        add(tr!("Go to"), tr!("Forward").into(), k(C::Forward), vec![Action::Forward]);
        add(tr!("Go to"), tr!("Parent folder").into(), k(C::Up), vec![Action::Up]);
        add(tr!("Go to"), tr!("Type a path").into(), k(C::EditPath), vec![Action::EditPath]);
        add(tr!("Go to"), tr!("Sidebar").into(), k(C::FocusSidebar), vec![Action::FocusSidebar]);
        add(tr!("View"), if self.info_mode { tr!("Info panel off (big preview)").into() } else { tr!("Info panel: photo and audio details").into() }, k(C::InfoPanel), vec![Action::ToggleInfo]);
        add(tr!("Sort"), tr!("Sort menu…").into(), k(C::SortMenu), vec![Action::SortPicker]);
        {
            let dir = self.current_dir();
            let mixed = self.sort_for(&dir).mix_folders;
            add(tr!("Sort"), if mixed { tr!("Folders first").into() } else { tr!("Mix folders with files (no folders first)").into() }, String::new(), vec![Action::ToggleFoldersFirst(dir)]);
        }
        add(tr!("Sort"), if self.sort_global { tr!("Sort only the folder in front").into() } else { tr!("Sort all folders the same way").into() }, String::new(), vec![Action::SetSortGlobal(!self.sort_global)]);
        add(tr!("View"), if self.show_term { tr!("Hide the terminal").into() } else { tr!("Terminal panel").into() }, k(C::Terminal), vec![Action::ToggleTerminal]);
        add(tr!("Go to"), tr!("Recent files and folders").into(), String::new(), vec![Action::ShowRecent]);
        add(tr!("Go to"), tr!("Starred").into(), String::new(), vec![Action::ShowStarred]);
        add(tr!("Selection"), tr!("Star / unstar").into(), k(C::ToggleStar), vec![Action::ToggleStar]);
        add(tr!("Go to"), tr!("Top bar (tabs, buttons, path, search)").into(), k(C::FocusTop), vec![Action::FocusZone(Zone::Top)]);
        add(tr!("Go to"), tr!("Bottom bar (operations, F-keys)").into(), k(C::FocusBottom), vec![Action::FocusZone(Zone::Bottom)]);

        // Layout and look.
        add(tr!("View"), tr!("Columns layout").into(), k(C::ColumnsView), vec![Action::SetView(ViewMode::Columns)]);
        add(tr!("View"), tr!("Details layout").into(), k(C::DetailsView), vec![Action::SetView(ViewMode::Details)]);
        add(tr!("View"), tr!("Thumbnails layout").into(), k(C::GridView), vec![Action::SetView(ViewMode::Grid)]);
        add(tr!("View"), tr!("Wider column").into(), k(C::WiderColumn), vec![Action::ColumnWidth(40.0)]);
        add(tr!("View"), tr!("Narrower column").into(), k(C::NarrowerColumn), vec![Action::ColumnWidth(-40.0)]);
        add(tr!("View"), tr!("Fit column to content").into(), k(C::FitColumn), vec![Action::FitColumns(false)]);
        add(tr!("View"), tr!("Fit all columns to content").into(), k(C::FitAllColumns), vec![Action::FitColumns(true)]);
        add(tr!("View"), tr!("Reset column widths").into(), String::new(), vec![Action::ResetColumnWidths]);
        add(tr!("View"), tr!("Bigger pictures (thumbnails, rows)").into(), tr!("Ctrl+Plus").into(), vec![Action::ThumbSize(1.25)]);
        add(tr!("View"), tr!("Smaller pictures (thumbnails, rows)").into(), tr!("Ctrl+Minus").into(), vec![Action::ThumbSize(0.8)]);
        add(tr!("View"), if self.list_thumbs { tr!("Hide small thumbnails in lists").into() } else { tr!("Show small thumbnails in lists").into() }, String::new(), vec![Action::ToggleListThumbs]);
        add(tr!("View"), if self.show_preview { tr!("Hide preview pane").into() } else { tr!("Show preview pane").into() }, k(C::TogglePreview), vec![Action::TogglePreview]);
        add(tr!("View"), if self.split { tr!("Close split view").into() } else { tr!("Split view").into() }, k(C::ToggleSplit), vec![Action::ToggleSplit]);
        add(tr!("View"), if self.compare.is_some() { tr!("Stop comparing").into() } else { tr!("Compare two folders").into() }, k(C::Compare), vec![Action::Compare]);
        add(tr!("View"), if self.show_hidden { tr!("Hide hidden files").into() } else { tr!("Show hidden files").into() }, k(C::ToggleHidden), vec![Action::ToggleHidden]);
        let fields = match self.view {
            ViewMode::Columns => self.miller_fields.clone(),
            ViewMode::Details | ViewMode::Grid => self.details_fields.clone(),
        };
        for f in Field::ALL {
            let name = f.label();
            let label = if fields.contains(&f) { trf!("Hide field {name}") } else { trf!("Show field {name}") };
            add(tr!("View"), label, String::new(), vec![Action::ToggleField(f)]);
        }
        for t in ThemeChoice::ALL {
            add(tr!("View"), trf!("Theme: {}", t.label()), String::new(), vec![Action::SetTheme(t)]);
        }
        for (i, (name, ..)) in theme::ACCENTS.iter().enumerate() {
            add(tr!("View"), trf!("Accent color: {}", crate::i18n::color(name)), String::new(), vec![Action::SetAccent(theme::AccentChoice::Preset(i))]);
        }
        for l in Look::ALL {
            add(tr!("View"), trf!("Design: {}", l.label()), String::new(), vec![Action::SetLook(l)]);
        }
        add(tr!("Search"), tr!("Search list: is it ready?").into(), String::new(), vec![Action::OpenSettingsAt(SettingsPage::Search)]);
        add(tr!("View"), tr!("Customize the design").into(), String::new(), vec![Action::OpenSettingsAt(SettingsPage::Appearance)]);
        add(tr!("View"), tr!("Tabs in the title bar on/off").into(), String::new(), vec![Action::ToggleTitlebar]);
        add(tr!("Search"), if self.search_new_tab { tr!("Open searches in this tab").into() } else { tr!("Open searches in a new tab").into() }, String::new(), vec![Action::ToggleSearchTab]);

        // Tabs and app.
        add(tr!("Tabs"), tr!("New tab").into(), k(C::NewTab), vec![Action::NewTab(dir.clone())]);
        add(tr!("Tabs"), tr!("Close tab").into(), k(C::CloseTab), vec![Action::CloseTab(self.tab)]);
        let n = self.tabs.len();
        add(tr!("Tabs"), tr!("Next tab").into(), k(C::NextTab), vec![Action::SwitchTab((self.tab + 1) % n)]);
        add(tr!("Tabs"), tr!("Previous tab").into(), k(C::PrevTab), vec![Action::SwitchTab((self.tab + n - 1) % n)]);
        add(tr!("App"), tr!("Settings and keyboard shortcuts").into(), k(C::Settings), vec![Action::OpenSettings]);
        add(tr!("App"), tr!("Nearby devices (send and receive files)").into(), String::new(), vec![Action::Nearby]);
        add(tr!("App"), tr!("User guide").into(), String::new(), vec![Action::OpenGuide]);
        add(tr!("App"), tr!("What's new: the latest features and where to find them").into(), String::new(), vec![Action::WhatsNew]);
        add(tr!("App"), tr!("Check for updates").into(), String::new(), vec![Action::CheckUpdates]);
        v
    }

    /// The items matching the palette's query, best first.
    fn palette_matches(&mut self) -> Vec<PaletteItem> {
        let q = self
            .palette
            .as_ref()
            .map(|p| p.query.trim().to_lowercase())
            .unwrap_or_default();
        let items = self.palette_items();
        if q.is_empty() {
            return items;
        }
        let words: Vec<&str> = q.split_whitespace().collect();
        let (mut first, mut rest) = (Vec::new(), Vec::new());
        for it in items {
            let label = it.label.to_lowercase();
            let hay = format!("{} {} {}", it.group.to_lowercase(), label, it.keys.to_lowercase());
            if !words.iter().all(|w| hay.contains(w)) {
                continue;
            }
            if label.starts_with(&q) || label.split_whitespace().any(|w| w.starts_with(words[0])) {
                first.push(it);
            } else {
                rest.push(it);
            }
        }
        first.extend(rest);
        first
    }

    fn palette_keys(&mut self, ctx: &egui::Context) {
        let (mut step, mut run, mut close) = (0isize, false, false);
        ctx.input_mut(|i| {
            for (k, m, d) in [
                (Key::ArrowDown, Modifiers::NONE, 1),
                (Key::ArrowUp, Modifiers::NONE, -1),
                (Key::Tab, Modifiers::NONE, 1),
                (Key::Tab, Modifiers::SHIFT, -1),
                (Key::PageDown, Modifiers::NONE, 10),
                (Key::PageUp, Modifiers::NONE, -10),
            ] {
                if i.consume_key(m, k) {
                    step += d;
                }
            }
            run = i.consume_key(Modifiers::NONE, Key::Enter);
            close = i.consume_key(Modifiers::NONE, Key::Escape);
        });
        if close {
            self.palette = None;
            return;
        }
        if step != 0 || run {
            let items = self.palette_matches();
            let n = items.len();
            let Some(p) = self.palette.as_mut() else { return };
            if n == 0 {
                return;
            }
            p.sel = (p.sel as isize + step).clamp(0, n as isize - 1) as usize;
            p.scroll = true;
            if run {
                let sel = p.sel.min(n - 1);
                self.palette = None;
                for a in items.into_iter().nth(sel).map(|i| i.acts).unwrap_or_default() {
                    self.apply(a);
                }
            }
        }
    }

    /// The rows of the sort menu: (key letter, label, actions, keeps the menu open).
    /// Lines of the sort menu: (key, label, note, actions, stays open, is the current main order).
    fn sort_picker_rows(&self) -> Vec<(char, String, String, Vec<Action>, bool, bool)> {
        let dir = self.current_dir();
        let cur = self.sort_for(&dir);
        let mut v = Vec::new();
        for (k, c) in SortKey::ALL.into_iter().zip(['n', 'd', 'c', 't', 's']) {
            let (note, active) = if cur.key == k {
                (trf!("{}  ·  again: {}", k.direction(cur.ascending), k.direction(!cur.ascending)), true)
            } else if let Some((n, asc)) = cur.level_of(k) {
                (trf!("level {n} now ({})", k.direction(asc)), false)
            } else {
                (k.direction(k.natural_ascending()).to_owned(), false)
            };
            v.push((c, k.label().to_owned(), note, vec![Action::SortIn(dir.clone(), k)], true, active));
        }
        v.push((
            'f',
            if cur.mix_folders { tr!("Folders first: off (mixed with files)").into() } else { tr!("Folders first: on").into() },
            String::new(),
            vec![Action::ToggleFoldersFirst(dir.clone())],
            true,
            !cur.mix_folders,
        ));
        if !self.sort_global {
            v.push(('a', tr!("Use this order for all folders").into(), String::new(), vec![Action::SortAll(dir.clone())], false, false));
        }
        v.push((
            'g',
            if self.sort_global { tr!("Setting: sort each folder on its own").into() } else { tr!("Setting: always sort all folders together").into() },
            String::new(),
            vec![Action::SetSortGlobal(!self.sort_global)],
            true,
            false,
        ));
        v
    }

    fn store_sort(&mut self, dir: PathBuf, new: Sort) {
        if self.sort_global {
            // Setting: sorting changes every folder.
            self.sort = new;
            self.folder_sorts.clear();
            self.status = Some((trf!("All folders sorted by {}", new.describe()), false));
            return;
        }
        // Sorting applies to one folder only, and is remembered for it.
        self.status = Some((trf!("Sorted by {}", new.describe()), false));
        self.folder_sorts.retain(|(p, _)| p != &dir);
        if new != self.sort {
            self.folder_sorts.push((dir, new));
            if self.folder_sorts.len() > 500 {
                self.folder_sorts.remove(0);
            }
        }
    }

    fn open_sort_picker(&mut self) {
        let cur = self.sort_for(&self.current_dir());
        let row = SortKey::ALL.iter().position(|k| *k == cur.key).unwrap_or(0);
        self.sort_picker = Some(SortPick { row, pill: None, drag: None });
    }

    /// Change the sort of the folder in front to `levels`.
    fn set_sort_levels(&mut self, levels: &[(SortKey, bool)]) {
        if levels.is_empty() {
            return;
        }
        let dir = self.current_dir();
        let mut s = self.sort_for(&dir);
        s.key = levels[0].0;
        s.ascending = levels[0].1;
        s.set_then(&levels[1..]);
        self.apply(Action::SetSort(dir, s));
    }

    fn sort_picker_keys(&mut self, ctx: &egui::Context) {
        let rows = self.sort_picker_rows();
        let n = rows.len();
        let Some(mut p) = self.sort_picker.clone() else { return };
        let keys = self.keymap.clone();
        let levels = self.sort_for(&self.current_dir()).levels();
        let (mut step, mut go, mut close) = (0isize, None::<usize>, false);
        let (mut pill_step, mut pill_move, mut flip, mut remove) = (0isize, 0isize, false, false);
        let mut then_key = None;
        ctx.input_mut(|i| {
            for (k, d) in [(Key::ArrowDown, 1), (Key::ArrowUp, -1), (Key::Tab, 1)] {
                if i.consume_key(Modifiers::NONE, k) {
                    step += d;
                }
            }
            if i.consume_key(Modifiers::SHIFT, Key::ArrowRight) {
                pill_move = 1;
            }
            if i.consume_key(Modifiers::SHIFT, Key::ArrowLeft) {
                pill_move = -1;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                pill_step = 1;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                pill_step = -1;
            }
            remove = i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(Modifiers::NONE, Key::Backspace);
            if i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Space) {
                if p.pill.is_some() {
                    flip = true;
                } else {
                    go = Some(p.row);
                }
            }
            close = i.consume_key(Modifiers::NONE, Key::Escape) || keys.pressed(i, keymap::Command::SortMenu);
            for e in &i.events {
                if let egui::Event::Text(t) = e {
                    if let Some(c) = t.chars().next() {
                        if c.is_uppercase() {
                            let lc = c.to_ascii_lowercase();
                            then_key = ['n', 'd', 'c', 't', 's'].iter().position(|x| *x == lc).map(|k| SortKey::ALL[k]);
                        } else if let Some(k) = rows.iter().position(|r| r.0 == c) {
                            go = Some(k);
                        }
                    }
                }
            }
            i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
        });
        if close {
            self.sort_picker = None;
            return;
        }
        if step != 0 && n > 0 {
            p.pill = None;
            p.row = (p.row as isize + step).rem_euclid(n as isize) as usize;
        }
        if pill_step != 0 {
            let last = levels.len() as isize - 1;
            p.pill = Some(match p.pill {
                None if pill_step > 0 => 0,
                None => last as usize,
                Some(x) => (x as isize + pill_step).clamp(0, last) as usize,
            });
        }
        let mut lv = levels.clone();
        let mut changed = false;
        if let Some(x) = p.pill.filter(|x| *x < lv.len()) {
            if flip {
                lv[x].1 = !lv[x].1;
                changed = true;
            }
            if pill_move != 0 {
                let to = (x as isize + pill_move).clamp(0, lv.len() as isize - 1) as usize;
                if to != x {
                    lv.swap(x, to);
                    p.pill = Some(to);
                    changed = true;
                }
            }
            if remove && lv.len() > 1 {
                lv.remove(x);
                p.pill = Some(x.min(lv.len() - 1));
                changed = true;
            }
        }
        if let Some(k) = then_key {
            let s = self.sort_for(&self.current_dir()).with_then(k);
            lv = s.levels();
            changed = true;
        }
        self.sort_picker = Some(p.clone());
        if changed {
            self.set_sort_levels(&lv);
        }
        if let Some(k) = go {
            let (_, _, _, acts, stay, _) = rows[k].clone();
            p.row = k;
            p.pill = None;
            self.sort_picker = if stay { Some(p) } else { None };
            for a in acts {
                self.apply(a);
            }
        }
    }

    fn sort_picker_window(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.sort_picker.clone() else { return };
        let pal = self.pal;
        let rows = self.sort_picker_rows();
        let dir = self.current_dir();
        let cur = self.sort_for(&dir);
        let levels = cur.levels();
        let global = self.sort_global;
        let mut clicked = None;
        let mut new_levels: Option<Vec<(SortKey, bool)>> = None;
        let modal = egui::Modal::new(Id::unique("sort_picker"))
            .frame(egui::Frame::new().fill(pal.chrome).stroke(Stroke::new(1.0, pal.border)).corner_radius(10.0).inner_margin(egui::Margin::same(14)))
            .show(ctx, |ui| {
                ui.set_width(520.0);
                ui.label(RichText::new(if global { tr!("Sort all folders").to_owned() } else { trf!("Sort “{}”", fs::display_name(&dir)) }).size(theme::TEXT_L).strong());
                ui.add_space(theme::SP_S);

                // The chain: one pill per level, in order.
                ui.label(RichText::new(tr!("ORDER")).size(theme::TEXT_XS).color(pal.muted));
                ui.add_space(2.0);
                let mut pill_rects: Vec<Rect> = Vec::new();
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for (x, (k, asc)) in levels.iter().enumerate() {
                        if x > 0 {
                            ui.label(RichText::new(tr!("then")).size(theme::TEXT_S).color(pal.muted));
                        }
                        let focused = p.pill == Some(x);
                        let text = format!("{}  {}", k.label(), k.direction(*asc));
                        let font = FontId::proportional(theme::TEXT_M);
                        let tw = ui.fonts_mut(|f| f.layout_no_wrap(text.clone(), font.clone(), pal.text).size().x);
                        let removable = levels.len() > 1;
                        let w = 22.0 + tw + 18.0 + if removable { 20.0 } else { 4.0 };
                        let (r, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click_and_drag());
                        pill_rects.push(r);
                        let painter = ui.painter();
                        let fill = if x == 0 { pal.tint(0.35) } else { pal.tint(0.18) };
                        painter.rect_filled(r, 14.0, if resp.hovered() { pal.tint(0.45) } else { fill });
                        if focused || p.drag == Some(x) {
                            painter.rect_stroke(r, 14.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
                        }
                        painter.circle_filled(r.left_center() + vec2(13.0, 0.0), 8.0, pal.accent);
                        painter.text(r.left_center() + vec2(13.0, 0.0), Align2::CENTER_CENTER, (x + 1).to_string(), FontId::proportional(theme::TEXT_XS), pal.sel_text);
                        painter.text(r.left_center() + vec2(26.0, 0.0), Align2::LEFT_CENTER, &text, font, pal.text);
                        let ar = Rect::from_center_size(r.left_center() + vec2(26.0 + tw + 10.0, 0.0), vec2(10.0, 12.0));
                        paint_arrow(painter, ar, *asc, pal.text);
                        let mut on_x = false;
                        if removable {
                            let xr = Rect::from_center_size(r.right_center() - vec2(13.0, 0.0), vec2(16.0, 16.0));
                            on_x = resp.hover_pos().is_some_and(|h| xr.contains(h));
                            if on_x {
                                painter.circle_filled(xr.center(), 8.0, pal.hover);
                            }
                            paint_glyph(painter, xr.shrink(4.0), Glyph::Close, if on_x { pal.text } else { pal.muted });
                        }
                        let resp = resp.on_hover_text(tr!("Click: flip the direction. Drag: change the order. Keys: Left/Right pick, Space flips, Shift+Left/Right moves, Delete removes."));
                        if resp.drag_started() {
                            p.drag = Some(x);
                        }
                        if resp.clicked() {
                            let mut lv = levels.clone();
                            if on_x {
                                lv.remove(x);
                            } else {
                                lv[x].1 = !lv[x].1;
                            }
                            p.pill = None;
                            new_levels = Some(lv);
                        }
                    }
                    if levels.len() < 3 {
                        let rest: Vec<SortKey> = SortKey::ALL.into_iter().filter(|k| !levels.iter().any(|l| l.0 == *k)).collect();
                        let resp = ui.add(
                            egui::Button::new(RichText::new(tr!("+ then by")).size(theme::TEXT_M).color(pal.accent))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::new(1.0, pal.accent))
                                .corner_radius(14.0)
                                .min_size(vec2(0.0, 28.0)),
                        );
                        egui::Popup::menu(&resp).show(|ui| {
                            menu_look(ui);
                            for k in rest {
                                if ui.button(format!("{}   ({})", k.label(), k.direction(k.natural_ascending()))).clicked() {
                                    let mut lv = levels.clone();
                                    lv.push((k, k.natural_ascending()));
                                    new_levels = Some(lv);
                                }
                            }
                        });
                    }
                });
                // Dragging a pill: drop it where the pointer is.
                if let Some(from) = p.drag {
                    let pos = ui.ctx().pointer_latest_pos();
                    let released = ui.input(|i| i.pointer.any_released());
                    if let Some(pos) = pos {
                        // Where it goes once taken out of the list.
                        let to = pill_rects.iter().enumerate().filter(|(i, r)| *i != from && r.center().x < pos.x).count();
                        if to != from {
                            let others: Vec<&Rect> = pill_rects.iter().enumerate().filter(|(i, _)| *i != from).map(|(_, r)| r).collect();
                            let x = match (to.checked_sub(1).and_then(|i| others.get(i)), others.get(to)) {
                                (_, Some(r)) => r.left() - 4.0,
                                (Some(r), None) => r.right() + 4.0,
                                _ => pos.x,
                            };
                            if let Some(r) = pill_rects.first() {
                                ui.painter().vline(x, r.y_range(), Stroke::new(2.0, pal.accent));
                            }
                        }
                        if released {
                            if to != from && to < levels.len() {
                                let mut lv = levels.clone();
                                let item = lv.remove(from);
                                lv.insert(to, item);
                                new_levels = Some(lv);
                            }
                            p.drag = None;
                        }
                    } else if released {
                        p.drag = None;
                    }
                }

                ui.add_space(theme::SP_M);
                ui.label(RichText::new(tr!("SORT BY")).size(theme::TEXT_XS).color(pal.muted));
                ui.add_space(2.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                for (k, (c, label, note, _, _, active)) in rows.iter().enumerate() {
                    if k > 0 && *c == rows.iter().find(|r| matches!(r.0, 'a' | 'g')).map(|r| r.0).unwrap_or('?') {
                        ui.add_space(theme::SP_XS);
                        ui.separator();
                        ui.add_space(theme::SP_XS);
                    }
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
                    let sel = k == p.row && p.pill.is_none();
                    if sel {
                        ui.painter().rect_filled(r, pal.r, pal.sel_fill());
                    } else if resp.hovered() {
                        ui.painter().rect_filled(r, 5.0, pal.hover);
                    }
                    let text_c = if sel { pal.sel_text } else { pal.text };
                    // The accent can't be read on the selected line's own accent fill.
                    let mark_c = if sel { pal.sel_text } else { pal.accent };
                    let key = c.to_uppercase().to_string();
                    ui.painter().text(r.left_center() + vec2(12.0, 0.0), Align2::LEFT_CENTER, key, FontId::monospace(12.0), mark_c);
                    if *active {
                        // The current main order: a check and its direction.
                        let cr = Rect::from_center_size(r.left_center() + vec2(40.0, 0.0), vec2(12.0, 12.0));
                        paint_glyph(ui.painter(), cr, Glyph::Check, mark_c);
                        paint_arrow(ui.painter(), Rect::from_center_size(r.right_center() - vec2(16.0, 0.0), vec2(10.0, 12.0)), cur.ascending, mark_c);
                    }
                    let font = if *active { FontId::new(13.0, egui::FontFamily::Proportional) } else { FontId::proportional(theme::TEXT_M) };
                    let g = ui.painter().layout_no_wrap(label.clone(), font, if *active { mark_c } else { text_c });
                    let lw = g.size().x;
                    ui.painter().galley(r.left_center() + vec2(56.0, -g.size().y / 2.0), g, text_c);
                    if !note.is_empty() {
                        ui.painter().text(r.left_center() + vec2(56.0 + lw + 12.0, 0.0), Align2::LEFT_CENTER, note, FontId::proportional(theme::TEXT_S), if sel { pal.sel_text } else { pal.muted });
                    }
                    if resp.clicked() {
                        clicked = Some(k);
                    }
                }
                ui.add_space(theme::SP_S);
                ui.label(RichText::new(tr!("Letter: sort by it (again: reverse) · Shift+letter: add it as a level · Left/Right: pick a level, Space flips, Shift+Left/Right moves, Delete removes · Esc closes")).size(theme::TEXT_S).color(pal.muted));
            });
        if modal.should_close() && p.drag.is_none() {
            self.sort_picker = None;
            return;
        }
        self.sort_picker = Some(p.clone());
        if let Some(lv) = new_levels {
            self.set_sort_levels(&lv);
        }
        if let Some(k) = clicked {
            let (_, _, _, acts, stay, _) = rows[k].clone();
            p.row = k;
            p.pill = None;
            self.sort_picker = if stay { Some(p) } else { None };
            for a in acts {
                self.apply(a);
            }
        }
    }

    fn global_bar_keys(&mut self, ctx: &egui::Context) {
        // An open menu has the keyboard: Esc closes only that.
        if egui::Popup::is_any_open(ctx) {
            return;
        }
        let mut acts = Vec::new();
        let all = self.keymap.clone();
        let Some(b) = self.global_bar.as_mut() else { return };
        ctx.input_mut(|i| {
            for (key, step) in [
                (Key::ArrowDown, 1),
                (Key::ArrowUp, -1),
                (Key::PageDown, 10),
                (Key::PageUp, -10),
            ] {
                let Some(s) = b.search.as_mut().filter(|s| s.count() > 0) else { break };
                if i.consume_key(Modifiers::SHIFT, key) {
                    s.step_range(step);
                }
                if i.consume_key(Modifiers::NONE, key) {
                    s.step(step);
                }
            }
            // Ctrl+A is for the text, until the user went to the results.
            if let Some(s) = b.search.as_mut().filter(|s| s.moved)
                && all.pressed(i, keymap::Command::SelectAll)
            {
                s.select_all();
            }
            if i.consume_key(Modifiers::SHIFT, Key::Enter) || i.consume_key(Modifiers::ALT, Key::Enter) {
                acts.push(GlobalAct::AllInTab);
            } else if i.consume_key(Modifiers::COMMAND, Key::Enter) {
                acts.push(GlobalAct::Open);
            } else if i.consume_key(Modifiers::NONE, Key::Enter) {
                acts.push(GlobalAct::Reveal);
            }
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                acts.push(GlobalAct::Close);
            }
        });
        for a in acts {
            self.global_act(a);
        }
    }

    fn global_act(&mut self, a: GlobalAct) {
        let Some(mut b) = self.global_bar.take() else { return };
        // A query typed but not searched yet: search it now.
        if b.changed.is_some() && !b.query.trim().is_empty() && a != GlobalAct::Close {
            b.changed = None;
            b.search = Some(Search::start_global(&self.ctx, home_dir(), b.query.trim().to_owned(), self.show_hidden));
        }
        match a {
            GlobalAct::Close => {}
            GlobalAct::Reveal | GlobalAct::Open => {
                let Some(e) = b.search.as_ref().and_then(|s| s.selected()).cloned() else {
                    self.global_bar = Some(b);
                    return;
                };
                if a == GlobalAct::Open && !e.is_dir {
                    self.open_file(&e.path);
                    // The search stays, for the next file.
                    b.focus = true;
                    self.global_bar = Some(b);
                    return;
                }
                // Folders open; files are shown in their folder.
                let (dir, select) = if e.is_dir && a == GlobalAct::Open {
                    (e.path.clone(), None)
                } else {
                    (e.path.parent().map(Path::to_path_buf).unwrap_or_default(), Some(e.path.clone()))
                };
                // The window would cover the folder: the search stays in a tab
                // next to it, on the same result.
                if let Some(mut s) = b.search.take() {
                    s.moved = true;
                    self.global_to_tab(s);
                }
                self.new_tab_beside_search(&dir, select);
            }
            GlobalAct::AllInTab => {
                let Some(mut s) = b.search.take() else { return };
                // What was selected there stays selected.
                s.moved = s.marked_count() > 0;
                self.global_to_tab(s);
            }
        }
    }

    fn global_bar_window(&mut self, ctx: &egui::Context) {
        // A question about the file just opened comes first; the search waits.
        if self.global_bar.is_none() || self.dialog.is_some() {
            return;
        }
        let pal = self.pal;
        let screen = ctx.content_rect();
        let w = (screen.width() * 0.72).clamp(520.0, 960.0);
        let mut act = None;
        let Some(b) = self.global_bar.as_mut() else { return };
        if let Some(t) = b.changed {
            if t.elapsed() >= std::time::Duration::from_millis(80) {
                b.changed = None;
                let q = b.query.trim().to_owned();
                let order = b.search.take().map(|s| s.sort.clone());
                b.search = (!q.is_empty()).then(|| {
                    let mut s = Search::start_global(ctx, home_dir(), q, self.show_hidden);
                    if let Some(o) = order {
                        s.set_order(o, crate::search::Grouping::None);
                    }
                    s
                });
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        let id = Id::unique("global_bar");
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 56.0)))
            .backdrop_color(Color32::from_black_alpha(150))
            .frame(
                egui::Frame::new()
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.5, pal.accent))
                    .corner_radius(14.0)
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ctx, |ui| {
                ui.set_width(w);
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    paint_glyph(ui.painter(), r, Glyph::Search, pal.accent);
                    ui.label(RichText::new(tr!("Search everywhere")).size(theme::TEXT_L).strong().color(pal.accent));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(if cfg!(windows) {
                                tr!("Your folders first, then every drive")
                            } else {
                                tr!("Your home folder first, then the whole disk")
                            })
                            .size(theme::TEXT_S)
                            .color(pal.muted),
                        );
                    });
                });
                ui.add_space(theme::SP_S);
                let te = ui.add(
                    egui::TextEdit::singleline(&mut b.query)
                        .id(Id::unique("global_query"))
                        .hint_text(tr!("Type a name…  (or ext:pdf, date:week, size:>10MB)"))
                        .desired_width(f32::INFINITY)
                        .margin(vec2(12.0, 10.0))
                        .font(FontId::proportional(22.0)),
                );
                if std::mem::take(&mut b.focus) {
                    te.request_focus();
                    // After a chip click, type after what is there.
                    let qid = Id::unique("global_query");
                    let mut state = egui::TextEdit::load_state(ui.ctx(), qid).unwrap_or_default();
                    let end = b.query.chars().count();
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(end))));
                    state.store(ui.ctx(), qid);
                }
                if te.changed() {
                    b.changed = Some(std::time::Instant::now());
                }
                ui.add_space(theme::SP_S);
                // Quick filters.
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    for (label, token) in search_chips() {
                        let on = b.query.split_whitespace().any(|w| w.eq_ignore_ascii_case(token));
                        if chip(ui, &pal, label, on).on_hover_text(token).clicked() {
                            b.query = toggle_token(&b.query, token);
                            // Folders and Files exclude each other.
                            let other = match token {
                                "type:folder" => Some("type:file"),
                                "type:file" => Some("type:folder"),
                                _ => None,
                            };
                            if let Some(o) = other.filter(|_| !on) {
                                if b.query.split_whitespace().any(|w| w.eq_ignore_ascii_case(o)) {
                                    b.query = toggle_token(&b.query, o);
                                }
                            }
                            b.changed = Some(std::time::Instant::now());
                            b.focus = true;
                        }
                    }
                });
                ui.add_space(theme::SP_S);
                let Some(s) = b.search.as_mut() else {
                    ui.add_space(theme::SP_XS);
                    ui.label(
                        RichText::new(tr!("Folders whose name matches come first, then files; closer before deeper."))
                            .size(theme::TEXT_S)
                            .color(pal.muted),
                    );
                    return;
                };
                s.poll();
                let progress = search_progress_ui::of(s);
                let status = if s.done {
                    trf!("{} results  ·  {:.2} s", s.count(), s.elapsed.as_secs_f32())
                } else {
                    trf!("{} found…  {} items checked", s.count(), s.scanned())
                } + &progress.as_ref().map(|p| p.short()).unwrap_or_default();
                ui.horizontal(|ui| {
                    if !s.done {
                        ui.spinner();
                    }
                    ui.label(RichText::new(status).size(theme::TEXT_S).color(pal.muted));
                    let n = s.marked_count();
                    if n > 0 {
                        ui.label(RichText::new(trf!("{n} selected")).size(theme::TEXT_S).color(pal.accent));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        use crate::search::ResultSort as R;
                                        if list_tools::sort_menu_button(ui, &pal, &mut s.sort, &R::ALL, R::label, false) {
                            s.rebuild();
                        }
                    });
                });
                let line = ui.separator().rect;
                if let Some(p) = &progress {
                    p.line(ui, &pal, line);
                    if s.rows.is_empty() {
                        ui.add_space(theme::SP_S);
                        p.block(ui, &pal);
                        ui.add_space(theme::SP_S);
                    }
                }
                if result_titles(ui, &pal, &mut self.result_cols, &mut s.sort, crate::search::ResultSort::label) {
                    s.rebuild();
                }
                let cols = self.result_cols;
                let max_h = (screen.height() - 330.0 - results_ui::TITLES_H).max(160.0);
                let root = s.root.clone();
                let sel = s.sel;
                // The scroll sums below count on rows without gaps.
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut sa = egui::ScrollArea::vertical()
                    .id_salt("global_results")
                    .max_height(max_h)
                    .auto_shrink([false, true]);
                if std::mem::take(&mut s.scroll_to_sel) {
                    let top = sel as f32 * ROW_H;
                    if top < s.last_offset {
                        sa = sa.vertical_scroll_offset(top);
                    } else if top + ROW_H > s.last_offset + max_h {
                        sa = sa.vertical_scroll_offset(top + ROW_H - max_h);
                    }
                }
                let n = s.rows.len();
                let mut clicked = None;
                let out = sa.show_rows(ui, ROW_H, n, |ui, range| {
                    for k in range {
                        if let crate::search::Row::Item(i) = s.rows[k] {
                            let picked = match (s.is_marked(i), k == sel, s.marked_count()) {
                                (true, ..) | (_, true, 0) => Picked::Yes,
                                (_, true, _) => Picked::CursorOnly,
                                _ => Picked::No,
                            };
                            let resp = result_row(ui, &pal, &cols, &s.results[i], &root, picked);
                            if resp.double_clicked() {
                                clicked = Some((k, true));
                            } else if resp.clicked() {
                                clicked = Some((k, false));
                            }
                        }
                    }
                });
                s.last_offset = out.state.clamped_offset().y;
                if let Some((k, dbl)) = clicked {
                    s.click(k, list_tools::Click::of(ui.input(|i| i.modifiers), false));
                    if dbl {
                        act = Some(GlobalAct::Reveal);
                    }
                }
                ui.add_space(theme::SP_S);
                ui.label(
                    RichText::new(tr!("Up/Down choose   Enter show in folder   Ctrl+Enter open   Shift+Enter all results in a tab   Esc close"))
                        .size(theme::TEXT_S)
                        .color(pal.muted),
                );
            });
        if modal.should_close() && act.is_none() {
            act = Some(GlobalAct::Close);
        }
        if let Some(a) = act {
            self.global_act(a);
        }
    }

    fn palette_window(&mut self, ctx: &egui::Context) {
        if self.palette.is_none() {
            return;
        }
        let pal = self.pal;
        let items = self.palette_matches();
        let screen = ctx.content_rect();
        let w = (screen.width() * 0.5).clamp(420.0, 640.0);
        let mut clicked: Option<usize> = None;
        let Some(p) = self.palette.as_mut() else { return };
        p.sel = p.sel.min(items.len().saturating_sub(1));
        let modal = egui::Modal::new(Id::unique("palette"))
            .frame(
                egui::Frame::new()
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(10.0)
                    .inner_margin(egui::Margin::same(10)),
            )
            .show(ctx, |ui| {
                {
                        ui.set_width(w);
                        let before = p.query.clone();
                        let te = ui.add(
                            egui::TextEdit::singleline(&mut p.query)
                                .id(Id::unique("palette_query"))
                                .hint_text(tr!("Type a command: sort, filter, go to, color, theme…"))
                                .desired_width(f32::INFINITY)
                                .font(FontId::proportional(theme::TEXT_L)),
                        );
                        if std::mem::take(&mut p.focus) {
                            te.request_focus();
                        }
                        if p.query != before {
                            p.sel = 0;
                        }
                        ui.add_space(theme::SP_S);
                        let row_h: f32 = 28.0;
                        egui::ScrollArea::vertical()
                            .max_height((row_h * 13.0).min(screen.height() - 200.0))
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                if items.is_empty() {
                                    ui.label(RichText::new(tr!("No matching command")).color(pal.muted));
                                }
                                for (k, it) in items.iter().enumerate() {
                                    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
                                    let on = k == p.sel;
                                    if on {
                                        ui.painter().rect_filled(rect, 6.0, pal.sel_fill());
                                        if std::mem::take(&mut p.scroll) {
                                            ui.scroll_to_rect(rect, None);
                                        }
                                    } else if resp.hovered() {
                                        ui.painter().rect_filled(rect, 6.0, pal.hover);
                                    }
                                    let text = if on { pal.sel_text } else { pal.text };
                                    let muted = if on { pal.sel_text.gamma_multiply(0.7) } else { pal.muted };
                                    ui.painter().text(
                                        rect.left_center() + vec2(10.0, 0.0),
                                        Align2::LEFT_CENTER,
                                        it.group,
                                        FontId::proportional(theme::TEXT_S),
                                        muted,
                                    );
                                    ui.painter().with_clip_rect(rect.shrink2(vec2(100.0, 0.0))).text(
                                        rect.left_center() + vec2(100.0, 0.0),
                                        Align2::LEFT_CENTER,
                                        &it.label,
                                        FontId::proportional(theme::TEXT_M),
                                        text,
                                    );
                                    if !it.keys.is_empty() {
                                        ui.painter().text(
                                            rect.right_center() - vec2(10.0, 0.0),
                                            Align2::RIGHT_CENTER,
                                            &it.keys,
                                            FontId::monospace(11.5),
                                            muted,
                                        );
                                    }
                                    if resp.clicked() {
                                        clicked = Some(k);
                                    }
                                }
                            });
                        ui.add_space(theme::SP_XS);
                        ui.label(
                            RichText::new(tr!("Up/Down choose   Enter run   Esc close"))
                                .small()
                                .color(pal.muted),
                        );
                }
            });
        if modal.should_close() {
            self.palette = None;
        }
        if let Some(k) = clicked {
            self.palette = None;
            for a in items.into_iter().nth(k).map(|i| i.acts).unwrap_or_default() {
                self.apply(a);
            }
        }
    }

    /// Note a sidebar entry for keyboard use, and ring it when it has the keyboard.
    fn side_register(&mut self, r: &egui::Response, t: SideTarget, label: &str) {
        let k = self.side_items_next.len();
        if self.side_focus == Some(k) {
            r.ctx
                .layer_painter(r.layer_id)
                .rect_stroke(r.rect.shrink(0.5), 6.0, Stroke::new(1.5, self.pal.accent), egui::StrokeKind::Inside);
            if std::mem::take(&mut self.side_scroll) {
                r.scroll_to_me(None);
            }
        }
        self.side_items_next.push((t, label.to_owned()));
    }

    fn focus_sidebar(&mut self) {
        let cur = self.current_dir();
        let k = self
            .side_items
            .iter()
            .position(|(t, _)| matches!(t, SideTarget::Dir(p, _) if *p == cur))
            .unwrap_or(0);
        if !self.side_items.is_empty() {
            self.side_focus = Some(k);
            self.side_scroll = true;
        }
    }

    /// Keys while the sidebar has the keyboard.
    fn sidebar_keys(&mut self, ctx: &egui::Context) {
        let n = self.side_items.len();
        let Some(cur) = self.side_focus.filter(|_| n > 0) else {
            self.side_focus = None;
            return;
        };
        let cur = cur.min(n - 1);
        let (mut step, mut go, mut leave, mut unpin) = (0isize, false, false, false);
        let mut letter: Option<char> = None;
        ctx.input_mut(|i| {
            for (k, d) in [
                (Key::ArrowDown, 1),
                (Key::ArrowUp, -1),
                (Key::PageDown, 5),
                (Key::PageUp, -5),
                (Key::Home, -10_000),
                (Key::End, 10_000),
            ] {
                if i.consume_key(Modifiers::NONE, k) {
                    step += d;
                }
            }
            go = i.consume_key(Modifiers::NONE, Key::Enter)
                || i.consume_key(Modifiers::NONE, Key::ArrowRight)
                || i.consume_key(Modifiers::NONE, Key::Space);
            leave = i.consume_key(Modifiers::NONE, Key::Escape)
                || i.consume_key(Modifiers::NONE, Key::Tab);
            unpin = i.consume_key(Modifiers::NONE, Key::Delete);
            for e in &i.events {
                if let egui::Event::Text(t) = e {
                    letter = t.chars().next().filter(|c| c.is_alphanumeric());
                }
            }
            i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
        });
        if let Some(c) = letter {
            // Jump to the next entry starting with that letter.
            let c = c.to_lowercase().next().unwrap_or(c);
            if let Some(k) = (1..=n)
                .map(|d| (cur + d) % n)
                .find(|&k| self.side_items[k].1.to_lowercase().starts_with(c))
            {
                self.side_focus = Some(k);
                self.side_scroll = true;
            }
            return;
        }
        if step != 0 {
            let k = (cur as isize + step).clamp(0, n as isize - 1) as usize;
            self.side_focus = Some(k);
            self.side_scroll = true;
            return;
        }
        if leave {
            self.side_focus = None;
            return;
        }
        let target = self.side_items[cur].0.clone();
        if unpin {
            if let SideTarget::Dir(p, true) = target {
                self.apply(Action::Unpin(p));
                self.status = Some((tr!("Removed from Favorites").to_owned(), false));
            }
            return;
        }
        if go {
            self.side_focus = None;
            match target {
                SideTarget::Dir(p, _) => self.apply(Action::Navigate(p)),
                SideTarget::View(k) => self.apply(Action::ApplyView(k)),
                SideTarget::SaveView => self.apply(Action::SaveViewDialog),
                SideTarget::Recent => self.apply(Action::ShowRecent),
                SideTarget::Starred => self.apply(Action::ShowStarred),
                SideTarget::Cleanup => self.apply(Action::Cleanup(None)),
                SideTarget::DriveMap => self.apply(Action::DriveMap(None)),
                SideTarget::Bin => self.apply(Action::OpenBin),
            }
        }
    }

    /// A collapsible sidebar heading. Returns whether the section is open.
    /// Speak another language from now on.
    fn set_language(&mut self, choice: LangChoice) {
        self.language = choice;
        crate::i18n::set(choice.lang());
        // The names of the sidebar's folders are kept as text.
        for (name, p) in &mut self.places {
            if let Some(k) = self.specials.get(p) {
                *name = k.label().to_owned();
            }
        }
    }

    fn section(&mut self, ui: &mut Ui, name: &'static str, title: &str) -> bool {
        let pal = self.pal;
        let open = !self.collapsed.contains(name);
        ui.add_space(theme::SP_M);
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
        let col = if resp.hovered() { pal.text } else { pal.muted };
        ui.painter().text(
            rect.left_center() + vec2(8.0, 0.0),
            Align2::LEFT_CENTER,
            title.to_uppercase(),
            FontId::proportional(theme::TEXT_S),
            col,
        );
        if resp.hovered() || !open {
            paint_glyph(
                ui.painter(),
                Rect::from_center_size(rect.right_center() - vec2(12.0, 0.0), vec2(10.0, 10.0)),
                if open { Glyph::ChevronDown } else { Glyph::Chevron },
                col,
            );
        }
        if resp.clicked() {
            self.actions.push(Action::ToggleSection(name));
        }
        open
    }

    /// Click to open, middle-click for a new tab, right-click menu.
    fn folder_item_actions(&mut self, r: &egui::Response, p: &Path, pinned: bool, drive: bool) {
        self.side_register(r, SideTarget::Dir(p.to_path_buf(), pinned), &fs::display_name(p));
        if r.clicked() {
            self.actions.push(Action::Navigate(p.to_path_buf()));
        }
        if r.middle_clicked() {
            self.actions.push(Action::NewTab(p.to_path_buf()));
        }
        r.context_menu(|ui| {
            menu_look(ui);
            if ui.button(tr!("Open in new tab")).clicked() {
                self.actions.push(Action::NewTab(p.to_path_buf()));
                ui.close();
            }
            if self.split && ui.button(tr!("Open in other pane")).clicked() {
                let other = 1 - self.pane;
                self.actions.push(Action::FocusPane(other));
                self.actions.push(Action::Navigate(p.to_path_buf()));
                ui.close();
            }
            if drive && news_ui::menu_new(ui, &self.pal, tr!("Show what fills it\u{2026}"), self.news.is_new(Spot::DriveMap)).clicked() {
                self.actions.push(Action::DriveMap(Some(p.to_path_buf())));
                ui.close();
            }
            if drive {
                self.eject_item(ui, p);
            }
            if drive && self.has_health(p) && news_ui::menu_new(ui, &self.pal, tr!("Check disk health\u{2026}"), self.news.is_new(Spot::DriveHealth)).clicked() {
                self.actions.push(Action::DiskHealth(Some(p.to_path_buf())));
                ui.close();
            }
            if pinned && ui.button(tr!("Remove from Favorites")).clicked() {
                self.actions.push(Action::Unpin(p.to_path_buf()));
                ui.close();
            }
            if ui.button(tr!("Copy path")).clicked() {
                self.actions.push(Action::CopyPath(p.to_path_buf()));
                ui.close();
            }
        });
    }

    /// The question to show: the one that is showing already, or else the first
    /// that was not put off. Another job's must not take its place while the
    /// user is about to answer.
    fn conflict_now(&mut self) -> Option<(u64, crate::ops::Conflict)> {
        let all: Vec<_> = self.ops.conflicts().collect();
        self.conflict_later.retain(|l| all.iter().any(|(id, c)| *id == l.0 && c.dst == l.1));
        let later = &self.conflict_later;
        let mut open = all.into_iter().filter(|(id, c)| !later.iter().any(|l| l.0 == *id && l.1 == c.dst));
        let first = open.next();
        let shown = self.conflict_shown.map(|s| s.0);
        let now = if first.as_ref().map(|c| c.0) == shown { first } else { open.find(|c| Some(c.0) == shown).or(first) };
        match &now {
            None => self.conflict_shown = None,
            Some((id, _)) if shown == Some(*id) => {}
            Some((id, _)) => self.conflict_shown = Some((*id, std::time::Instant::now(), false)),
        }
        now
    }

    /// Keys for a pending "already exists" question: R replace, K keep both,
    /// S skip (with Shift: for all remaining), Esc cancels that job.
    fn conflict_keys(&mut self, ctx: &egui::Context) -> bool {
        let Some((id, c)) = self.conflict_now() else {
            return false;
        };
        if let Some((_, last, live)) = &mut self.conflict_shown
            && !*live
            && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })))
        {
            *live = last.elapsed() > std::time::Duration::from_millis(600);
            *last = std::time::Instant::now();
            if !*live {
                ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_))));
                return true;
            }
        }
        use crate::ops::Choice;
        let merge = c.merge;
        let mut act = None;
        ctx.input_mut(|i| {
            for (key, choice) in [(Key::R, Choice::Replace), (Key::K, Choice::KeepBoth), (Key::S, Choice::Skip)] {
                // Shift first: a plain key pattern also matches with Shift.
                if i.consume_key(Modifiers::SHIFT, key) {
                    act = Some(Action::AnswerConflict(id, choice, true));
                } else if i.consume_key(Modifiers::NONE, key) {
                    act = Some(Action::AnswerConflict(id, choice, self.conflict_all));
                }
            }
            if merge && i.consume_key(Modifiers::SHIFT, Key::M) {
                act = Some(Action::AnswerConflict(id, Choice::Merge, true));
            } else if merge && i.consume_key(Modifiers::NONE, Key::M) {
                act = Some(Action::AnswerConflict(id, Choice::Merge, self.conflict_all));
            }
            if i.consume_key(Modifiers::NONE, Key::A) {
                self.conflict_all = !self.conflict_all;
            }
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                act = Some(Action::CancelOp(id));
            }
        });
        if let Some(a) = act {
            self.conflict_all = false;
            self.actions.push(a);
        }
        true
    }

    /// Job status on the taskbar button / dock icon; when a question comes
    /// up while another app is in front, the taskbar button flashes.
    fn update_taskbar(&mut self, ctx: &egui::Context) {
        use crate::taskbar::{Kind, State};
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let jobs = &self.ops.jobs;
        let state = if jobs.is_empty() {
            State { focused, ..State::default() }
        } else {
            let (mut done, mut total, mut items_done, mut items) = (0u64, 0u64, 0u64, 0u64);
            let (mut waiting, mut all_paused, mut counting) = (false, true, true);
            for j in jobs {
                let p = j.progress();
                done += p.done_bytes;
                total += p.total_bytes;
                items_done += p.done_items;
                items += p.total_items;
                waiting |= p.conflict.is_some();
                all_paused &= j.paused();
                counting &= p.started.is_none() || p.scanning;
            }
            let frac = if total > 0 {
                done as f64 / total as f64
            } else if items > 0 {
                items_done as f64 / items as f64
            } else {
                0.0
            };
            let kind = if waiting {
                Kind::Waiting
            } else if all_paused {
                Kind::Paused
            } else if counting {
                Kind::Busy
            } else {
                Kind::Progress
            };
            State { kind, pct: (frac * 100.0).clamp(0.0, 100.0) as u8, focused }
        };
        if state == self.task_state {
            return;
        }
        if state.kind == Kind::Waiting && self.task_state.kind != Kind::Waiting && !focused {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical));
        }
        crate::taskbar::set(self.hwnd, state);
        self.task_state = state;
    }

    /// "A new version is out" with what's new, and "What's new" once after
    /// an update. Waits while another question is open.
    fn update_window(&mut self, ctx: &egui::Context) {
        use crate::update::State;
        // A device that waits for an answer comes before our own news.
        if self.dialog.is_some() || self.ops.conflicts().next().is_some() || self.nearby_asking() {
            return;
        }
        let pal = self.pal;
        let frame = egui::Frame::window(&ctx.global_style())
            .fill(pal.chrome)
            .inner_margin(egui::Margin::symmetric(theme::SP_XL as i8, theme::SP_L as i8));
        if self.news.is_open() {
            self.news_window(ctx);
            return;
        }
        if !self.updater.prompt || self.settings.is_some() {
            return;
        }
        let Some(rel) = self.updater.release().cloned() else {
            self.updater.prompt = false;
            return;
        };
        let ready = matches!(self.updater.state, State::Ready { .. });
        let mut go = false;
        let mut later = false;
        egui::Modal::new(Id::unique("update_prompt")).frame(frame).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(RichText::new(tr!("Update available")).size(theme::TEXT_S).color(pal.muted));
            ui.label(RichText::new(if ready { trf!("CircleBack {} is ready to install", rel.version) } else { trf!("CircleBack {} is out", rel.version) }).size(theme::TEXT_XL).strong().color(pal.text));
            ui.label(RichText::new(trf!("You have {}.", env!("CARGO_PKG_VERSION"))).size(theme::TEXT_M).color(pal.muted));
            ui.add_space(theme::SP_S);
            if rel.notes.is_empty() {
                ui.label(RichText::new(tr!("No list of changes came with this version.")).size(theme::TEXT_S).color(pal.muted));
            } else {
                notes_list(ui, &pal, &rel.notes);
            }
            ui.add_space(theme::SP_M);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SP_S;
                ui.spacing_mut().button_padding = vec2(theme::SP_M, 5.0);
                ui.spacing_mut().interact_size.y = 28.0;
                let label = if rel.asset.is_none() {
                    tr!("Open the download page")
                } else if cfg!(windows) {
                    tr!("Update and restart")
                } else {
                    tr!("Update now")
                };
                if ui.add(primary_button(ui, label)).clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
                    go = true;
                }
                let later_label = if ready && cfg!(windows) { tr!("When I close CircleBack") } else { tr!("Later") };
                if ui.button(later_label).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    later = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.link(tr!("Release page")).clicked() {
                        let _ = open::that_detached(&rel.page);
                    }
                });
            });
            if !ready && rel.asset.is_some() {
                set_hint(ui, &pal, tr!("CircleBack downloads the new version, closes, updates and opens again. Your tabs and settings stay."));
            }
        });
        if go {
            self.updater.prompt = false;
            self.actions.push(Action::UpdateNow);
        } else if later {
            self.updater.prompt = false;
        }
    }

    /// "This name already exists": a question over the whole window, so it
    /// can't be missed while a long copy waits on it.
    fn conflict_overlay(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() {
            return;
        }
        let Some((id, c)) = self.conflict_now() else { return };
        let pal = self.pal;
        let job = self.ops.jobs.iter().find(|j| j.id == id);
        let title = job.map(|j| j.title.clone()).unwrap_or_default();
        let p = job.map(|j| j.progress()).unwrap_or_default();
        let name = c.dst.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let folder = c.dst.parent().map(fs::display_name).unwrap_or_default();
        let from = c.src.parent().map(fs::display_name).unwrap_or_default();
        let newer = |a: Option<std::time::SystemTime>, b: Option<std::time::SystemTime>| {
            matches!((a, b), (Some(a), Some(b)) if a.duration_since(b).is_ok_and(|d| d.as_secs() >= 2))
        };
        let mut act = None;
        let mut later = false;
        egui::Modal::new(Id::unique("conflict"))
            .frame(egui::Frame::window(&ctx.global_style()).fill(self.pal.chrome).inner_margin(egui::Margin::symmetric(theme::SP_XL as i8, theme::SP_L as i8)))
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(RichText::new(if c.dir { tr!("This folder already exists") } else { tr!("This file already exists") }).size(theme::TEXT_S).color(pal.muted));
                ui.add(egui::Label::new(RichText::new(format!("\u{201c}{name}\u{201d}")).size(theme::TEXT_XL).strong().color(pal.text)).truncate());
                ui.label(RichText::new(trf!("in {folder}")).size(theme::TEXT_M).color(pal.muted));
                ui.add_space(theme::SP_S);
                let describe = |size: u64, t: Option<std::time::SystemTime>| {
                    let what = if c.dir { tr!("Folder").to_owned() } else { fs::format_size(size) };
                    trf!("{what} · modified {}", fs::format_time(t))
                };
                egui::Grid::new("conflict_rows").num_columns(2).spacing(vec2(theme::SP_M, theme::SP_XS)).show(ui, |ui| {
                    let rows = [
                        (tr!("New##conflict"), describe(c.src_size, c.src_modified), newer(c.src_modified, c.dst_modified), trf!("from {from}")),
                        (tr!("Existing"), describe(c.dst_size, c.dst_modified), newer(c.dst_modified, c.src_modified), String::new()),
                    ];
                    for (label, what, is_newer, place) in rows {
                        ui.label(RichText::new(label).size(theme::TEXT_S).color(pal.muted));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(what).size(theme::TEXT_M).color(pal.text));
                            if is_newer {
                                ui.label(RichText::new(tr!("newer")).size(theme::TEXT_S).strong().color(pal.accent));
                            }
                            if !place.is_empty() {
                                ui.label(RichText::new(place).size(theme::TEXT_S).color(pal.muted));
                            }
                        });
                        ui.end_row();
                    }
                });
                if c.same {
                    ui.label(RichText::new(tr!("These two look identical: same size and date.")).size(theme::TEXT_M).strong().color(pal.text));
                } else if c.merge {
                    ui.label(RichText::new(tr!("Merge adds what is missing and asks about files that are in both. Replace swaps the whole folder.")).size(theme::TEXT_S).color(pal.muted));
                } else if c.dir {
                    ui.label(RichText::new(tr!("Replace swaps the whole folder.")).size(theme::TEXT_S).color(pal.muted));
                }
                ui.add_space(theme::SP_M);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SP_S;
                    ui.spacing_mut().button_padding = vec2(theme::SP_M, 5.0);
                    ui.spacing_mut().interact_size.y = 28.0;
                    let all = self.conflict_all;
                    use crate::ops::Choice;
                    if c.merge && ui.add(primary_button(ui, tr!("Merge  M"))).clicked() {
                        act = Some(Action::AnswerConflict(id, Choice::Merge, all));
                    }
                    let replace = if c.merge || c.same { ui.button(tr!("Replace  R")) } else { ui.add(primary_button(ui, tr!("Replace  R"))) };
                    if replace.on_hover_text(if cfg!(windows) {
                        tr!("The existing item goes to the Recycle Bin. Where there is none, as on network drives, it is deleted.").to_owned()
                    } else {
                        trf!("The existing item goes to the {TRASH_NAME}")
                    }).clicked() {
                        act = Some(Action::AnswerConflict(id, Choice::Replace, all));
                    }
                    if ui.button(tr!("Keep both  K")).on_hover_text(tr!("The new one gets \u{201c}- Copy\u{201d} in its name")).clicked() {
                        act = Some(Action::AnswerConflict(id, Choice::KeepBoth, all));
                    }
                    let skip = if c.same { ui.add(primary_button(ui, tr!("Skip  S"))) } else { ui.button(tr!("Skip  S")) };
                    if skip.clicked() {
                        act = Some(Action::AnswerConflict(id, Choice::Skip, all));
                    }
                });
                ui.add_space(theme::SP_XS);
                let all = if c.same {
                    tr!("Do the same for every other file that looks identical  (A, or Shift+key)")
                } else {
                    tr!("Do the same for every other clash in this job  (A, or Shift+key)")
                };
                ui.checkbox(&mut self.conflict_all, RichText::new(all).size(theme::TEXT_S));
                ui.add_space(theme::SP_S);
                ui.separator();
                ui.horizontal(|ui| {
                    let pct = if p.total_bytes > 0 {
                        format!(" · {:.0}%", p.done_bytes as f32 * 100.0 / p.total_bytes as f32)
                    } else {
                        String::new()
                    };
                    ui.add(egui::Label::new(RichText::new(format!("{title}{pct}")).size(theme::TEXT_S).color(pal.muted)).truncate());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if mini_button(ui, tr!("Cancel  Esc")).on_hover_text(tr!("Stop this operation")).clicked() {
                            act = Some(Action::CancelOp(id));
                        }
                        if mini_button(ui, tr!("Later")).on_hover_text(tr!("Hide this question; the job waits. Answer it from the Operations panel.")).clicked() {
                            later = true;
                        }
                    });
                });
            });
        if later {
            self.conflict_later.push((id, c.dst.clone()));
        }
        if let Some(a) = act {
            self.conflict_all = false;
            self.actions.push(a);
        }
    }

    /// Copy/move progress with pause and cancel, and the conflict question.
    fn ops_panel(&mut self, ui: &mut Ui, work: Vec<cleanup_ui::Work>) {
        let pal = self.pal;
        let small = |t: String, c: Color32| RichText::new(t).size(theme::TEXT_S).color(c);
        let mut acts = Vec::new();
        let mut regs: Vec<(Rect, Action)> = Vec::new();
        let n = self.ops.jobs.len();
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr!("Operations")).strong().size(theme::TEXT_M).color(pal.text));
            if n > 1 {
                ui.label(small(trf!("{n} jobs"), pal.muted));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if n > 1 {
                    let r = mini_button(ui, tr!("Cancel all"));
                    regs.push((r.rect, Action::CancelAllOps));
                    if r.clicked() {
                        acts.push(Action::CancelAllOps);
                    }
                }
            });
        });
        for (k, w) in work.into_iter().enumerate() {
            if k > 0 {
                ui.add_space(2.0);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.allocate_ui_with_layout(vec2(230.0, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_min_width(230.0);
                    let t = w.title.clone();
                    ui.add(egui::Label::new(small(w.title, pal.text)).truncate()).on_hover_text(t);
                });
                let text = w.part.map_or(tr!("Counting…").to_owned(), |p| format!("{:.0}%", p * 100.0));
                let width = (ui.available_width() - 250.0).max(80.0);
                labeled_bar(ui, &pal, w.part.unwrap_or(0.0), &text, width, pal.accent);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(a) = w.stop {
                        let r = mini_button(ui, tr!("Stop"));
                        regs.push((r.rect, a.clone()));
                        if r.clicked() {
                            acts.push(a);
                        }
                    }
                    ui.label(small(w.info, pal.muted));
                });
            });
            if !w.current.is_empty() {
                ui.add(egui::Label::new(small(w.current, pal.muted)).truncate());
            }
        }
        // Those that run come before those that wait.
        let mut jobs: Vec<_> = self.ops.jobs.iter().map(|j| (j, j.progress())).collect();
        jobs.sort_by_key(|(_, p)| p.started.is_none());
        for (k, (job, p)) in jobs.into_iter().enumerate().take(5) {
            let paused = job.paused();
            let id = job.id;
            if k > 0 {
                ui.add_space(2.0);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.allocate_ui_with_layout(
                    vec2(230.0, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(230.0);
                        ui.add(egui::Label::new(small(job.title.clone(), pal.text)).truncate());
                    },
                );
                let frac = if p.total_bytes > 0 {
                    p.done_bytes as f32 / p.total_bytes as f32
                } else if let Some((done, total)) = p.freed.and_then(|f| f.done.zip(f.total)).filter(|f| f.1 > 0) {
                    done as f32 / total as f32
                } else if p.total_items > 0 {
                    p.done_items as f32 / p.total_items as f32
                } else {
                    0.0
                };
                let right = 250.0;
                let w = (ui.available_width() - right).max(80.0);
                let text = if p.started.is_none() {
                    tr!("Waiting").to_owned()
                } else if p.scanning {
                    tr!("Counting…").to_owned()
                } else {
                    format!("{:.0}%", frac * 100.0)
                };
                labeled_bar(ui, &pal, frac, &text, w, if paused { pal.faint } else { pal.accent });
                let mut info = String::new();
                if let Some(t0) = p.started {
                    let secs = t0.elapsed().as_secs_f64();
                    if p.total_bytes > 0 && secs > 0.5 && !p.scanning {
                        let rate = p.done_bytes as f64 / secs;
                        if rate > 0.0 {
                            let left = (p.total_bytes - p.done_bytes.min(p.total_bytes)) as f64 / rate;
                            info = trf!(
                                "{}/s · {} left",
                                fs::format_size(rate as u64),
                                if left < 60.0 { format!("{left:.0} s") } else { trf!("{:.0} min", left / 60.0) }
                            );
                        }
                    }
                    match p.freed.map(|f| (f.done, f.total)) {
                        Some((Some(done), Some(total))) if total > 0 => info = trf!("{} of {}", fs::format_size(done), fs::format_size(total)),
                        Some((Some(done), None)) if done > 0 => info = fs::format_size(done),
                        _ => {}
                    }
                    if p.total_items > 1 && info.is_empty() {
                        info = trf!("{} of {}", p.done_items, p.total_items);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let r = mini_button(ui, tr!("Cancel")).on_hover_text(tr!("Stop this operation"));
                    regs.push((r.rect, Action::CancelOp(id)));
                    if r.clicked() {
                        acts.push(Action::CancelOp(id));
                    }
                    if p.started.is_some() {
                        let label = if paused { tr!("Resume") } else { tr!("Pause") };
                        let r = mini_button(ui, label);
                        regs.push((r.rect, Action::PauseOp(id, !paused)));
                        if r.clicked() {
                            acts.push(Action::PauseOp(id, !paused));
                        }
                    }
                    let note = if paused {
                        tr!("Paused").to_owned()
                    } else if p.conflict.is_some() {
                        tr!("Waiting for your answer").to_owned()
                    } else {
                        info
                    };
                    ui.label(small(note, pal.muted));
                });
            });
            if !p.current.is_empty() && p.conflict.is_none() {
                let mut line = Vec::new();
                if let Some(f) = p.freed.filter(|f| f.last.is_some()) {
                    // Also when nothing moves the line has to say so.
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
                    if f.files > 0 || f.all_files.is_some() {
                        line.push(match f.all_files {
                            Some(all) => trf!("{} of {}", f.files, crate::i18n::files(all)),
                            None => crate::i18n::files(f.files),
                        });
                    }
                    let still = f.last.map_or(0, |t| t.elapsed().as_secs());
                    if paused {
                    } else if still >= 10 {
                        line.push(trf!("the drive has not answered for {still} s"));
                    } else if let Some(left) = f.left() {
                        line.push(nearby_ui::time_left(left));
                    }
                }
                if p.checking {
                    line.push(tr!("Checking the copies before the originals are deleted").to_owned());
                }
                line.push(p.current.clone());
                ui.add(egui::Label::new(small(line.join(" · "), pal.muted)).truncate());
            }
            if let Some(c) = &p.conflict {
                // The question itself is an overlay over the window; here
                // only a reminder, with a way back to it if it was put off.
                let name = c.dst.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                ui.horizontal(|ui| {
                    ui.label(small(trf!("\u{201c}{name}\u{201d} already exists"), pal.text));
                    let r = mini_button(ui, tr!("Answer…"));
                    regs.push((r.rect, Action::ShowConflict));
                    if r.clicked() {
                        acts.push(Action::ShowConflict);
                    }
                });
            }
        }
        if n > 5 {
            ui.label(small(trf!("…and {} more waiting", n - 5), pal.muted));
        }
        if acts.iter().any(|a| matches!(a, Action::AnswerConflict(..))) {
            self.conflict_all = false;
        }
        for (r, a) in regs {
            self.ring_reg(Zone::Bottom, r, a);
        }
        self.actions.extend(acts);
    }

    /// The terminal panel: a shell that follows the folder in front.
    fn terminal_panel(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let full = ui.max_rect();
        self.term_rect = Some(full);
        let dir = self.current_dir();
        // Header.
        let head = Rect::from_min_size(full.min, vec2(full.width(), 28.0));
        let mut h = ui.new_child(egui::UiBuilder::new().max_rect(head.shrink2(vec2(10.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        h.label(RichText::new(tr!("Terminal")).size(theme::TEXT_M).strong().color(if self.term_focus { pal.accent } else { pal.text }));
        if let Some(t) = &self.term {
            h.label(RichText::new(t.dir.display().to_string()).size(theme::TEXT_S).color(pal.muted));
        }
        let mut restart = false;
        let mut close = false;
        h.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if mini_button(ui, tr!("Hide")).on_hover_text(trf!("Hide the terminal ({})", self.keymap.label(keymap::Command::Terminal))).clicked() {
                close = true;
            }
            if mini_button(ui, tr!("Restart")).clicked() {
                restart = true;
            }
            ui.checkbox(&mut self.term_follow, RichText::new(tr!("Follow folder")).size(theme::TEXT_S));
        });
        ui.painter().hline(full.x_range(), head.bottom(), Stroke::new(1.0, pal.border));
        let body = Rect::from_min_max(egui::pos2(full.left() + 8.0, head.bottom() + 4.0), full.max - vec2(8.0, 4.0));
        let font = FontId::monospace(13.0);
        let (cw, lh) = ui.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
        let rows = ((body.height() / lh).floor() as u16).max(2);
        let cols = ((body.width() / cw).floor() as u16).max(10);
        if restart {
            self.term = None;
            self.term_error = None;
        }
        if self.term.is_none() && self.term_error.is_none() {
            match crate::terminal::Terminal::spawn(&self.ctx, &dir, rows, cols) {
                Ok(t) => self.term = Some(t),
                Err(e) => self.term_error = Some(e),
            }
        }
        let resp = ui.interact(body, Id::unique("terminal_body"), Sense::click());
        self.ring_reg(Zone::Bottom, body, Action::FocusTerminal);
        if resp.clicked() {
            self.term_focus = true;
            self.ring = None;
            self.side_focus = None;
        }
        let input = std::mem::take(&mut self.term_input);
        let Some(t) = self.term.as_mut() else {
            ui.painter().text(body.left_top(), Align2::LEFT_TOP, trf!("Could not start a shell: {}", self.term_error.clone().unwrap_or_default()), FontId::proportional(theme::TEXT_M), ui.visuals().error_fg_color);
            if close {
                self.show_term = false;
                self.term_focus = false;
            }
            return;
        };
        t.poll();
        t.resize(rows, cols);
        if self.term_follow && !t.exited && t.dir != dir {
            t.cd(&dir);
        }
        if resp.hovered() {
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            if dy.abs() > 0.5 {
                t.scroll((dy / lh).round() as isize);
            }
        }
        let mut respawn = false;
        for ev in input {
            if t.exited {
                if matches!(ev, egui::Event::Key { key: Key::Enter, pressed: true, .. }) {
                    respawn = true;
                }
                continue;
            }
            match ev {
                egui::Event::Text(s) => t.write(s.as_bytes()),
                egui::Event::Paste(s) => t.write(s.replace("\r\n", "\r").replace('\n', "\r").as_bytes()),
                egui::Event::Copy => t.write(&[3]),
                egui::Event::Cut => t.write(&[0x18]),
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    if let Some(b) = crate::terminal::key_bytes(key, modifiers, t.application_cursor()) {
                        t.write(&b);
                    }
                }
                _ => {}
            }
        }
        let fg = if ui.visuals().dark_mode { Color32::from_gray(215) } else { Color32::from_gray(30) };
        t.paint(ui.painter(), body, &font, cw, lh, fg, pal.chrome, self.term_focus.then_some(pal.accent));
        if t.exited {
            ui.painter().text(body.left_bottom() - vec2(0.0, 2.0), Align2::LEFT_BOTTOM, tr!("The shell has ended. Press Enter for a new one."), FontId::proportional(theme::TEXT_S), pal.muted);
        }
        if respawn {
            self.term = None;
        }
        if close {
            self.show_term = false;
            self.term_focus = false;
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        self.moves_window(ui, ui.max_rect().expand2(vec2(12.0, 2.0)));
        let pal = self.pal;
        let cleaning = self.page_open();
        ui.horizontal(|ui| {
            ui.set_height(22.0);
            ui.spacing_mut().item_spacing.x = 14.0;
            let small = |t: String, c: Color32| RichText::new(t).size(theme::TEXT_S).color(c);
            let a = self.active;
            if cleaning {
                ui.label(small(if self.usage.open { tr!("Drive map") } else { tr!("Clean up") }.to_owned(), pal.text));
            } else if let Some(s) = &self.search {
                ui.label(small(trf!("{} items", s.count()), pal.text));
                let n = s.marked_count();
                if n > 0 {
                    let (files, bytes) = s.marked_files();
                    let t = if files > 0 {
                        trf!("{n} selected · {}", fs::format_size(bytes))
                    } else {
                        trf!("{n} selected")
                    };
                    ui.label(small(t, pal.accent));
                }
            } else if let Some(view) = self.column_view(a) {
                let total = view
                    .entries
                    .iter()
                    .filter(|e| self.show_hidden || !e.hidden)
                    .count();
                if view.len() != total {
                    ui.label(small(trf!("{} of {} items", view.len(), total), pal.text));
                } else {
                    ui.label(small(trf!("{} items", view.len()), pal.text));
                }
                let marked = &self.columns[a].marked;
                let (mut n, mut files, mut bytes) = (0usize, 0usize, 0u64);
                for k in 0..view.len() {
                    let e = view.get(k);
                    let sel = if marked.is_empty() {
                        view.sel_pos == Some(k)
                    } else {
                        marked.contains(&e.path)
                    };
                    if sel {
                        n += 1;
                        if !e.is_dir {
                            files += 1;
                            bytes += e.size;
                        }
                    }
                }
                if n > 0 {
                    let t = if files > 0 {
                        trf!("{n} selected · {}", fs::format_size(bytes))
                    } else {
                        trf!("{n} selected")
                    };
                    ui.label(small(t, pal.accent));
                }
            } else {
                ui.spinner();
                ui.label(small(tr!("Loading…").to_owned(), pal.muted));
            }
            if self.selection_mode {
                let t = if ui.available_width() > 400.0 { tr!("SELECTION MODE · Space marks · Esc ends") } else { tr!("SELECTION MODE") };
                let r = ui.add(
                    egui::Button::new(small(t.to_owned(), pal.accent))
                        .fill(pal.tint(0.16))
                        .corner_radius(4.0),
                );
                self.ring_reg(Zone::Bottom, r.rect, Action::ToggleSelectionMode);
                if r.clicked() {
                    self.actions.push(Action::ToggleSelectionMode);
                }
            }
            let filter = self.columns[a].filter.clone();
            if !filter.is_empty() && !cleaning {
                ui.label(small(trf!("Filter: {filter}  (Esc clears)"), pal.text));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // The logo, in the accent color; hover shows the version.
                let (lr, lresp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                crate::logo::paint(ui.painter(), lr, self.look, pal.accent);
                lresp.on_hover_text(format!("CircleBack {}", env!("CARGO_PKG_VERSION")));
                if let Some((text, click)) = self.updater.badge() {
                    if click {
                        let r = ui
                            .add(egui::Button::new(small(text, pal.accent)).fill(pal.tint(0.16)).corner_radius(4.0))
                            .on_hover_text(tr!("Download and install the new version from GitHub. Right-click: what's new, or later"));
                        self.ring_reg(Zone::Bottom, r.rect, Action::UpdateNow);
                        if r.clicked() {
                            self.actions.push(Action::UpdateNow);
                        }
                        r.context_menu(|ui| {
                            if ui.button(tr!("What's new")).clicked() {
                                if let Some(rel) = self.updater.release() {
                                    let _ = open::that_detached(&rel.page);
                                }
                                ui.close();
                            }
                            if ui.button(tr!("Later")).clicked() {
                                self.updater.dismiss();
                                ui.close();
                            }
                        });
                    } else {
                        ui.label(small(text, pal.accent));
                    }
                }
                self.sorted_badge(ui);
                ui.label(small(
                    match self.view {
                        _ if cleaning => "",
                        _ if self.at_overview() => tr!("Drives"),
                        ViewMode::Columns => tr!("Columns"),
                        ViewMode::Details => tr!("Details"),
                        ViewMode::Grid => tr!("Thumbnails"),
                    }
                    .to_owned(),
                    pal.muted,
                ));
                // In a narrow window a message comes before the free space.
                let message = self.status.as_ref().filter(|_| self.ops.jobs.is_empty() || self.status != self.old_status);
                let width = |ui: &Ui, t: &str| {
                    ui.painter().layout_no_wrap(t.to_owned(), FontId::proportional(theme::TEXT_S), pal.muted).size().x + 14.0
                };
                let room = ui.available_width() - message.map_or(0.0, |(m, _)| width(ui, m));
                let dir = self.current_dir();
                if let Some(root) = Drives::root_of(&dir) {
                    self.drives.refresh(std::slice::from_ref(&root));
                    if let Some(d) = self.drives.get(&root) {
                        let free = trf!(
                            "{} {} free of {}",
                            fs::display_name(&root),
                            fs::format_size(d.free),
                            fs::format_size(d.total)
                        );
                        if width(ui, &free) <= room {
                            ui.label(small(free, pal.muted));
                        }
                    }
                }
                // While something runs, only what came up since it started.
                if let Some((msg, err)) = message {
                    let color = if *err { ui.visuals().error_fg_color } else { pal.muted };
                    ui.add(egui::Label::new(small(msg.clone(), color)).truncate());
                }
            });
        });
    }

    /// Function-key bar of the split view.
    fn fkey_bar(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let right = self.pane == 0;
        use keymap::Command as C;
        let km = &self.keymap;
        // Prefer a function key, as on the classic F-key bar.
        let key = |c: C| {
            let ks = km.keys(c);
            ks.iter()
                .find(|k| !k.ctrl && !k.alt && !k.shift)
                .or(ks.first())
                .map(|k| k.label())
                .unwrap_or_default()
        };
        let keys = [
            (key(C::Rename), tr!("Rename").to_owned(), Action::Rename),
            (key(C::Compare), if self.compare.is_some() { tr!("Stop comparing").to_owned() } else { tr!("Compare").to_owned() }, Action::Compare),
            (key(C::CopyToOther), if right { trf!("Copy to right") } else { trf!("Copy to left") }, Action::CopyToOther { mv: false }),
            (key(C::MoveToOther), if right { trf!("Move to right") } else { trf!("Move to left") }, Action::CopyToOther { mv: true }),
            (key(C::NewFolder), tr!("New folder").to_owned(), Action::NewFolder(self.current_dir())),
            (key(C::Delete), tr!("Delete").to_owned(), Action::Delete { permanent: false }),
            (tr!("Tab").to_owned(), tr!("Switch pane").to_owned(), Action::FocusPane(1 - self.pane)),
        ];
        let n = keys.len() as f32;
        let full = ui.available_rect_before_wrap();
        let gap = 4.0;
        let w = (full.width() - gap * (n - 1.0)) / n;
        for (k, (key, label, act)) in keys.into_iter().enumerate() {
            let r = Rect::from_min_size(
                egui::pos2(full.left() + k as f32 * (w + gap), full.top()),
                vec2(w, 26.0),
            );
            let resp = ui.interact(r, ui.scope_id().with(("fkey", k)), Sense::click());
            self.ring_reg(Zone::Bottom, r, act.clone());
            ui.painter().rect_filled(
                r,
                5.0,
                if resp.hovered() { pal.hover_solid() } else { pal.chrome },
            );
            if matches!(act, Action::Compare) {
                self.news.place(ui, &pal, Spot::Compare, &resp, false);
            }
            let g1 = ui.painter().layout_no_wrap(key, FontId::proportional(theme::TEXT_S), pal.accent);
            let mut job = egui::text::LayoutJob::simple_singleline(label, FontId::proportional(theme::TEXT_S), pal.text);
            job.wrap = egui::text::TextWrapping::truncate_at_width((w - g1.size().x - 16.0).max(0.0));
            let g2 = ui.painter().layout_job(job);
            let total = g1.size().x + 8.0 + g2.size().x;
            let x0 = r.center().x - total / 2.0;
            let y = r.center().y - g1.size().y / 2.0;
            let w1 = g1.size().x;
            ui.painter().galley(egui::pos2(x0, y), g1, pal.accent);
            ui.painter().galley(egui::pos2(x0 + w1 + 8.0, y), g2, pal.text);
            if resp.clicked() {
                self.actions.push(act);
            }
        }
        ui.advance_cursor_after_rect(Rect::from_min_size(full.min, vec2(full.width(), 26.0)));
    }

    /// The right-hand pane: preview of the selected item, or a summary.
    /// Keys while the full-screen preview is open: it follows the selection.
    fn quick_look_keys(&mut self, ctx: &egui::Context) {
        let keys = self.keymap.clone();
        let (mut close, mut open, mut step) = (false, false, 0isize);
        ctx.input_mut(|i| {
            close = keys.pressed(i, keymap::Command::QuickLook)
                || i.consume_key(Modifiers::NONE, Key::Escape)
                || i.consume_key(Modifiers::NONE, Key::Space);
            open = i.consume_key(Modifiers::NONE, Key::Enter);
            for (k, d) in [
                (Key::ArrowDown, 1),
                (Key::ArrowRight, 1),
                (Key::ArrowUp, -1),
                (Key::ArrowLeft, -1),
            ] {
                if i.consume_key(Modifiers::NONE, k) {
                    step += d;
                }
            }
            // Leave nothing behind for the filter.
            i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
        });
        if close {
            self.quick_look = None;
            return;
        }
        if open {
            if let Some(q) = self.quick_look.take() {
                if q.entry.is_dir {
                    self.navigate(&q.entry.path, true);
                } else {
                    self.open_file(&q.entry.path);
                }
            }
            return;
        }
        if step != 0 {
            if self.cleanup.open {
                self.cleanup_step(step);
            } else if self.usage.open {
                self.usage_step(step);
            } else if let Some(s) = self.search.as_mut() {
                s.step(step);
            } else {
                self.move_selection(step);
            }
        }
    }

    fn quick_look_overlay(&mut self, ctx: &egui::Context) {
        if self.quick_look.is_none() {
            return;
        }
        // Follow the selection.
        match self.focused_entry() {
            Some(e) if self.quick_look.as_ref().is_some_and(|q| q.path() != e.path) => {
                self.quick_look = Some(QuickLook::new(ctx, &e));
            }
            None => {
                self.quick_look = None;
                return;
            }
            _ => {}
        }
        let pal = self.pal;
        let hint = trf!(
            "Up/Down next  ·  Enter open  ·  {} or Esc close",
            self.keymap.label(keymap::Command::QuickLook)
        );
        if let Some(q) = self.quick_look.as_mut() {
            if q.show(ctx, &pal, &hint) {
                self.quick_look = None;
            }
        }
    }

    /// Settings of the look in use.
    fn prefs(&self) -> LookPrefs {
        self.looks[self.look.index()]
    }

    /// Install the colors of the look in use (fonts follow on the next frame).
    fn restyle(&mut self) {
        let p = self.prefs();
        theme::apply(&self.ctx, self.look, &p);
        self.ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(system_theme(p.mode)));
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let Some(st) = self.settings.as_mut() else {
            return;
        };
        let pal = self.pal;
        let mut open = true;
        let mut acts: Vec<Box<dyn FnOnce(&mut Keymap)>> = Vec::new();
        let mut msg: Option<(String, bool)> = None;
        let screen = ctx.content_rect();
        let mut g = General {
            sort_global: self.sort_global,
            folders_first: !self.sort.mix_folders,
            list_thumbs: self.list_thumbs,
            thumb_size: self.thumb_size,
            row_h: self.row_h,
            show_hidden: self.show_hidden,
            git: self.git.enabled,
            search_new_tab: self.search_new_tab,
            term_follow: self.term_follow,
            custom_titlebar: self.custom_titlebar,
            buttons_left: self.buttons_left,
            ask_to_run: !self.run_without_asking,
            bin: crate::drivebin::ON.load(std::sync::atomic::Ordering::Relaxed),
            check_moves: crate::copy::CHECK_MOVES.load(std::sync::atomic::Ordering::Relaxed),
            bin_days: self.bins.days,
            language: self.language,
        };
        let mut tb = self.toolbar.clone();
        let mut ab = self.action_bar;
        let mut lk = self.look;
        let mut lks = self.looks;
        let mut rules = self.rules.clone();
        let buttons_left = self.buttons_left;
        egui::Window::new(tr!("Settings"))
            .id(Id::unique("settings_window"))
            .title_bar(false)
            .collapsible(false)
            .resizable(true)
            .frame(
                egui::Frame::window(&ctx.global_style()).fill(pal.chrome)
                    .inner_margin(egui::Margin::symmetric(theme::SP_XL as i8, theme::SP_L as i8)),
            )
            .default_size(vec2(680.0, (screen.height() - 120.0).min(640.0)))
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                // Our own title row, so the X reacts to the mouse.
                // The X sits on the side chosen for the window buttons.
                ui.horizontal(|ui| {
                    if buttons_left {
                        if close_x(ui, &pal).on_hover_text(tr!("Close (Esc)")).clicked() {
                            open = false;
                        }
                        ui.add_space(theme::SP_XS);
                    }
                    ui.label(RichText::new(tr!("Settings")).size(theme::TEXT_XL).strong().color(pal.text));
                    if !buttons_left {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if close_x(ui, &pal).on_hover_text(tr!("Close (Esc)")).clicked() {
                                open = false;
                            }
                        });
                    }
                });
                ui.spacing_mut().interact_size.y = 24.0;
                ui.spacing_mut().item_spacing.y = 6.0;
                // Same size on every page, so the window doesn't jump around.
                ui.set_min_size(vec2(620.0, (screen.height() - 180.0).clamp(320.0, 560.0)));
                ui.add_space(theme::SP_M);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SP_XS;
                    ui.spacing_mut().button_padding = vec2(theme::SP_M, 5.0);
                    for (p, label) in [
                        (SettingsPage::General, tr!("General")),
                        (SettingsPage::Search, tr!("Search")),
                        (SettingsPage::Appearance, tr!("Design")),
                        (SettingsPage::Toolbar, tr!("Top bar")),
                        (SettingsPage::Rules, tr!("Folder rules")),
                        (SettingsPage::Keys, tr!("Shortcuts")),
                        (SettingsPage::Help, tr!("Help and guide")),
                    ] {
                        let r = ui.selectable_label(st.page == p, label).on_hover_text(tr!("Ctrl+Tab switches pages"));
                        if p == SettingsPage::Rules {
                            self.news.place(ui, &pal, Spot::RulesTab, &r, false);
                        }
                        if r.clicked() {
                            st.page = p;
                            st.capture = None;
                        }
                    }
                });
                if st.capture.is_none() && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Tab)) {
                    st.page = match st.page {
                        SettingsPage::General => SettingsPage::Search,
                        SettingsPage::Search => SettingsPage::Appearance,
                        SettingsPage::Appearance => SettingsPage::Toolbar,
                        SettingsPage::Toolbar => SettingsPage::Rules,
                        SettingsPage::Rules => SettingsPage::Keys,
                        SettingsPage::Keys => SettingsPage::Help,
                        SettingsPage::Help => SettingsPage::General,
                    };
                }
                ui.add_space(theme::SP_S);
                ui.separator();
                ui.add_space(theme::SP_M);
                if st.page == SettingsPage::Toolbar {
                    toolbar_page(ui, &pal, &mut tb, &mut st.tb_drag, &mut st.tb_sel, &mut ab);
                    return;
                }
                if st.page == SettingsPage::Appearance {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.set_max_width(620.0);
                        appearance_page(ui, &pal, &mut lk, &mut lks);
                        ui.add_space(theme::SP_L);
                    });
                    return;
                }
                if st.page == SettingsPage::General {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.set_max_width(620.0);
                        update_section(ui, &pal, &mut self.updater);
                        if cfg!(windows) {
                            install_section(ui, &pal, &mut msg);
                        }
                        if cfg!(any(windows, target_os = "linux")) {
                            default_fm_section(ui, &pal, &mut st.default_fm, &mut msg);
                        }
                        general_page(ui, &pal, &mut g);
                        ui.add_space(theme::SP_L);
                    });
                    return;
                }
                if st.page == SettingsPage::Search {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.set_max_width(620.0);
                        search_list_ui::page(ui, &pal);
                        ui.add_space(theme::SP_L);
                    });
                    return;
                }
                if st.page == SettingsPage::Rules {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.set_max_width(620.0);
                        let problem = self.organizer.problem();
                        rules_ui::page(ui, &pal, &mut st.rules, &mut rules, problem, !self.auto_undo.is_empty(), &mut self.actions);
                        ui.add_space(theme::SP_L);
                    });
                    return;
                }
                if st.page == SettingsPage::Help {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.set_max_width(620.0);
                        set_heading(ui, tr!("CircleBack user guide"));
                        ui.add(egui::Label::new(
                            tr!("A full tour with screenshots: columns and the details layout, \
                             search and filters, split view, tabs and saved views, previews, \
                             sorting, folder colors and every keyboard shortcut."),
                        ).wrap());
                        ui.add_space(theme::SP_S);
                        ui.horizontal(|ui| {
                            if ui.button(tr!("Open the user guide")).clicked() {
                                self.actions.push(Action::OpenGuide);
                            }
                            ui.add_space(theme::SP_S);
                            if ui.link(tr!("Online version (GitHub)")).clicked() {
                                let _ = open::that_detached(GUIDE_URL);
                            }
                        });
                        set_hint(ui, &pal, tr!("The guide is built into CircleBack and opens in your browser, no internet needed."));
                        ui.add_space(theme::SP_S);
                        if ui.button(tr!("See what's new and where it is")).clicked() {
                            self.actions.push(Action::WhatsNew);
                        }
                        set_heading(ui, tr!("Quick tips"));
                        ui.spacing_mut().item_spacing.y = theme::SP_XS + 2.0;
                        for t in [
                            tr!("Ctrl+K opens the command palette: every action, sort, filter, place and setting, searchable."),
                            tr!("Left closes the open folder; Left in the first column moves to the sidebar (Up/Down, Enter)."),
                            tr!("Start typing in any folder to filter it; Enter then searches all subfolders."),
                            tr!("Search everywhere (Ctrl+Shift+F by default) looks through your whole computer, starting with your own folders."),
                            tr!("Space shows the selected file full screen (images, PDFs, text). Up/Down flips through files."),
                            tr!("Filters: type ext:pdf, size:>10MB, date:today or type:image in the search box."),
                            tr!("Sort by a field, then Shift+click another column title to sort within it."),
                            tr!("Ctrl+Tab and Ctrl+Shift+Tab move between tabs; Ctrl+T opens one, Ctrl+W closes it."),
                            tr!("Right-click a folder for Folder color, Compress to ZIP, Open in Terminal and more."),
                        ] {
                            ui.horizontal_top(|ui| {
                                ui.label(RichText::new("•").color(pal.accent));
                                ui.add(egui::Label::new(t).wrap());
                            });
                        }
                        set_heading(ui, tr!("About"));
                        ui.label(RichText::new(format!("CircleBack {}", env!("CARGO_PKG_VERSION"))).color(pal.muted));
                        ui.add_space(theme::SP_L);
                    });
                    return;
                }
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.filter)
                            .hint_text(tr!("Find a command or key"))
                            .desired_width(240.0),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(tr!("Reset all")).clicked() {
                            acts.push(Box::new(|k: &mut Keymap| k.reset_all()));
                        }
                    });
                });
                ui.label(
                    RichText::new(tr!("Click + to add a key, click a key to remove it."))
                        .small()
                        .color(pal.muted),
                );
                ui.add_space(theme::SP_XS);
                let q = st.filter.to_lowercase();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Grid::new("shortcuts")
                            .num_columns(3)
                            .spacing(vec2(12.0, 6.0))
                            .striped(true)
                            .show(ui, |ui| {
                                for c in keymap::Command::ALL {
                                    let keys = self.keymap.keys(c).to_vec();
                                    let text = format!(
                                        "{} {}",
                                        c.label().to_lowercase(),
                                        keys.iter().map(|k| k.label().to_lowercase()).collect::<Vec<_>>().join(" ")
                                    );
                                    if !q.is_empty() && !text.contains(&q) {
                                        continue;
                                    }
                                    ui.label(c.label());
                                    ui.horizontal(|ui| {
                                        for k in keys {
                                            if ui
                                                .add(egui::Button::new(RichText::new(k.label()).monospace()))
                                                .on_hover_text(tr!("Click to remove"))
                                                .clicked()
                                            {
                                                acts.push(Box::new(move |m: &mut Keymap| m.unbind(c, k)));
                                            }
                                        }
                                        if st.capture == Some(c) {
                                            ui.label(
                                                RichText::new(tr!("Press a key…  (Esc cancels)"))
                                                    .color(pal.accent),
                                            );
                                        } else if mini_button(ui, "+").on_hover_text(tr!("Add a key")).clicked() {
                                            st.capture = Some(c);
                                        }
                                    });
                                    if self.keymap.is_default(c) {
                                        ui.label("");
                                    } else if mini_button(ui, tr!("Reset")).clicked() {
                                        acts.push(Box::new(move |m: &mut Keymap| m.reset(c)));
                                    }
                                    ui.end_row();
                                }
                            });
                        ui.add_space(theme::SP_M);
                        ui.label(RichText::new(tr!("Fixed keys")).strong());
                        egui::Grid::new("fixed_keys")
                            .num_columns(2)
                            .spacing(vec2(12.0, 4.0))
                            .show(ui, |ui| {
                                for (k, what) in keymap::fixed() {
                                    ui.label(RichText::new(k).monospace().color(pal.muted));
                                    ui.label(RichText::new(what).color(pal.muted));
                                    ui.end_row();
                                }
                            });
                    });
            });
        for a in acts {
            a(&mut self.keymap);
        }
        self.toolbar = normalize_toolbar(&tb);
        self.action_bar = ab;
        if rules != self.rules {
            self.rules = rules;
            self.organizer.set(&self.rules);
        }
        if lk != self.look || lks != self.looks {
            self.look = lk;
            self.looks = lks;
            self.restyle();
        }
        if g.sort_global != self.sort_global {
            self.apply(Action::SetSortGlobal(g.sort_global));
        }
        self.list_thumbs = g.list_thumbs;
        self.thumb_size = g.thumb_size.clamp(MIN_THUMB, MAX_THUMB).round();
        self.row_h = g.row_h.clamp(ROW_H, MAX_ROW_H).round();
        self.show_hidden = g.show_hidden;
        self.git.enabled = g.git;
        self.search_new_tab = g.search_new_tab;
        self.term_follow = g.term_follow;
        if g.folders_first == self.sort.mix_folders {
            self.sort.mix_folders = !g.folders_first;
        }
        self.custom_titlebar = g.custom_titlebar;
        self.buttons_left = g.buttons_left;
        self.run_without_asking = !g.ask_to_run;
        crate::drivebin::ON.store(g.bin, std::sync::atomic::Ordering::Relaxed);
        crate::copy::CHECK_MOVES.store(g.check_moves, std::sync::atomic::Ordering::Relaxed);
        self.bins.set_days(g.bin_days);
        if g.language != self.language {
            self.set_language(g.language);
        }
        if let Some(m) = msg {
            self.status = Some(m);
        }
        if !open {
            self.settings = None;
        }
    }

    /// The item the cursor is on: the search result or the active column's selection.
    fn focused_entry(&mut self) -> Option<Entry> {
        if self.cleanup.open {
            return self.cleanup_entry();
        }
        if self.usage.open {
            return self.usage_entry();
        }
        if let Some(s) = &self.search {
            return s.selected().cloned();
        }
        let a = self.active;
        let view = self.column_view(a)?;
        view.sel_pos.map(|p| view.get(p).clone())
    }

    fn preview_pane(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let a = self.active;
        if self.cleanup.open {
            if let Some(e) = self.cleanup_entry() {
                self.preview_entry(ui, e, false);
            }
            return;
        }
        if let Some(s) = self.search.as_ref().filter(|s| s.marked_count() > 0) {
            let (files, bytes) = s.marked_files();
            ui.add_space(theme::SP_M);
            multi_summary(ui, s.marked_count(), files, bytes);
            return;
        }
        if let Some(e) = self.search.as_ref().and_then(|s| s.selected()).cloned() {
            self.preview_entry(ui, e, false);
            return;
        }
        // Right after a delete, not what is selected in the folder behind.
        if self.search.as_ref().is_some_and(|s| s.cursor().is_none()) {
            nothing_selected(ui, &pal);
            return;
        }
        let Some(view) = self.column_view(a) else {
            return;
        };
        let marked = self.columns[a].marked.len();
        if marked > 1 {
            let set = &self.columns[a].marked;
            let (mut files, mut bytes) = (0usize, 0u64);
            for k in 0..view.len() {
                let e = view.get(k);
                if set.contains(&e.path) && !e.is_dir {
                    files += 1;
                    bytes += e.size;
                }
            }
            ui.add_space(theme::SP_M);
            multi_summary(ui, marked, files, bytes);
            return;
        }
        let entry = view.sel_pos.map(|p| view.get(p).clone());
        let Some(e) = entry else {
            nothing_selected(ui, &pal);
            return;
        };
        let at_drives = fs::is_drives(&self.columns[a].dir);
        self.preview_entry(ui, e, at_drives);
    }

    fn preview_entry(&mut self, ui: &mut Ui, e: Entry, at_drives: bool) {
        let pal = self.pal;
        let count = if e.is_dir && !at_drives {
            self.folder_count(&e.path)
        } else {
            None
        };

        // Header: icon, name, kind and size.
        ui.add_space(theme::SP_M);
        ui.horizontal(|ui| {
            ui.add_space(theme::SP_L);
            let (r, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
            let kind = if e.is_dir {
                if at_drives { IconKind::Drive } else { IconKind::Folder }
            } else {
                file_kind(&e.name)
            };
            let custom = e.is_dir && !at_drives && self.custom_folder(&e.path);
            let tex = if custom { None } else { self.icons.get(&e.path, &e.name, e.is_dir, at_drives) };
            match tex {
                Some(tex) => {
                    ui.painter().image(
                        tex,
                        r,
                        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                None if custom => {
                    let (c, g) = self.folder_look(&e.path);
                    theme::paint_folder(ui.painter(), r.shrink(1.0), c, g, false);
                }
                None => paint_icon(ui.painter(), r.shrink(2.0), kind, false),
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.add(
                    egui::Label::new(RichText::new(&e.name).size(theme::TEXT_L).color(pal.text).strong())
                        .truncate(),
                );
                let drive = if at_drives { self.drives.get(&e.path).map(|d| (d.free, d.total)) } else { None };
                let sub = if at_drives {
                    match drive {
                        Some((free, total)) => trf!("Drive · {} free of {}", fs::format_size(free), fs::format_size(total)),
                        None => tr!("Drive").to_owned(),
                    }
                } else if e.is_dir {
                    let mut t = match count {
                        Some(n) => trf!("Folder · {n} items"),
                        None => tr!("Folder").to_owned(),
                    };
                    if let Some(size) = self.folder_size_text(&e) {
                        t.push_str(&format!(" · {size}"));
                    }
                    t
                } else {
                    format!("{} · {}", fs::kind_label(&e), fs::format_size(e.size))
                };
                ui.label(RichText::new(sub).size(theme::TEXT_S).color(pal.muted));
            });
        });
        ui.add_space(theme::SP_M);
        let sep = ui.available_rect_before_wrap();
        ui.painter().hline(sep.x_range(), sep.top(), Stroke::new(1.0, pal.border));

        // Details at the bottom, preview content fills the middle. In info
        // mode (F11) the preview is small and the details get the room.
        let mut rows: Vec<(&'static str, String)> = if at_drives {
            // A drive: how full it is, not dates.
            let mut v = vec![(tr!("Path"), e.path.display().to_string())];
            if let Some(d) = self.drives.get(&e.path) {
                let used = d.total.saturating_sub(d.free);
                let pct = if d.total > 0 { used as f64 * 100.0 / d.total as f64 } else { 0.0 };
                v.push((tr!("Capacity"), fs::format_size(d.total)));
                v.push((tr!("Used"), format!("{} ({pct:.0}%)", fs::format_size(used))));
                v.push((tr!("Free"), fs::format_size(d.free)));
            }
            v
        } else {
            vec![
                (tr!("Modified"), fs::format_time(e.modified)),
                (tr!("Created"), fs::format_time(e.created)),
                (tr!("Location"), e.path.parent().map(|p| p.display().to_string()).unwrap_or_default()),
            ]
        };
        // Empty values (no date known) are left out.
        rows.retain(|r| !r.1.is_empty() && r.1 != "—");
        let mut loading = false;
        if !e.is_dir {
            match self.meta.get(&self.ctx, &e.path, e.modified) {
                Some(f) => rows.splice(0..0, f.iter().cloned()).for_each(drop),
                None => loading = crate::meta::read_kind(&e.path),
            }
        }
        if let Some(m) = self.git.mark(&self.ctx, e.path.parent().unwrap_or(Path::new("")), &e.path) {
            rows.push((tr!("Git"), m.label().to_owned()));
        }
        if self.starred.contains(&e.path) {
            rows.push((tr!("Starred"), tr!("yes").to_owned()));
        }
        let body = ui.available_rect_before_wrap();
        let want = rows.len() as f32 * 19.0 + 26.0 + if loading { 19.0 } else { 0.0 };
        let meta_h = if self.info_mode || e.is_dir {
            (body.height() - if e.is_dir { 0.0 } else { 170.0_f32.min(body.height() * 0.35) }).max(want.min(body.height()))
        } else {
            want.min(body.height() * 0.5)
        };
        let content = Rect::from_min_max(body.min + vec2(14.0, 10.0), body.max - vec2(14.0, meta_h));
        if !e.is_dir && content.height() > 20.0 {
            let mut c = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(content)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            c.set_clip_rect(content);
            self.preview.content(&mut c, &e);
        }
        let meta = Rect::from_min_max(egui::pos2(body.left(), body.bottom() - meta_h), body.max);
        ui.painter().hline(meta.x_range(), meta.top(), Stroke::new(1.0, pal.border));
        let mut m = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(meta.shrink2(vec2(14.0, 10.0)))
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        egui::ScrollArea::vertical().id_salt("preview_meta_scroll").auto_shrink([false, true]).show(&mut m, |ui| {
            egui::Grid::new("preview_meta")
                .num_columns(2)
                .spacing([14.0, 5.0])
                .show(ui, |ui| {
                    for (k, v) in &rows {
                        ui.label(RichText::new(*k).size(theme::TEXT_S).color(pal.muted));
                        ui.add(egui::Label::new(RichText::new(v).size(theme::TEXT_S).color(pal.text)).truncate())
                            .on_hover_text(v);
                        ui.end_row();
                    }
                    if loading {
                        ui.label(RichText::new(tr!("Reading details…")).size(theme::TEXT_S).color(pal.muted));
                        ui.end_row();
                    }
                });
        });
    }

    /// Fields shown in Miller columns. Split panes are narrow: size/count only.
    fn column_fields(&self) -> Vec<Field> {
        if self.split {
            self.miller_fields
                .iter()
                .copied()
                .filter(|f| *f == Field::Size)
                .collect()
        } else {
            self.miller_fields.clone()
        }
    }

    /// Item count of a folder: from its listing when loaded, else counted in
    /// the background.
    fn folder_count(&mut self, p: &Path) -> Option<usize> {
        match self.loader.peek(p) {
            Some(l) if l.error.is_none() => Some(
                l.entries
                    .iter()
                    .filter(|e| self.show_hidden || !e.hidden)
                    .count(),
            ),
            Some(_) => None,
            None => self.counts.get(p),
        }
    }

    /// One pane: Miller columns or the details list.
    fn pane_view(&mut self, ui: &mut Ui) {
        if self.search.is_some() && self.drawing_focused {
            self.search_view(ui);
            return;
        }
        if self.at_overview() {
            self.drives_view(ui);
            return;
        }
        if self.view != ViewMode::Grid && ui.rect_contains_pointer(ui.max_rect()) {
            let z = ui.input(|i| i.zoom_delta());
            if z != 1.0 {
                let h = (self.row_h * z).clamp(ROW_H, MAX_ROW_H);
                self.row_h = if h < ROW_H + 3.0 { ROW_H } else { h };
            }
        }
        match self.view {
            ViewMode::Columns => self.columns_view(ui),
            ViewMode::Details => self.details_view(ui),
            ViewMode::Grid => self.grid_view(ui),
        }
    }

    /// Results of a subfolder search, in place of the columns.
    fn search_view(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, pal.over_sheet());
        let Some(s) = self.search.as_mut() else { return };
        s.poll();
        let progress = search_progress_ui::of(s);
        let global = s.is_global();
        // Header: what is searched, then the sort and group controls.
        let head = Rect::from_min_size(full.min, vec2(full.width(), 62.0));
        if global {
            ui.painter().rect_filled(head, 0.0, pal.tint(0.10));
        }
        ui.painter()
            .hline(head.x_range(), head.bottom() - 0.5, Stroke::new(1.0, pal.divider));
        let where_ = if global {
            tr!("everywhere").to_owned()
        } else {
            trf!("in {}", fs::display_name(&s.root))
        };
        let status = if let Some(t) = &s.title {
            trf!("{t}  ·  {} items", s.count())
        } else if s.done {
            trf!(
                "{} results for “{}” {where_}  ·  {:.2} s",
                s.count(),
                s.query,
                s.elapsed.as_secs_f32()
            )
        } else {
            trf!(
                "Searching {where_} for “{}”…  {} found, {} items checked",
                s.query,
                s.count(),
                s.scanned()
            ) + &progress.as_ref().map(|p| p.short()).unwrap_or_default()
        };
        if let Some(p) = &progress {
            p.line(ui, &pal, head);
        }
        let line1 = Rect::from_min_size(head.min, vec2(head.width(), 30.0));
        let mut x0 = 16.0;
        if global {
            paint_glyph(
                ui.painter(),
                Rect::from_center_size(line1.left_center() + vec2(24.0, 0.0), vec2(15.0, 15.0)),
                Glyph::Search,
                pal.accent,
            );
            x0 = 40.0;
        }
        let used = ui.painter().with_clip_rect(line1).text(
            line1.left_center() + vec2(x0, 0.0),
            Align2::LEFT_CENTER,
            status,
            FontId::proportional(theme::TEXT_M),
            if global { pal.accent } else { pal.text },
        );
        // The keys, where there is room for them.
        let keys = tr!("Up/Down move   Enter go to   Ctrl+Enter open   Ctrl+G groups   Esc close");
        let keys = ui.painter().layout_no_wrap(keys.to_owned(), FontId::proportional(theme::TEXT_S), pal.muted);
        let mut right = line1.right() - 16.0;
        if used.right() + keys.size().x + 60.0 < right {
            right -= keys.size().x;
            ui.painter().galley(egui::pos2(right, line1.center().y - keys.size().y / 2.0), keys, pal.muted);
            right -= 16.0;
        }
        if !s.done {
            ctx_spin(ui, Rect::from_center_size(egui::pos2(right - 7.0, line1.center().y), vec2(14.0, 14.0)));
        }
        // Sort and group chips.
        let line2 = Rect::from_min_max(egui::pos2(head.left() + 12.0, line1.bottom()), head.max - vec2(12.0, 4.0));
        let mut bar = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(line2)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        bar.spacing_mut().item_spacing.x = 4.0;
        // The same buttons as in the other lists.
        let a = self.active;
        let before = self.columns[a].filter.clone();
        list_tools::filter_menu(&mut bar, &pal, &mut self.columns[a].filter, |_, _| {});
        if self.columns[a].filter != before {
            self.search_restart = Some(std::time::Instant::now());
        }
        use crate::search::ResultSort as R;
        if list_tools::sort_menu_button(&mut bar, &pal, &mut s.sort, &R::ALL, R::label, std::mem::take(&mut s.open_sort)) {
            s.rebuild();
        }
        if bar.add(egui::Button::new(tr!("Select all")).min_size(vec2(0.0, 24.0))).clicked() {
            s.select_all();
        }
        bar.add_space(theme::SP_L);
        bar.label(RichText::new(tr!("Group")).size(theme::TEXT_S).color(pal.muted));
        let cur_group = s.group;
        for g in crate::search::Grouping::ALL {
            if chip(&mut bar, &pal, g.label(), g == cur_group).clicked() {
                s.set_order(s.sort.clone(), g);
            }
        }
        let body = Rect::from_min_max(head.left_bottom(), full.max);
        let mut body_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(body)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        if s.rows.is_empty() {
            body_ui.add_space(theme::SP_L);
            match progress {
                Some(p) => p.block(&mut body_ui, &pal),
                None => {
                    body_ui.label(RichText::new(tr!("    No matches")).color(pal.muted));
                }
            }
            return;
        }
        body_ui.spacing_mut().item_spacing.y = 0.0;
        if result_titles(&mut body_ui, &pal, &mut self.result_cols, &mut s.sort, R::label) {
            s.rebuild();
        }
        // Blank space below the results: a click there selects nothing.
        let blank = body_ui.interact(body_ui.available_rect_before_wrap(), body_ui.scope_id().with("results_bg"), Sense::click());
        if blank.clicked() && blank_click(&blank) {
            s.clear_selection();
        }
        let cols = self.result_cols;
        let selection_mode = self.selection_mode;
        let mut sa = egui::ScrollArea::vertical()
            .id_salt(("search_results", s.id))
            .auto_shrink([false, false]);
        if std::mem::take(&mut s.scroll_to_sel) {
            let top = s.sel as f32 * ROW_H;
            if top < s.last_offset {
                sa = sa.vertical_scroll_offset(top);
            } else if top + ROW_H > s.last_offset + s.last_view_h {
                sa = sa.vertical_scroll_offset(top + ROW_H - s.last_view_h);
            }
        }
        let sel = s.cursor();
        let n = s.rows.len();
        let mut clicked: Option<(usize, bool)> = None;
        let out = sa.show_rows(&mut body_ui, ROW_H, n, |ui, range| {
            let s = self.search.as_ref().unwrap();
            for k in range {
                match &s.rows[k] {
                    crate::search::Row::Header(label, count) => {
                        let (rect, _) =
                            ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
                        ui.painter().text(
                            rect.left_bottom() + vec2(16.0, -6.0),
                            Align2::LEFT_BOTTOM,
                            format!("{label}  ·  {count}"),
                            FontId::proportional(theme::TEXT_S),
                            pal.accent,
                        );
                        ui.painter().hline(
                            (rect.left() + 12.0)..=(rect.right() - 12.0),
                            rect.bottom() - 1.0,
                            Stroke::new(1.0, pal.divider),
                        );
                    }
                    crate::search::Row::Item(i) => {
                        let outline = Some(k) == sel && !s.is_marked(*i) && (selection_mode || s.marked_count() > 0);
                        let picked = if outline {
                            Picked::CursorOnly
                        } else if s.is_marked(*i) || Some(k) == sel {
                            Picked::Yes
                        } else {
                            Picked::No
                        };
                        let resp = result_row(ui, &pal, &cols, &s.results[*i], &s.root, picked);
                        if resp.double_clicked() {
                            clicked = Some((k, true));
                        } else if resp.clicked() {
                            clicked = Some((k, false));
                        }
                    }
                }
            }
        });
        if let Some(s) = self.search.as_mut() {
            s.last_offset = out.state.clamped_offset().y;
            s.last_view_h = out.inner_rect.height();
            s.last_view_w = out.inner_rect.width();
        }
        match clicked {
            Some((k, true)) => self.actions.push(Action::RevealResult(k)),
            Some((k, false)) => {
                let m = body_ui.input(|i| i.modifiers);
                if let Some(s) = self.search.as_mut() {
                    s.click(k, list_tools::Click::of(m, self.selection_mode));
                }
            }
            None => {}
        }
    }

    /// Search keys while results are showing. Returns true when handled.
    fn search_keys(&mut self, ctx: &egui::Context) -> bool {
        let keys = self.keymap.clone();
        let Some(s) = self.search.as_mut() else {
            return false;
        };
        // An open menu has the keyboard: Esc closes only that.
        if egui::Popup::is_any_open(ctx) {
            return true;
        }
        let n = s.count();
        let page = ((s.last_view_h / ROW_H) as isize - 1).max(1);
        let selection_mode = self.selection_mode;
        let mut acts = Vec::new();
        let mut typed = String::new();
        ctx.input_mut(|i| {
            let (mut copy, mut cut) = (false, false);
            for ev in &i.events {
                match ev {
                    egui::Event::Text(t) => typed.push_str(t),
                    egui::Event::Copy => copy = true,
                    egui::Event::Cut => cut = true,
                    _ => {}
                }
            }
            // The search box gets it from here, not once more from the event.
            i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
            copy |= i.consume_key(Modifiers::COMMAND, Key::C);
            cut |= i.consume_key(Modifiers::COMMAND, Key::X);
            if copy {
                acts.push(Action::Copy);
            }
            if cut {
                acts.push(Action::Cut);
            }
            for (key, step) in [
                (Key::ArrowDown, 1),
                (Key::ArrowUp, -1),
                (Key::PageDown, page),
                (Key::PageUp, -page),
                (Key::Home, isize::MIN),
                (Key::End, isize::MAX),
            ] {
                if i.consume_key(Modifiers::SHIFT, key) && n > 0 {
                    s.step_range(step);
                }
                if i.consume_key(Modifiers::NONE, key) && n > 0 {
                    if selection_mode {
                        s.step_cursor(step);
                    } else {
                        s.step(step);
                    }
                }
            }
            // The sort keys sort the results; Ctrl+G cycles the groups.
            use keymap::Command as C;
            for (cmd, k) in [
                (C::SortName, crate::search::ResultSort::Name),
                (C::SortDate, crate::search::ResultSort::Modified),
                (C::SortType, crate::search::ResultSort::Kind),
                (C::SortSize, crate::search::ResultSort::Size),
            ] {
                if keys.pressed(i, cmd) {
                    s.sort_by(k, false);
                }
            }
            if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Num0) {
                s.sort_by(crate::search::ResultSort::Best, false);
            }
            if i.consume_key(Modifiers::COMMAND, Key::G) {
                let g = s.group.next();
                s.set_order(s.sort.clone(), g);
            }
            if i.consume_key(Modifiers::COMMAND, Key::Enter) {
                acts.extend(s.cursor().map(Action::OpenResult));
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                acts.extend(s.cursor().map(Action::RevealResult));
            }
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                acts.push(if selection_mode {
                    Action::ToggleSelectionMode
                } else if s.is_narrowed() {
                    s.narrow("");
                    Action::ClearFilter
                } else {
                    Action::CloseSearch
                });
            }
            if i.consume_key(Modifiers::NONE, Key::Backspace) {
                acts.push(Action::FocusSearch);
            }
        });
        let typed: String = typed.chars().filter(|c| !c.is_control()).collect();
        if !typed.is_empty() {
            let a = self.active;
            self.columns[a].filter.push_str(&typed);
            self.search_restart = Some(std::time::Instant::now());
            self.focus_search = true;
            self.search_caret_end = true;
        }
        for a in acts {
            self.apply(a);
        }
        true
    }

    fn split_view(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let full = ui.available_rect_before_wrap();
        if !pal.glass() {
            ui.painter().rect_filled(full, 0.0, pal.tabbar);
        }
        let gap = 6.0;
        let inner = full.shrink(gap);
        let w = (inner.width() - gap) / 2.0;
        for k in 0..2 {
            let r = Rect::from_min_size(
                egui::pos2(inner.left() + k as f32 * (w + gap), inner.top()),
                vec2(w, inner.height()),
            );
            let focused = k == self.pane;
            if !focused {
                self.swap_other();
            }
            self.drawing_focused = focused;
            let before = self.actions.len();
            if pal.glass() {
                ui.painter().rect_stroke(r, 6.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
            } else {
                ui.painter().rect_filled(r, 6.0, pal.bg);
            }

            // Pane header: its folder path.
            let head = Rect::from_min_size(r.min, vec2(r.width(), 30.0));
            ui.painter().rect_filled(
                head,
                egui::CornerRadius {
                    nw: 6,
                    ne: 6,
                    sw: 0,
                    se: 0,
                },
                if pal.glass() { pal.pane } else { pal.chrome },
            );
            ui.painter().hline(head.x_range(), head.bottom(), Stroke::new(1.0, pal.border));
            let path = self.current_dir();
            let label = if fs::is_root(&path) {
                fs::display_name(&path)
            } else {
                path.display().to_string()
            };
            ui.painter()
                .with_clip_rect(head.shrink2(vec2(10.0, 0.0)))
                .text(
                    head.left_center() + vec2(12.0, 0.0),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::proportional(theme::TEXT_S),
                    if focused { pal.text } else { pal.muted },
                );
            let hr = ui.interact(head, ui.scope_id().with(("pane_head", k)), Sense::click());
            if hr.clicked() && !focused {
                self.actions.push(Action::Navigate(path.clone()));
            }

            let body = Rect::from_min_max(head.left_bottom() + vec2(0.0, 1.0), r.max);
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(body)
                    .id_salt(("pane", k))
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            child.set_clip_rect(body);
            self.pane_view(&mut child);
            ui.painter().rect_stroke(
                r,
                6.0,
                if focused {
                    Stroke::new(1.5, pal.accent)
                } else {
                    Stroke::new(1.0, pal.border)
                },
                egui::StrokeKind::Inside,
            );
            if !focused {
                self.swap_other();
                // Anything done in the other pane first moves focus there.
                if self.actions.len() > before {
                    self.actions.insert(before, Action::FocusPane(k));
                } else if ui.input(|i| i.pointer.primary_clicked())
                    && ui.rect_contains_pointer(r)
                {
                    self.actions.push(Action::FocusPane(k));
                }
            }
        }
        self.drawing_focused = true;
    }

    fn columns_view(&mut self, ui: &mut Ui) {
        let mut scroll_to_active = std::mem::take(&mut self.scroll_columns_to_active);
        let area_w = ui.available_width();
        if (area_w - self.miller_area_w).abs() > 0.5 {
            self.miller_area_w = area_w;
            scroll_to_active = true;
        }
        // The active column and the folder open next to it.
        let last_wanted = (self.active + 1).min(self.columns.len() - 1);
        let listed = (self.active..=last_wanted).all(|i| self.loader.peek(&self.columns[i].dir).is_some());
        if scroll_to_active {
            self.scroll_columns_when_listed = !listed;
        } else if listed && std::mem::take(&mut self.scroll_columns_when_listed) {
            scroll_to_active = true;
        }
        let mut active_rect = None;
        let mut open_rect = None;
        let n = self.columns.len();
        let height = ui.available_height();
        let auto_w = if self.split {
            // Half-width panes: whole columns that exactly fill the pane.
            let vw = ui.available_width();
            vw / (vw / 220.0).floor().max(1.0)
        } else if self.miller_w > 0.0 {
            self.miller_w
        } else {
            COL_W + self.miller_fields.iter().map(|f| f.width(true)).sum::<f32>()
        };
        // Narrow window: the two share the space, so the folder picked in the
        // active column can always be entered.
        let pair = (!self.split && last_wanted > self.active).then(|| {
            let ctx = ui.ctx().clone();
            let set = self.miller_w > 0.0 || self.own_col_w(self.active).is_some();
            let a = self.wanted_col_w(&ctx, self.active, auto_w);
            let b = self.wanted_col_w(&ctx, last_wanted, auto_w);
            let (pa, pb) = share_width(a, set, b, area_w);
            ((pa, pa < a), (pb, pb < b))
        });
        egui::ScrollArea::horizontal()
            .id_salt("miller")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for i in 0..n {
                        // A rubber band can close the columns after it.
                        if i >= self.columns.len() {
                            break;
                        }
                        let (col_w, squeezed) = match pair {
                            Some((a, _)) if i == self.active => a,
                            Some((_, b)) if i == last_wanted => b,
                            _ => {
                                let ctx = ui.ctx().clone();
                                (self.wanted_col_w(&ctx, i, auto_w), false)
                            }
                        };
                        let (rect, _) = ui.allocate_exact_size(vec2(col_w, height), Sense::hover());
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect)
                                .id_salt(("col", i))
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        self.column_squeezed = squeezed;
                        self.draw_column(&mut child, i, rect);
                        // Drag the divider to resize: this column, or all
                        // of them with Shift. Double-click: back to automatic.
                        let grip = Rect::from_x_y_ranges(rect.right() - 5.0..=rect.right() + 1.0, rect.y_range());
                        let g = ui.interact(grip, ui.scope_id().with(("col_grip", i)), Sense::click_and_drag());
                        let hot = g.hovered() || g.dragged();
                        if hot {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        }
                        if g.drag_started() {
                            self.col_drag = Some((i, col_w));
                        }
                        if g.dragged() {
                            if let Some((k, start)) = self.col_drag.filter(|d| d.0 == i) {
                                let dx = ui.input(|inp| inp.pointer.press_origin().zip(inp.pointer.latest_pos()).map(|(a, b)| b.x - a.x)).unwrap_or(0.0);
                                let w = (start + dx).clamp(MIN_COL_W, MAX_COL_W).round();
                                if ui.input(|inp| inp.modifiers.shift) && !self.split {
                                    self.miller_w = w;
                                    self.col_w.clear();
                                } else {
                                    self.set_col_w(k, Some(w));
                                }
                            }
                        }
                        if g.drag_stopped() {
                            self.col_drag = None;
                        }
                        if g.double_clicked() {
                            let all = ui.input(|inp| inp.modifiers.shift);
                            let ctx = ui.ctx().clone();
                            let cols: Vec<usize> = if all { (0..self.columns.len()).collect() } else { vec![i] };
                            for k in cols {
                                if let Some(w) = self.fit_col_w(&ctx, k, true) {
                                    self.set_col_w(k, Some(w));
                                }
                            }
                        }
                        let g = g.on_hover_text(tr!("Drag to resize · Shift+drag: all columns · Double-click: fit to content (Shift: all)"));
                        let _ = g;
                        ui.painter().vline(
                            rect.right(),
                            rect.y_range(),
                            Stroke::new(if hot { 2.0 } else { self.pal.rule }, if hot { self.pal.accent } else { self.pal.divider }),
                        );
                        if scroll_to_active {
                            if self.split {
                                // Columns fill the pane exactly: align the last
                                // one to the right edge so none is cut in half.
                                if i == n - 1 {
                                    ui.scroll_to_rect(rect, Some(egui::Align::Max));
                                }
                            } else {
                                if i == self.active {
                                    active_rect = Some(rect);
                                }
                                if i == last_wanted {
                                    open_rect = Some(rect);
                                }
                            }
                        }
                    }
                    if let (Some(a), Some(b)) = (active_rect, open_rect) {
                        let both = a.union(b);
                        if both.width() <= area_w + 0.5 {
                            ui.scroll_to_rect(both, None);
                        } else {
                            // No room for both even when shared: the open
                            // folder wins, from its left edge if it is wider
                            // than the window.
                            let align = if b.width() > area_w { egui::Align::Min } else { egui::Align::Max };
                            ui.scroll_to_rect(b, Some(align));
                        }
                    }
                });
            });
    }

    /// Glass: a column at the end of the sheet follows its round bottom corners.
    fn sheet_corners(&self, col: Rect) -> egui::CornerRadius {
        let mut c = egui::CornerRadius::ZERO;
        if self.pal.glass() && !self.split && self.pal.gap > 0.0 {
            let r = self.pal.r_tile().round() as u8;
            c.sw = if col.left() <= self.sheet.left() + 1.0 { r } else { 0 };
            c.se = if col.right() >= self.sheet.right() - 1.0 { r } else { 0 };
        }
        c
    }

    fn draw_column(&mut self, ui: &mut Ui, i: usize, rect: Rect) {
        let pal = self.pal;
        let is_active = i == self.active;
        let focused = is_active && self.drawing_focused;
        let painter = ui.painter().clone();
        painter.rect_filled(rect.intersect(ui.clip_rect()), self.sheet_corners(rect), if focused { pal.focus_bg } else { pal.over_sheet() });
        // The focus outline goes on first, so an empty, loading or failed
        // column shows it too (those return early below).
        // Glass marks the column by its lighter sheet, so it only needs the
        // outline while no row is selected.
        if focused && !(pal.glass() && self.columns[i].selected.is_some()) {
            painter.rect_stroke(
                rect.shrink(0.5),
                0.0,
                Stroke::new(1.0, pal.tint(0.55)),
                egui::StrokeKind::Inside,
            );
        }

        // A header only while filtering: the filter text and a clear button.
        let filter = self.columns[i].filter.clone();
        let header_h = if filter.is_empty() { 4.0 } else { 30.0 };
        if !filter.is_empty() {
            let chip = Rect::from_min_size(rect.min + vec2(8.0, 5.0), vec2(rect.width() - 16.0, 22.0));
            painter.rect_filled(chip, 5.0, pal.tint(0.14));
            paint_glyph(
                &painter,
                Rect::from_center_size(chip.left_center() + vec2(12.0, 0.0), vec2(12.0, 12.0)),
                Glyph::Search,
                pal.muted,
            );
            painter.with_clip_rect(Rect::from_min_max(chip.min + vec2(22.0, 0.0), chip.max - vec2(26.0, 0.0))).text(
                chip.left_center() + vec2(24.0, 0.0),
                Align2::LEFT_CENTER,
                &filter,
                FontId::proportional(theme::TEXT_S),
                pal.text,
            );
            let x = Rect::from_center_size(chip.right_center() - vec2(12.0, 0.0), vec2(16.0, 16.0));
            let xr = ui.interact(x, ui.scope_id().with(("clear_filter", i)), Sense::click());
            if xr.hovered() {
                painter.rect_filled(x, 4.0, pal.hover);
            }
            paint_glyph(&painter, x.shrink(3.0), Glyph::Close, if xr.hovered() { pal.text } else { pal.muted });
            if xr.on_hover_text(tr!("Clear filter (Esc)")).clicked() {
                self.actions.push(Action::FocusColumn(i));
                self.actions.push(Action::ClearFilter);
            }
        }

        let body = Rect::from_min_max(rect.min + vec2(0.0, header_h), rect.max);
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
                Stroke::new(1.5, pal.accent),
                egui::StrokeKind::Inside,
            );
        }
        let bg = body_ui.interact(body, body_ui.scope_id().with(("col_bg", i)), Sense::click_and_drag());
        if bg.clicked() {
            self.actions.push(Action::FocusColumn(i));
            if blank_click(&bg) {
                self.actions.push(Action::ClearSelection(i));
            }
        }
        let dir = self.columns[i].dir.clone();
        bg.context_menu(|ui| self.background_menu(ui, &dir));

        let Some(view) = self.column_view(i) else {
            body_ui.add_space(theme::SP_S);
            body_ui.horizontal(|ui| {
                ui.add_space(theme::SP_M);
                ui.spinner();
            });
            return;
        };
        if let Some(err) = &view.error {
            body_ui.add_space(theme::SP_S);
            self.dir_error(&mut body_ui, &dir, err);
            return;
        }
        if view.len() == 0 {
            body_ui.add_space(theme::SP_M);
            body_ui.label(
                RichText::new(if let Some(t) = self.compare_empty(i) {
                    t
                } else if self.columns[i].filter.is_empty() {
                    tr!("    Empty folder")
                } else {
                    tr!("    No matches here.\n    Enter searches subfolders.")
                })
                .color(pal.muted),
            );
            if focused && self.columns[i].filter.is_empty() {
                let nf = self.keymap.label(keymap::Command::NewFolder);
                body_ui.add_space(theme::SP_XS);
                body_ui.horizontal(|ui| {
                    ui.add_space(10.0 - ui.spacing().item_spacing.x);
                    ui.label(
                        RichText::new(trf!("Ctrl+V pastes here · {nf} new folder\nRight-click for more"))
                            .size(theme::TEXT_S)
                            .color(pal.muted),
                    );
                });
            }
            return;
        }

        let lines = Lines { pitch: self.row_h + body_ui.spacing().item_spacing.y, item_h: self.row_h, cols: 1 };
        let salt = ("col_scroll", i);
        // The place in the window is shared by every folder shown there: go by
        // what this column remembers, not by where the last folder was.
        let drawn = scroll_state(&body_ui, salt);
        let from = self.columns[i].last_offset;
        let offset = self.scroll_offset_for(i, view.sel_pos, lines, from, body.height()).or((drawn != from).then_some(from));
        let mut fields = self.column_fields();
        if self.column_squeezed {
            let name_x = if self.row_h > ROW_H + 2.0 { 16.0 + (self.row_h - 8.0) + 10.0 } else { 40.0 };
            let room = rect.width() - name_x - theme::SP_M - 10.0 - ROW_INSET;
            let name = self.columns[i].vis_name_w.unwrap_or(READABLE_NAME_W).min(READABLE_NAME_W);
            drop_fields(&mut fields, room - name);
        }
        // Widest name in this folder: the row packs name, fields and chevron
        // together and leaves any extra width empty at the end.
        // Rows pack to the widest name on screen right now, so a long name
        // further down doesn't push the fields of the visible rows to the edge.
        let mut sa = egui::ScrollArea::vertical()
            .id_salt(salt)
            .auto_shrink([false, false]);
        if let Some(o) = offset {
            sa = sa.vertical_scroll_offset(o);
        }
        // A few blank rows at the end leave room to right-click the folder itself.
        let out = sa.show_rows(&mut body_ui, self.row_h, view.len() + BLANK_ROWS, |ui, range| {
            let font = FontId::proportional(theme::TEXT_M);
            // egui hands over one extra row past the bottom: measure only the
            // rows whose middle is really inside the visible area.
            let clip = ui.clip_rect();
            let top0 = ui.max_rect().top();
            let step = self.row_h + ui.spacing().item_spacing.y;
            let start = range.start;
            let shown: Vec<usize> = (range.start..range.end.min(view.len()))
                .filter(|&k| {
                    let mid = top0 + (k - start) as f32 * step + self.row_h / 2.0;
                    mid > clip.top() && mid < clip.bottom()
                })
                .collect();
            let w = ui.fonts_mut(|f| {
                shown
                    .iter()
                    .map(|&k| f.layout_no_wrap(view.get(k).name.clone(), font.clone(), Color32::WHITE).size().x)
                    .fold(0.0f32, f32::max)
            });
            self.packed_name_w = Some(w);
            self.columns[i].vis_name_w = Some(w);
            for pos in range {
                if pos >= view.len() {
                    break;
                }
                let e = view.get(pos);
                let marked = self.columns[i].marked.contains(&e.path);
                let cursor = view.sel_pos == Some(pos);
                // Selection mode, or a cursor taken out of a multi-selection with
                // Ctrl+click: the cursor is only an outline, so you can
                // see which items are really selected.
                let outline = cursor && ((self.selection_mode && i == self.active) || (!marked && !self.columns[i].marked.is_empty()));
                let selected = marked || (cursor && !outline);
                self.cursor_outline = outline;
                // Nothing selected here, but this folder is still open in the
                // next column: show it as part of the open path.
                let open = !selected && !outline && open_child(&self.columns, i) == Some(e.path.as_path());
                self.draw_row(ui, i, e, selected || open, is_active && !open, true, &fields);
            }
        });
        self.packed_name_w = None;
        self.columns[i].drawn(out.state.clamped_offset().y, out.inner_rect.height(), view.sel_pos, lines);
        let band_right = self.columns[i].vis_name_w.map(|w| {
            let fw: f32 = fields.iter().map(|f| f.width(true)).sum();
            40.0 + w + theme::SP_M + fw + 10.0
        });
        self.rubber_band(&body_ui, &bg, i, body, &view, |k| {
            let right = band_right.unwrap_or(body.width() - ROW_INSET).min(body.width() - ROW_INSET);
            Rect::from_min_max(egui::pos2(ROW_INSET, lines.top(k)), egui::pos2(right, lines.top(k) + lines.item_h))
        });
    }

    /// Rubber-band selection: drag on blank space to select every item the
    /// rectangle touches (Ctrl or Shift adds to the selection). `item` gives an
    /// item's rectangle in the list's own coordinates (x from the body's left,
    /// y from the top of the scrolled content).
    fn rubber_band(&mut self, ui: &Ui, bg: &egui::Response, col: usize, body: Rect, view: &ColView, item: impl Fn(usize) -> Rect) {
        let offset = self.columns[col].last_offset;
        let to_list = |p: egui::Pos2| egui::pos2(p.x - body.left(), p.y - body.top() + offset);
        if bg.drag_started_by(egui::PointerButton::Primary) {
            let Some(origin) = ui.input(|i| i.pointer.press_origin()) else { return };
            let adding = ui.input(|i| i.modifiers.command || i.modifiers.shift);
            let c = &self.columns[col];
            let base = if !adding {
                HashSet::new()
            } else if c.marked.is_empty() {
                c.selected.iter().cloned().collect()
            } else {
                c.marked.clone()
            };
            self.marquee = Some(Marquee { col, start: to_list(origin), base });
        }
        let Some(m) = self.marquee.as_ref().filter(|m| m.col == col) else { return };
        if bg.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
            self.marquee = None;
            self.collapse_single_mark(col);
            return;
        }
        let Some(p) = ui.input(|i| i.pointer.latest_pos()) else { return };
        let band = Rect::from_two_pos(m.start, to_list(p));
        let hits: Vec<usize> = (0..view.len()).filter(|&k| item(k).intersects(band)).collect();
        let mut marked = m.base.clone();
        marked.extend(hits.iter().map(|&k| view.get(k).path.clone()));
        let first = hits.first().map(|&k| view.get(k).path.clone());
        let last = hits.last().map(|&k| view.get(k).path.clone());
        self.active = col;
        let c = &mut self.columns[col];
        c.marked = marked;
        if let Some(l) = last {
            c.selected = Some(l);
            c.anchor = first;
        } else if c.marked.is_empty() {
            c.selected = None;
            c.anchor = None;
            c.gap = None;
        }
        if self.view == ViewMode::Columns && self.columns[col].marked.is_empty() {
            // Nothing touched yet: the same as a click on blank space.
            close_past_child(&mut self.columns, col);
        } else {
            self.columns.truncate(col + 1);
        }
        // Near the top or bottom edge, the list scrolls along.
        let edge = if p.y > body.bottom() - 8.0 {
            (p.y - body.bottom() + 8.0).min(40.0)
        } else if p.y < body.top() + 8.0 {
            (p.y - body.top() - 8.0).max(-40.0)
        } else {
            0.0
        };
        if edge != 0.0 {
            self.columns[col].force_offset = Some((offset + edge * 0.5).max(0.0));
        }
        ui.ctx().request_repaint();
        // The band itself, drawn over the items.
        let screen = band.translate(vec2(body.left(), body.top() - offset)).intersect(body);
        let pal = self.pal;
        let painter = ui.painter().with_clip_rect(body);
        painter.rect_filled(screen, 2.0, pal.accent.gamma_multiply(0.12));
        painter.rect_stroke(screen, 2.0, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
    }

    /// Blank space between the rows of a list.
    fn row_gap(&self) -> f32 {
        self.ctx.global_style().spacing.item_spacing.y
    }

    /// The offset to scroll to, when the column asked to bring its selection
    /// into view. `from` is where the list is now, `h` how much of it shows.
    fn scroll_offset_for(&mut self, i: usize, sel_pos: Option<usize>, lines: Lines, from: f32, h: f32) -> Option<f32> {
        let c = &mut self.columns[i];
        if let Some(o) = c.force_offset.take() {
            return Some(o);
        }
        // A panel that opens or a window that shrinks doesn't hide the selection.
        let reshaped = (c.last_view_h - h).abs() > 0.5 || c.last_cols != lines.cols;
        if !c.scroll_to_sel && !(reshaped && c.sel_in_view) {
            return None;
        }
        // Not listed yet: wait for it.
        c.scroll_to_sel = sel_pos.is_none() && c.selected.is_some();
        let pos = sel_pos?;
        lines.reveal(pos, from, h, std::mem::take(&mut c.center_sel))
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
        let (rect, slot) = ui.allocate_exact_size(vec2(ui.available_width(), self.row_h), Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let big = self.row_h > ROW_H + 2.0;
        let pic = if big { self.row_h - 8.0 } else { 22.0 };
        let name_x = if big { 16.0 + pic + 10.0 } else { 40.0 };
        // Miller rows pack name, fields and chevron together: the name grows
        // only until the longest name fits, extra width stays empty at the end.
        let mut fields_right = if chevron {
            rect.right() - ROW_INSET - 10.0
        } else {
            rect.right() - 6.0
        };
        if chevron {
            if let Some(nw) = self.packed_name_w {
                let fw: f32 = fields.iter().map(|f| f.width(true)).sum();
                fields_right = fields_right.min(rect.left() + name_x + nw + theme::SP_M + fw);
            }
        }
        // The row only reacts inside its rounded shape, which ends with the
        // data: the margins and the empty space after it belong to the column,
        // so right-clicking there gives the folder's own menu.
        let mut row = rect.shrink2(vec2(ROW_INSET, 1.0));
        if chevron {
            row.max.x = row.max.x.min(fields_right + 10.0);
        }
        let zone = row_zone(row, rect, ui.spacing().item_spacing.y);
        let resp = ui.interact(zone, slot.id.with("row"), Sense::click_and_drag());
        if e.is_dir {
            self.row_zones.push((zone, e.path.clone()));
            self.spring_zones.push((zone, self.spring_folder(col, &e.path)));
        }
        let is_drive = fs::is_drives(&self.columns[col].dir);
        let custom = e.is_dir && !is_drive && self.custom_folder(&e.path);
        let native_icon = if custom {
            None
        } else {
            self.icons.get(&e.path, &e.name, e.is_dir, is_drive)
        };
        let look = custom.then(|| self.folder_look(&e.path));
        let drop_target = self.drop_hover.as_ref() == Some(&e.path);
        // What a folder shows in the Size slot: its size once its drive was
        // scanned, before that the item count; or a drive's free space.
        let extra = if e.is_dir && fields.contains(&Field::Size) {
            if is_drive {
                self.drives.get(&e.path).map(|d| trf!("{} free", fs::format_size(d.free)))
            } else if let Some(t) = self.folder_size_text(e) {
                Some(t)
            } else {
                self.folder_count(&e.path).map(|n| {
                    if chevron { n.to_string() } else { trf!("{n} items") }
                })
            }
        } else {
            None
        };
        let pal = self.pal;
        let strong_sel = selected && active_col && self.drawing_focused;
        let painter = ui.painter();
        let rr = pal.r;
        if strong_sel {
            painter.rect_filled(row, rr, pal.sel_fill());
            if pal.sel_bar {
                painter.rect_filled(
                    Rect::from_min_size(row.min + vec2(0.0, row.height() * 0.28), vec2(3.0, row.height() * 0.44)),
                    1.5,
                    pal.accent,
                );
            }
        } else if selected {
            // The open path through the other columns.
            painter.rect_filled(row, rr, pal.path_fill());
            if !pal.glass() {
                painter.rect_filled(
                    Rect::from_min_size(row.min + vec2(0.0, 4.0), vec2(2.0, row.height() - 8.0)),
                    1.0,
                    pal.accent,
                );
            }
        } else if resp.hovered() {
            painter.rect_filled(row, rr, pal.hover);
        }
        if std::mem::take(&mut self.cursor_outline) {
            painter.rect_stroke(row, rr, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
        }
        if drop_target {
            painter.rect_stroke(
                row,
                rr,
                Stroke::new(1.5, pal.accent),
                egui::StrokeKind::Inside,
            );
        }
        let cut = matches!(&self.clipboard, Some((ps, true)) if ps.contains(&e.path));
        let mut color = if strong_sel { pal.sel_text } else { pal.text };
        if e.hidden || cut {
            color = color.gamma_multiply(0.5);
        }
        let kind = if e.is_dir {
            if fs::is_drives(&self.columns[col].dir) {
                IconKind::Drive
            } else {
                IconKind::Folder
            }
        } else {
            file_kind(&e.name)
        };
        // Rows can be made taller (Ctrl+wheel) to show bigger pictures.
        let pic_rect = Rect::from_center_size(rect.left_center() + vec2(16.0 + pic / 2.0, 0.0), vec2(pic, pic));
        let icon_s = if big { (pic * 0.7).min(32.0) } else { 16.0 };
        let icon_rect = Rect::from_center_size(pic_rect.center(), vec2(icon_s, icon_s));
        // A small picture of the file itself, where there is one.
        let thumb = if self.list_thumbs && !e.is_dir {
            let px = pic * ui.ctx().pixels_per_point();
            self.thumbs.get(e, px)
        } else {
            None
        };
        let painter = ui.painter();
        if let Some((tex, sz)) = thumb {
            let r = crate::thumbs::fit(pic_rect, sz);
            let tint = if e.hidden || cut { Color32::from_white_alpha(128) } else { Color32::WHITE };
            painter.image(tex, r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), tint);
        } else { match native_icon {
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
            None => match look {
                Some((c, g)) => theme::paint_folder(painter, icon_rect.shrink(0.5), c, g, e.hidden || cut),
                None => paint_icon(painter, icon_rect.shrink(1.0), kind, e.hidden || cut),
            },
        } }
        let dir_of_row = self.columns[col].dir.clone();
        if self.compare.is_some() {
            if let Some(c) = self.compare_badge(painter, icon_rect, &e.path, &resp).filter(|_| !strong_sel) {
                color = if e.hidden || cut { c.gamma_multiply(0.5) } else { c };
            }
        } else if let Some(m) = self.git.mark(&self.ctx, &dir_of_row, &e.path) {
            use crate::git::Mark;
            let c = match m {
                Mark::Modified | Mark::Dirty => Color32::from_rgb(230, 160, 60),
                Mark::Added | Mark::Untracked => Color32::from_rgb(90, 200, 110),
                Mark::Deleted | Mark::Conflict => Color32::from_rgb(230, 80, 80),
            };
            let center = icon_rect.right_bottom() + vec2(0.0, -1.0);
            painter.circle_filled(center, 4.5, pal.bg);
            if m == Mark::Untracked {
                painter.circle_stroke(center, 3.0, Stroke::new(1.5, c));
            } else {
                painter.circle_filled(center, 3.2, c);
            }
            if resp.hovered() {
                resp.clone().on_hover_text(trf!("Git: {}", m.label()));
            }
        }
        if self.starred.contains(&e.path) {
            let sr = Rect::from_center_size(icon_rect.right_top() + vec2(1.0, 2.0), vec2(10.0, 10.0));
            painter.circle_filled(sr.center(), 5.5, pal.bg);
            paint_glyph(painter, sr, Glyph::StarFilled, Color32::from_rgb(240, 190, 60));
        }
        // In a narrow column the name keeps some room: fields that don't fit
        // are left out, starting from the first.
        let mut fields = fields;
        if chevron {
            while !fields.is_empty()
                && fields_right - fields.iter().map(|f| f.width(true)).sum::<f32>() < rect.left() + name_x + 60.0
            {
                fields = &fields[1..];
            }
        }
        let slots = field_slots(fields_right, fields, chevron, &self.field_w);
        let text_right = slots.first().map(|s| s.1 - 6.0).unwrap_or(fields_right);
        let weak = if strong_sel {
            pal.sel_text.gamma_multiply(0.75)
        } else {
            pal.muted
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
                .text(
                    pos,
                    anchor,
                    f.text(e, chevron, extra.as_deref()),
                    FontId::proportional(theme::TEXT_S),
                    weak,
                );
        }
        // A name that doesn't fit ends with "…" instead of being cut.
        let room = (text_right - rect.left() - name_x).max(0.0);
        let mut job = egui::text::LayoutJob::single_section(
            e.name.clone(),
            egui::TextFormat::simple(FontId::proportional(theme::TEXT_M), color),
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        let galley = painter.layout_job(job);
        let pos = rect.left_center() + vec2(name_x, -galley.size().y / 2.0);
        painter.galley(pos, galley, color);
        if chevron && e.is_dir {
            paint_glyph(
                painter,
                Rect::from_center_size(egui::pos2(fields_right + 6.0, rect.center().y), vec2(9.0, 9.0)),
                Glyph::Chevron,
                if strong_sel { weak } else { pal.faint },
            );
        }

        self.item_input(ui, &resp, col, e, selected);
    }

    /// A press that was held long or moved a little counts as a drag, but one
    /// let go on the item it began on goes nowhere: it was meant as a click.
    /// Not among several selected items, which stay selected, nor with a key
    /// held for copying or moving.
    fn ended_where_it_began(&self, ui: &Ui, resp: &egui::Response, col: usize, path: &Path) -> bool {
        resp.drag_stopped_by(egui::PointerButton::Primary)
            && !self.columns[col].marked.contains(path)
            && ui.input(|i| i.modifiers.is_none() && i.pointer.latest_pos().is_some_and(|p| resp.interact_rect.contains(p)))
    }

    /// Clicks, drags and the right-click menu of one item (row or tile).
    fn item_input(&mut self, ui: &Ui, resp: &egui::Response, col: usize, e: &Entry, selected: bool) {
        // Without this a long, still press sends no frame before its release, and
        // egui reports it as neither a click nor a drag.
        if resp.is_pointer_button_down_on() && !resp.dragged() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        if resp.middle_clicked() && e.is_dir {
            self.actions.push(Action::NewTab(e.path.clone()));
        }
        if resp.double_clicked() {
            self.actions.push(Action::Activate {
                col,
                path: e.path.clone(),
                is_dir: e.is_dir,
                mouse: true,
            });
        } else if resp.clicked() || self.ended_where_it_began(ui, resp, col, &e.path) {
            let m = ui.input(|i| i.modifiers);
            let path = e.path.clone();
            self.actions.push(match Click::of(m, self.selection_mode) {
                Click::Toggle => Action::ToggleMark { col, path },
                Click::Range => Action::RangeTo { col, path },
                Click::Only => Action::Select { col, path, is_dir: e.is_dir },
            });
        } else if resp.secondary_clicked() {
            self.actions.push(menu_aim(col, e, selected));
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
        menu_look(ui);
        let dir = self.columns[col].dir.clone();
        let at_root = fs::is_drives(&dir);
        if shell::NATIVE {
            if ui
                .button(tr!("Show more options (Windows menu)"))
                .on_hover_text(tr!("Shift+right-click opens it directly"))
                .clicked()
            {
                self.actions.push(Action::ShellMenu);
                ui.close();
            }
            ui.separator();
        }
        if ui.button(if is_dir { tr!("Open") } else { tr!("Open") }).clicked() {
            self.actions.push(Action::Activate {
                col,
                path: path.to_path_buf(),
                is_dir,
                mouse: true,
            });
            ui.close();
        }
        if is_dir && ui.button(tr!("Open in new tab")).clicked() {
            self.actions.push(Action::NewTab(path.to_path_buf()));
            ui.close();
        }
        if at_root && news_ui::menu_new(ui, &self.pal, tr!("Clean up this drive\u{2026}"), self.news.is_new(Spot::Cleanup)).clicked() {
            self.actions.push(Action::Cleanup(Some(path.to_path_buf())));
            ui.close();
        }
        // A drive, or a folder whose size is known from a scan.
        let known = is_dir && !at_root && self.folder_size(&Entry { path: path.to_path_buf(), ..Entry::default() }).is_some();
        if (at_root || known) && news_ui::menu_new(ui, &self.pal, tr!("Show what fills it\u{2026}"), self.news.is_new(Spot::DriveMap)).clicked() {
            self.actions.push(Action::DriveMap(Some(path.to_path_buf())));
            ui.close();
        }
        if at_root {
            self.eject_item(ui, path);
        }
        if at_root && self.has_health(path) && news_ui::menu_new(ui, &self.pal, tr!("Check disk health\u{2026}"), self.news.is_new(Spot::DriveHealth)).clicked() {
            self.actions.push(Action::DiskHealth(Some(path.to_path_buf())));
            ui.close();
        }
        if is_dir && self.split && ui.button(tr!("Open in other pane")).clicked() {
            self.actions.push(Action::FocusPane(1 - self.pane));
            self.actions.push(Action::Navigate(path.to_path_buf()));
            ui.close();
        }
        self.compare_menu(ui);
        if is_dir && !at_root && !self.pins.iter().any(|p| p == path) {
            if ui.button(tr!("Add to Favorites")).clicked() {
                self.actions.push(Action::Pin(path.to_path_buf()));
                ui.close();
            }
        }
        let starred = self.starred.contains(path);
        if ui.button(if starred { tr!("Remove star") } else { tr!("Star") }).clicked() {
            if starred {
                self.starred.remove(path);
            } else {
                self.starred.insert(path.to_path_buf());
            }
            ui.close();
        }
        if !is_dir && shell::NATIVE && ui.button(tr!("Open with...")).clicked() {
            self.actions.push(Action::OpenWith(path.to_path_buf()));
            ui.close();
        }
        #[cfg(target_os = "linux")]
        self.linux_item_menu(ui, path, is_dir);
        if is_dir && ui.button(trf!("Open in {}", system_fm())).clicked() {
            self.actions.push(Action::OpenInExplorer(path.to_path_buf()));
            ui.close();
        }
        if ui.button(tr!("Open in Terminal")).clicked() {
            let d = if is_dir { path.to_path_buf() } else { dir.clone() };
            self.actions.push(Action::OpenTerminal(d));
            ui.close();
        }
        if is_dir && !at_root {
            self.color_menu(ui, path);
        }
        ui.separator();
        if !at_root {
            if self.menu_item(ui, tr!("Compress to ZIP file"), keymap::Command::Compress).clicked() {
                self.actions.push(Action::Compress);
                ui.close();
            }
            if self.menu_item(ui, tr!("Send to a nearby device\u{2026}"), keymap::Command::SendNearby).clicked() {
                self.actions.push(Action::SendNearby);
                ui.close();
            }
            if !is_dir && crate::archive::is_archive(path) {
                if self.menu_item(ui, tr!("Extract here"), keymap::Command::ExtractHere).clicked() {
                    self.actions.push(Action::Extract { here: true });
                    ui.close();
                }
                let label = if self.selection().len() > 1 {
                    tr!("Extract each to its own folder").to_owned()
                } else {
                    trf!("Extract to \u{201c}{}\u{201d}", crate::archive::stem(path))
                };
                if self.menu_item(ui, &label, keymap::Command::ExtractToFolder).clicked() {
                    self.actions.push(Action::Extract { here: false });
                    ui.close();
                }
                if self.menu_item(ui, tr!("Extract to\u{2026}"), keymap::Command::ExtractTo).clicked() {
                    self.actions.push(Action::ExtractDialog);
                    ui.close();
                }
            }
            ui.separator();
        }
        if !at_root {
            if ui.add(egui::Button::new(tr!("Cut")).shortcut_text(tr!("Ctrl+X"))).clicked() {
                self.actions.push(Action::Cut);
                ui.close();
            }
            if ui.add(egui::Button::new(tr!("Copy")).shortcut_text(tr!("Ctrl+C"))).clicked() {
                self.actions.push(Action::Copy);
                ui.close();
            }
        }
        if ui
            .add_enabled(
                self.can_paste() && !at_root,
                egui::Button::new(tr!("Paste")).shortcut_text(tr!("Ctrl+V")),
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
        if self.menu_item(ui, tr!("Copy path"), keymap::Command::CopyPath).clicked() {
            self.actions.push(Action::CopyPath(path.to_path_buf()));
            ui.close();
        }
        if !at_root {
            if self.menu_item(ui, tr!("Rename"), keymap::Command::Rename).clicked() {
                self.actions.push(Action::Rename);
                ui.close();
            }
            if self.menu_item(ui, tr!("Delete"), keymap::Command::Delete).clicked() {
                self.actions.push(Action::Delete { permanent: false });
                ui.close();
            }
            ui.separator();
            if self.menu_item(ui, tr!("New folder"), keymap::Command::NewFolder).clicked() {
                self.actions.push(Action::NewFolder(dir));
                ui.close();
            }
        }
        {
            ui.separator();
            if self.menu_item(ui, tr!("Properties"), keymap::Command::Properties).clicked() {
                self.actions.push(Action::Properties(path.to_path_buf()));
                ui.close();
            }
        }
    }

    /// "Sort by" submenu for `dir`.
    /// A menu button that shows the command's current shortcut.
    fn menu_item(&self, ui: &mut Ui, label: &str, c: keymap::Command) -> egui::Response {
        ui.add(egui::Button::new(label).shortcut_text(self.keymap.label(c)))
    }

    fn sort_menu(&mut self, ui: &mut Ui, dir: &Path) {
        let cur = self.sort_for(dir);
        ui.menu_button(tr!("Sort by"), |ui| {
            menu_look(ui);
            let pal = self.pal;
            menu_caption(ui, &pal, tr!("This folder"));
            for k in SortKey::ALL {
                let arrow = if cur.key == k {
                    format!("  ({})", k.direction(cur.ascending))
                } else {
                    String::new()
                };
                if menu_pick(ui, &pal, &format!("{}{arrow}", k.label()), cur.key == k).clicked() {
                    self.actions.push(Action::SortIn(dir.to_path_buf(), k));
                }
            }
            ui.separator();
            menu_caption(ui, &pal, tr!("Then by"))
                .on_hover_text(tr!("Orders items that tie on the levels above. Shift+click a column title in Details does the same."));
            for k in SortKey::ALL.into_iter().filter(|k| *k != cur.key) {
                let level = cur.level_of(k);
                let text = match level {
                    Some((n, asc)) => format!(
                        "{n}. {}  ({})",
                        k.label(),
                        k.direction(asc)
                    ),
                    None => k.label().to_owned(),
                };
                let r = menu_pick(ui, &pal, &text, level.is_some());
                if r.clicked() {
                    self.actions.push(Action::SortThen(dir.to_path_buf(), k));
                }
                if level.is_some() && r.secondary_clicked() {
                    self.actions.push(Action::SortDrop(dir.to_path_buf(), k));
                }
            }
            if cur.then.iter().any(|t| t.is_some()) {
                if ui.button(tr!("Clear further levels")).clicked() {
                    for k in SortKey::ALL {
                        self.actions.push(Action::SortDrop(dir.to_path_buf(), k));
                    }
                }
            }
            ui.separator();
            if menu_toggle(ui, &pal, tr!("Folders first"), !cur.mix_folders, "").clicked() {
                self.actions.push(Action::ToggleFoldersFirst(dir.to_path_buf()));
            }
            ui.separator();
            if ui
                .add_enabled(cur != self.sort || !self.folder_sorts.is_empty(), egui::Button::new(tr!("Use for all folders")))
                .clicked()
            {
                self.actions.push(Action::SortAll(dir.to_path_buf()));
                ui.close();
            }
        });
    }

    /// A "Color" submenu with swatches for the selected folders.
    fn color_menu(&mut self, ui: &mut Ui, path: &Path) {
        let current = self.folder_colors.get(path).copied();
        ui.menu_button(tr!("Folder color"), |ui| {
            menu_look(ui);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (k, (name, _)) in theme::FOLDER_COLORS.iter().enumerate() {
                    let k = k as u8;
                    let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
                    let c = theme::folder_color(Some(k));
                    let p = ui.painter();
                    if resp.hovered() || current == Some(k) {
                        p.circle_stroke(r.center(), 10.0, Stroke::new(1.5, ui.visuals().strong_text_color()));
                    }
                    p.circle_filled(r.center(), 7.5, c);
                    if resp.on_hover_text(crate::i18n::color(name)).clicked() {
                        self.actions.push(Action::FolderColor(Some(k)));
                        ui.close();
                    }
                }
            });
            if ui
                .add_enabled(current.is_some(), egui::Button::new(tr!("No color")))
                .clicked()
            {
                self.actions.push(Action::FolderColor(None));
                ui.close();
            }
        });
    }

    /// A folder that could not be read: what went wrong, in plain words, and
    /// what to do about it (try again, or look with File Explorer).
    fn dir_error(&mut self, ui: &mut Ui, dir: &Path, err: &str) {
        let retrying = self.loader.is_pending(dir);
        ui.horizontal(|ui| {
            ui.add_space(theme::SP_M);
            ui.vertical(|ui| {
                ui.add(egui::Label::new(RichText::new(format!("⚠ {err}")).color(ui.visuals().error_fg_color)).wrap());
                ui.add_space(theme::SP_S);
                ui.horizontal_wrapped(|ui| {
                    if retrying {
                        ui.spinner();
                        ui.label(tr!("Trying again…"));
                    } else if ui.button(tr!("Try again")).clicked() {
                        self.actions.push(Action::RetryDir(dir.to_path_buf()));
                    }
                    if !fs::is_drives(dir)
                        && ui.button(trf!("Open in {}", system_fm())).on_hover_text(tr!("Look at this folder with the system's own file manager")).clicked()
                    {
                        self.actions.push(Action::OpenInExplorer(dir.to_path_buf()));
                    }
                });
            });
        });
    }

    fn background_menu(&mut self, ui: &mut Ui, dir: &Path) {
        menu_look(ui);
        let at_root = fs::is_drives(dir);
        if ui
            .add_enabled(self.can_paste() && !at_root, egui::Button::new(tr!("Paste")))
            .clicked()
        {
            self.actions.push(Action::Paste(dir.to_path_buf()));
            ui.close();
        }
        ui.add_enabled_ui(!at_root, |ui| {
            ui.menu_button(tr!("New"), |ui| {
                menu_look(ui);
                if ui.button(tr!("Folder")).clicked() {
                    self.actions.push(Action::NewFolder(dir.to_path_buf()));
                    ui.close();
                }
                if ui.button(tr!("Text document")).clicked() {
                    self.actions.push(Action::NewTextFile(dir.to_path_buf()));
                    ui.close();
                }
            });
        });
        ui.separator();
        self.sort_menu(ui, dir);
        if self.rules.folder().as_deref() == Some(dir) && self.menu_item(ui, tr!("Sort by your folder rules\u{2026}"), keymap::Command::SortByRules).clicked() {
            self.actions.push(Action::SortByRules);
            ui.close();
        }
        if ui.button(tr!("Refresh")).clicked() {
            self.actions.push(Action::Refresh);
            ui.close();
        }
        ui.separator();
        if ui.button(tr!("Open in Terminal")).clicked() {
            self.actions.push(Action::OpenTerminal(dir.to_path_buf()));
            ui.close();
        }
        if ui.button(tr!("Copy path")).clicked() {
            self.actions.push(Action::CopyPath(dir.to_path_buf()));
            ui.close();
        }
        if !at_root || !cfg!(windows) {
            ui.separator();
            if ui.button(tr!("Properties")).clicked() {
                self.actions.push(Action::Properties(dir.to_path_buf()));
                ui.close();
            }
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
        let dir = self.current_dir();
        let cur = self.sort_for(&dir);
        let level = cur.level_of(key);
        let sorted = level.is_some();
        let (anchor, pos) = if right {
            (
                Align2::RIGHT_CENTER,
                r.right_center() - vec2(if sorted { 24.0 } else { 6.0 }, 0.0),
            )
        } else {
            (Align2::LEFT_CENTER, r.left_center() + vec2(4.0, 0.0))
        };
        let tr = ui.painter().with_clip_rect(r).text(
            pos,
            anchor,
            label,
            FontId::proportional(theme::TEXT_S),
            col,
        );
        if let Some((n, asc)) = level {
            let c = tr.right_center() + vec2(8.0, 0.0);
            let pts = if asc {
                vec![c + vec2(-3.5, 2.0), c + vec2(3.5, 2.0), c + vec2(0.0, -2.5)]
            } else {
                vec![
                    c + vec2(-3.5, -2.0),
                    c + vec2(3.5, -2.0),
                    c + vec2(0.0, 2.5),
                ]
            };
            let pc = if n == 1 { col } else { col.gamma_multiply(0.6) };
            ui.painter()
                .add(egui::Shape::convex_polygon(pts, pc, Stroke::NONE));
            if cur.then.iter().any(|t| t.is_some()) {
                ui.painter().text(
                    c + vec2(6.0, 0.0),
                    Align2::LEFT_CENTER,
                    n.to_string(),
                    FontId::proportional(theme::TEXT_XS),
                    pc,
                );
            }
        }
        let resp = resp.on_hover_text(tr!("Click to sort, Shift+click to add as a further sort level"));
        if resp.clicked() {
            let shift = ui.input(|i| i.modifiers.shift);
            self.actions.push(if shift {
                Action::SortThen(dir, key)
            } else {
                Action::SortIn(dir, key)
            });
        }
    }

    fn details_view(&mut self, ui: &mut Ui) {
        let a = self.active;
        let full = ui.available_rect_before_wrap();
        // In a narrow window the names keep at least 160 points: the last
        // fields step aside until they fit again.
        let mut fields = self.details_fields.clone();
        while !fields.is_empty() {
            let used: f32 = fields.iter().map(|f| self.field_w.get(f).copied().unwrap_or(f.width(false))).sum();
            if full.width() - 36.0 - 12.0 - used >= 160.0 {
                break;
            }
            fields.pop();
        }

        // Header
        let header = Rect::from_min_size(full.min, vec2(full.width(), 30.0));
        ui.painter().rect_filled(full, 0.0, self.pal.over_sheet());
        ui.painter().hline(
            header.x_range(),
            header.bottom() - 0.5,
            Stroke::new(1.0, self.pal.divider),
        );
        let slots = field_slots(header.right() - 6.0, &fields, false, &self.field_w);
        let name_right = slots.first().map(|s| s.1 - 6.0).unwrap_or(header.right());
        let name_rect = Rect::from_min_max(
            header.min + vec2(36.0, 0.0),
            egui::pos2(name_right, header.bottom()),
        );
        let id = ui.scope_id().with("hdr_name");
        self.sort_header(ui, name_rect, tr!("Name"), SortKey::Name, false, id);
        self.field_headers(ui, header, &slots, "dh");
        // Drag the left edge of a column title to resize that column; the
        // Name column takes what is left. Double-click: automatic width.
        for &(f, left, right) in &slots {
            let grip = Rect::from_x_y_ranges(left - 3.0..=left + 3.0, header.y_range());
            let gid = ui.scope_id().with(("field_grip", f));
            let g = ui.interact(grip, gid, Sense::click_and_drag());
            let hot = g.hovered() || g.dragged();
            if hot {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                ui.painter().vline(left, header.y_range(), Stroke::new(2.0, self.pal.accent));
            }
            if g.drag_started() {
                ui.data_mut(|d| d.insert_temp(gid, right - left));
            }
            if g.dragged() {
                let start: f32 = ui.data(|d| d.get_temp(gid)).unwrap_or(right - left);
                let dx = ui.input(|inp| inp.pointer.press_origin().zip(inp.pointer.latest_pos()).map(|(a, b)| b.x - a.x)).unwrap_or(0.0);
                // Keep at least 160 points for names.
                let others: f32 = slots.iter().filter(|s| s.0 != f).map(|s| s.2 - s.1).sum();
                let max = (header.width() - 36.0 - 160.0 - others).max(50.0);
                self.field_w.insert(f, (start - dx).clamp(50.0, max.min(420.0)).round());
            }
            if g.double_clicked() {
                self.field_w.remove(&f);
            }
            g.on_hover_text(tr!("Drag to resize · Double-click: automatic width"));
        }
        ui.advance_cursor_after_rect(header);

        let body = Rect::from_min_max(header.left_bottom(), full.max);
        let mut body_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(body)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        self.col_zones.push((body, self.columns[a].dir.clone()));
        let bg = body_ui.interact(body, body_ui.scope_id().with("details_bg"), Sense::click_and_drag());
        if bg.clicked() && blank_click(&bg) {
            self.actions.push(Action::ClearSelection(a));
        }
        let dir = self.columns[a].dir.clone();
        bg.context_menu(|ui| self.background_menu(ui, &dir));

        let Some(view) = self.column_view(a) else {
            body_ui.spinner();
            return;
        };
        if let Some(err) = &view.error {
            self.dir_error(&mut body_ui, &dir, err);
            return;
        }
        if view.len() == 0 {
            body_ui.add_space(theme::SP_M);
            body_ui.label(
                RichText::new(if let Some(t) = self.compare_empty(a) {
                    t
                } else if self.columns[a].filter.is_empty() {
                    tr!("      Empty folder")
                } else {
                    tr!("      No matches here. Press Enter to search subfolders.")
                })
                .color(self.pal.muted),
            );
            return;
        }
        let lines = Lines { pitch: self.row_h + body_ui.spacing().item_spacing.y, item_h: self.row_h, cols: 1 };
        let salt = ("details_scroll", dir.clone());
        let from = scroll_state(&body_ui, salt.clone());
        let offset = self.scroll_offset_for(a, view.sel_pos, lines, from, body.height());
        let mut sa = egui::ScrollArea::vertical()
            .id_salt(salt)
            .auto_shrink([false, false]);
        if let Some(o) = offset {
            sa = sa.vertical_scroll_offset(o);
        }
        let out = sa.show_rows(&mut body_ui, self.row_h, view.len() + BLANK_ROWS, |ui, range| {
            for pos in range {
                if pos >= view.len() {
                    break;
                }
                let e = view.get(pos);
                let marked = self.columns[a].marked.contains(&e.path);
                let cursor = view.sel_pos == Some(pos);
                // Selection mode, or a cursor taken out of a multi-selection with
                // Ctrl+click: the cursor is only an outline, so you can
                // see which items are really selected.
                let outline = cursor && ((self.selection_mode && a == self.active) || (!marked && !self.columns[a].marked.is_empty()));
                let selected = marked || (cursor && !outline);
                self.cursor_outline = outline;
                self.draw_row(ui, a, e, selected, true, false, &fields);
            }
        });
        self.columns[a].drawn(out.state.clamped_offset().y, out.inner_rect.height(), view.sel_pos, lines);
        let w = body.width();
        self.rubber_band(&body_ui, &bg, a, body, &view, |k| {
            Rect::from_min_max(egui::pos2(ROW_INSET, lines.top(k)), egui::pos2(w - ROW_INSET, lines.top(k) + lines.item_h))
        });
    }

    /// The Thumbnails layout: the folder in front as a grid of big previews.
    fn grid_view(&mut self, ui: &mut Ui) {
        let a = self.active;
        let pal = self.pal;
        let full = ui.available_rect_before_wrap();
        ui.painter().rect_filled(full, 0.0, pal.over_sheet());

        // Header: item count and the size slider.
        let header = Rect::from_min_size(full.min, vec2(full.width(), 30.0));
        ui.painter().hline(header.x_range(), header.bottom() - 0.5, Stroke::new(1.0, pal.divider));
        let mut hui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(header.shrink2(vec2(12.0, 0.0)))
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        let mut size = self.thumb_size;
        hui.spacing_mut().slider_width = 140.0;
        let r = hui
            .add(egui::Slider::new(&mut size, MIN_THUMB..=MAX_THUMB).show_value(false))
            .on_hover_text(tr!("Thumbnail size: Ctrl+mouse wheel, or Ctrl+Plus and Ctrl+Minus"));
        self.ring_reg(Zone::Top, r.rect, Action::ThumbSize(1.25));
        hui.label(RichText::new(tr!("Size")).size(theme::TEXT_S).color(pal.muted));
        if size != self.thumb_size {
            self.thumb_size = size.round();
        }
        ui.advance_cursor_after_rect(header);

        let body = Rect::from_min_max(header.left_bottom(), full.max);
        let mut body_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(body)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        body_ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        self.col_zones.push((body, self.columns[a].dir.clone()));
        let bg = body_ui.interact(body, body_ui.scope_id().with("grid_bg"), Sense::click_and_drag());
        if bg.clicked() && blank_click(&bg) {
            self.actions.push(Action::ClearSelection(a));
        }
        let dir = self.columns[a].dir.clone();
        bg.context_menu(|ui| self.background_menu(ui, &dir));

        // Ctrl+wheel resizes.
        if body_ui.rect_contains_pointer(body) {
            let z = body_ui.input(|i| i.zoom_delta());
            if z != 1.0 {
                self.thumb_size = (self.thumb_size * z).clamp(MIN_THUMB, MAX_THUMB);
            }
        }

        let Some(view) = self.column_view(a) else {
            body_ui.spinner();
            return;
        };
        if let Some(err) = &view.error {
            let dir = self.columns[a].dir.clone();
            self.dir_error(&mut body_ui, &dir, err);
            return;
        }
        if view.len() == 0 {
            body_ui.add_space(theme::SP_M);
            body_ui.label(
                RichText::new(if let Some(t) = self.compare_empty(a) {
                    t
                } else if self.columns[a].filter.is_empty() {
                    tr!("      Empty folder")
                } else {
                    tr!("      No matches here. Press Enter to search subfolders.")
                })
                .color(pal.muted),
            );
            return;
        }
        let size = self.thumb_size.round();
        // Picture, then room for a two-line name with padding below.
        let tile_h = size + 56.0;
        let avail = (body.width() - 16.0).max(size);
        let cols = ((avail / (size + 22.0)).floor() as usize).max(1);
        let tile_w = avail / cols as f32;
        let rows = view.len().div_ceil(cols);
        if self.drawing_focused {
            self.grid_cols = cols;
            self.grid_rows = ((body.height() / tile_h).floor() as usize).max(1);
        }

        let lines = Lines { pitch: tile_h, item_h: tile_h, cols };
        let salt = ("grid_scroll", dir.clone());
        let from = scroll_state(&body_ui, salt.clone());
        let offset = self.scroll_offset_for(a, view.sel_pos, lines, from, body.height());
        let mut sa = egui::ScrollArea::vertical().id_salt(salt).auto_shrink([false, false]);
        if let Some(o) = offset {
            sa = sa.vertical_scroll_offset(o);
        }
        let out = sa.show_rows(&mut body_ui, tile_h, rows + 1, |ui, range| {
            if range.start == 0 {
                ui.add_space(theme::SP_S);
            }
            for r in range {
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), tile_h), Sense::hover());
                if r >= rows {
                    continue;
                }
                for c in 0..cols {
                    let pos = r * cols + c;
                    if pos >= view.len() {
                        break;
                    }
                    let e = view.get(pos);
                    let marked = self.columns[a].marked.contains(&e.path);
                    let cursor = view.sel_pos == Some(pos);
                    let outline = cursor && (self.selection_mode || (!marked && !self.columns[a].marked.is_empty()));
                    let selected = marked || (cursor && !outline);
                    let tile = Rect::from_min_size(
                        row.min + vec2(8.0 + c as f32 * tile_w, 0.0),
                        vec2(tile_w, tile_h),
                    )
                    .shrink(4.0);
                    self.draw_tile(ui, a, e, selected, outline, tile, size);
                }
            }
        });
        self.columns[a].drawn(out.state.clamped_offset().y, out.inner_rect.height(), view.sel_pos, lines);
        self.rubber_band(&body_ui, &bg, a, body, &view, |k| {
            let (r, c) = (k / cols, k % cols);
            Rect::from_min_size(
                egui::pos2(8.0 + c as f32 * tile_w, theme::SP_S + r as f32 * tile_h),
                vec2(tile_w, tile_h),
            )
            .shrink(4.0)
        });
    }

    /// One tile of the Thumbnails layout.
    #[allow(clippy::too_many_arguments)]
    fn draw_tile(&mut self, ui: &mut Ui, col: usize, e: &Entry, selected: bool, outline: bool, rect: Rect, size: f32) {
        if !ui.is_rect_visible(rect) {
            return;
        }
        let resp = ui.interact(rect, ui.scope_id().with(("tile", &e.path)), Sense::click_and_drag());
        if e.is_dir {
            self.row_zones.push((rect, e.path.clone()));
            self.spring_zones.push((rect, self.spring_folder(col, &e.path)));
        }
        let pal = self.pal;
        let strong_sel = selected && self.drawing_focused;
        let painter = ui.painter().clone();
        if strong_sel {
            painter.rect_filled(rect, pal.r + 3.0, pal.sel_fill());
        } else if selected {
            painter.rect_filled(rect, pal.r + 3.0, pal.path_fill());
        } else if resp.hovered() {
            painter.rect_filled(rect, 8.0, pal.hover);
        }
        if outline || self.drop_hover.as_ref() == Some(&e.path) {
            painter.rect_stroke(rect, 8.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
        }
        let cut = matches!(&self.clipboard, Some((ps, true)) if ps.contains(&e.path));
        let dim = e.hidden || cut;
        let pic = Rect::from_center_size(
            egui::pos2(rect.center().x, rect.top() + 6.0 + size / 2.0),
            vec2((rect.width() - 12.0).min(size), size),
        );
        let px = pic.width().max(pic.height()) * ui.ctx().pixels_per_point();
        let tint = if dim { Color32::from_white_alpha(128) } else { Color32::WHITE };
        let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        if let Some((tex, sz)) = self.thumbs.get(e, px) {
            let r = crate::thumbs::fit(pic, sz);
            painter.rect_filled(r.expand(1.0), 2.0, pal.border);
            painter.image(tex, r, uv, tint);
        } else {
            let is_drive = fs::is_drives(&self.columns[col].dir);
            let icon = Rect::from_center_size(pic.center(), Vec2::splat((size * 0.55).min(96.0)));
            if e.is_dir && !is_drive {
                let (c, g) = self.folder_look(&e.path);
                theme::paint_folder(&painter, icon, c, g, dim);
            } else {
                let native = self.icons.get(&e.path, &e.name, e.is_dir, is_drive);
                match native {
                    Some(tex) => {
                        let s = icon.width().min(48.0);
                        painter.image(tex, Rect::from_center_size(icon.center(), Vec2::splat(s)), uv, tint);
                    }
                    None => {
                        let kind = if is_drive { IconKind::Drive } else { file_kind(&e.name) };
                        paint_icon(&painter, icon.shrink(icon.width() * 0.1), kind, dim);
                    }
                }
            }
        }
        if self.starred.contains(&e.path) {
            let sr = Rect::from_center_size(pic.right_top() + vec2(-8.0, 8.0), vec2(12.0, 12.0));
            painter.circle_filled(sr.center(), 7.0, pal.bg);
            paint_glyph(&painter, sr, Glyph::StarFilled, Color32::from_rgb(240, 190, 60));
        }
        let mut color = if strong_sel { pal.sel_text } else { pal.text };
        let corner = Rect::from_min_max(pic.min + vec2(8.0, 0.0), pic.max - vec2(0.0, 6.0));
        if let Some(c) = self.compare_badge(&painter, corner, &e.path, &resp).filter(|_| !strong_sel) {
            color = c;
        }
        if dim {
            color = color.gamma_multiply(0.5);
        }
        let mut job = egui::text::LayoutJob::single_section(
            e.name.clone(),
            egui::TextFormat {
                font_id: FontId::proportional(theme::TEXT_M),
                color,
                ..Default::default()
            },
        );
        job.wrap = egui::text::TextWrapping {
            max_width: rect.width() - 16.0,
            max_rows: 2,
            // Break between words; a single long word still breaks.
            break_anywhere: false,
            overflow_character: Some('…'),
        };
        job.halign = egui::Align::Center;
        let galley = painter.layout_job(job);
        painter.galley(egui::pos2(rect.center().x, pic.bottom() + 7.0), galley, color);
        let resp = if resp.hovered() {
            let tip = if e.is_dir {
                e.name.clone()
            } else {
                format!("{}\n{}", e.name, fs::format_size(e.size))
            };
            resp.on_hover_text(tip)
        } else {
            resp
        };
        self.item_input(ui, &resp, col, e, selected);
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        let mut close = false;
        let mut submit: Option<Op> = None;
        let mut view_saved: Option<(String, bool, bool)> = None;
        let mut view_renamed: Option<(usize, String)> = None;
        let mut act: Option<Action> = None;
        let mut extract_go: Option<(Vec<Op>, Option<PathBuf>)> = None;
        let mut undo_go: Option<crate::ops::UndoEntry> = None;
        egui::Modal::new(Id::unique("dialog"))
            .frame(egui::Frame::window(&ctx.global_style()).fill(self.pal.chrome).inner_margin(egui::Margin::symmetric(theme::SP_XL as i8, theme::SP_L as i8)))
            .show(ctx, |ui| {
            ui.spacing_mut().interact_size.y = 24.0;
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.set_width(380.0);
            match dialog {
                Dialog::Rename { from, name, focus } => {
                    ui.heading(tr!("Rename"));
                    ui.add_space(theme::SP_S);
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
                    ui.heading(tr!("New folder"));
                    ui.add_space(theme::SP_S);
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
                    ui.heading(tr!("Save view"));
                    ui.add_space(theme::SP_S);
                    ui.label(
                        RichText::new(
                            tr!("Saves the layout, visible columns, sort order and hidden-files setting."),
                        )
                        .weak(),
                    );
                    ui.add_space(theme::SP_XS);
                    ui.checkbox(with_folder, tr!("Also reopen the current tabs and folders"));
                    ui.checkbox(startup, tr!("Open this view when CircleBack starts"));
                    ui.add_space(theme::SP_XS);
                    let (ok, cancel) = name_prompt(ui, name, focus);
                    close = cancel;
                    if ok {
                        close = true;
                        view_saved = Some((name.trim().to_owned(), *with_folder, *startup));
                    }
                }
                Dialog::RenameView { index, name, focus } => {
                    ui.heading(tr!("Rename view"));
                    ui.add_space(theme::SP_S);
                    let (ok, cancel) = name_prompt(ui, name, focus);
                    close = cancel;
                    if ok {
                        close = true;
                        view_renamed = Some((*index, name.trim().to_owned()));
                    }
                }
                Dialog::BatchRename { names, spec, focus } => {
                    use crate::batch::{self, Mode};
                    ui.set_width(560.0);
                    ui.heading(trf!("Rename {} items", names.len()));
                    ui.add_space(theme::SP_S);
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut spec.mode, Mode::Replace, tr!("Find and replace"));
                        ui.selectable_value(&mut spec.mode, Mode::Template, tr!("Template and numbers"));
                        ui.label(RichText::new(tr!("Ctrl+Tab switches")).weak().size(theme::TEXT_S));
                    });
                    if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Tab)) {
                        spec.mode = if spec.mode == Mode::Replace { Mode::Template } else { Mode::Replace };
                        *focus = true;
                    }
                    ui.add_space(theme::SP_XS);
                    let first = match spec.mode {
                        Mode::Replace => {
                            let r = egui::Grid::new("batch_replace").num_columns(2).show(ui, |ui| {
                                ui.label(tr!("Find"));
                                let f = ui.add(egui::TextEdit::singleline(&mut spec.find).desired_width(f32::INFINITY));
                                ui.end_row();
                                ui.label(tr!("Replace with"));
                                ui.add(egui::TextEdit::singleline(&mut spec.replace).desired_width(f32::INFINITY));
                                ui.end_row();
                                f
                            }).inner;
                            ui.checkbox(&mut spec.case_sensitive, tr!("Match case"));
                            r
                        }
                        Mode::Template => {
                            let r = egui::Grid::new("batch_tpl").num_columns(2).show(ui, |ui| {
                                ui.label(tr!("Name"));
                                let f = ui.add(egui::TextEdit::singleline(&mut spec.template).desired_width(f32::INFINITY));
                                ui.end_row();
                                ui.label(tr!("Start at"));
                                ui.add(egui::DragValue::new(&mut spec.start).range(0..=999_999));
                                ui.end_row();
                                f
                            }).inner;
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(tr!("Add")).weak().size(theme::TEXT_S));
                                for (label, word, hint) in [
                                    (tr!("Date taken"), batch::TAKEN, tr!("When the photo was taken, such as 2026-08-26")),
                                    (tr!("Time taken"), batch::TIME, tr!("Such as 14-30-05: hours, minutes, seconds")),
                                    (tr!("Camera"), batch::CAMERA, tr!("The camera's model, such as X-T5")),
                                    (tr!("Number"), "###", tr!("001, 002, 003\u{2026} Each # is a digit")),
                                    (tr!("Old name"), "{name}", tr!("The name it has now")),
                                    (tr!("Date modified"), "{date}", tr!("When the file was last changed, such as 2026-08-26")),
                                    (tr!("Extension"), "{ext}", tr!("The extension, such as jpg")),
                                ] {
                                    let b = ui.add(egui::Button::new(RichText::new(label).size(theme::TEXT_S)).small());
                                    if b.on_hover_text(format!("{word}\n{hint}")).clicked() {
                                        if !spec.template.is_empty() && !spec.template.ends_with([' ', '-', '_']) {
                                            spec.template.push(' ');
                                        }
                                        spec.template.push_str(word);
                                    }
                                }
                            });
                            ui.checkbox(&mut spec.keep_ext, tr!("Keep the extension"));
                            r
                        }
                    };
                    if *focus {
                        first.request_focus();
                        if first.has_focus() { *focus = false; } else { ui.ctx().request_repaint(); }
                    }
                    ui.add_space(theme::SP_S);
                    let rows = names.rows(ui.ctx(), spec);
                    // Long names scroll sideways instead of widening the window.
                    egui::ScrollArea::both().max_width(560.0).max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                        let rows = match &rows {
                            Ok(rows) => rows,
                            Err(read) => {
                                let all = names.len();
                                ui.label(RichText::new(if spec.needs_photos() { trf!("Reading the photos: {read} of {all}") } else { tr!("Looking at the files\u{2026}").to_owned() }).weak());
                                if spec.needs_photos() {
                                    thin_bar(ui, &self.pal, *read as f32 / all.max(1) as f32, 300.0, self.pal.accent);
                                }
                                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                                return;
                            }
                        };
                        egui::Grid::new("batch_preview").num_columns(3).striped(true).show(ui, |ui| {
                            for r in rows.iter() {
                                ui.label(RichText::new(if r.along { format!("    + {}", r.old) } else { r.old.clone() }).weak());
                                ui.label(RichText::new("»").weak());
                                let text = match &r.note {
                                    Some(n) => RichText::new(format!("{}   ({n})", r.new)),
                                    None => RichText::new(&r.new),
                                };
                                ui.label(if r.bad {
                                    text.color(ui.visuals().error_fg_color)
                                } else if r.changes() && !r.along {
                                    text.strong()
                                } else {
                                    text.weak()
                                });
                                ui.end_row();
                            }
                        });
                    });
                    let rows = rows.unwrap_or_default();
                    let bad = rows.iter().filter(|r| r.bad).count();
                    let changed = rows.iter().filter(|r| r.changes() && !r.along).count();
                    let along = rows.iter().filter(|r| r.changes() && r.along).count();
                    let kept = rows.iter().filter(|r| !r.bad && r.note.is_some()).count();
                    ui.add_space(theme::SP_S);
                    if kept > 0 {
                        ui.label(RichText::new(trf!("Names that stay, as this information is missing: {kept}")).weak().size(theme::TEXT_S));
                    }
                    if along > 0 {
                        ui.add(egui::Label::new(RichText::new(trf!("{along} files with edits (XMP) are renamed along with their photos. If these photos are in darktable's library, import their folder there again afterwards.")).weak().size(theme::TEXT_S)).wrap());
                    }
                    let can = changed > 0 && bad == 0;
                    ui.horizontal(|ui| {
                        let ok = ui.add_enabled(can, primary_button(ui, &trf!("Rename {changed}"))).clicked()
                            || (can && ui.input(|i| i.key_pressed(Key::Enter)));
                        if ok {
                            close = true;
                            let pairs = rows.iter().filter(|r| r.changes()).map(|r| (r.path.clone(), r.path.with_file_name(&r.new))).collect();
                            submit = Some(Op::RenameMany { pairs });
                        }
                        if ui.button(tr!("Cancel")).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                            close = true;
                        }
                        if bad > 0 {
                            ui.label(RichText::new(trf!("{bad} names need fixing")).color(ui.visuals().error_fg_color));
                        }
                    });
                }
                Dialog::SelectPattern { pattern, add, focus } => {
                    ui.heading(tr!("Select by pattern"));
                    ui.add_space(theme::SP_S);
                    ui.label(RichText::new(tr!("For example *.jpg, or several: *.jpg *.png. Without * it matches part of the name.")).weak());
                    ui.add_space(theme::SP_XS);
                    ui.checkbox(add, tr!("Add to the current selection"));
                    let resp = ui.add(egui::TextEdit::singleline(pattern).desired_width(f32::INFINITY));
                    if *focus {
                        resp.request_focus();
                        if resp.has_focus() { *focus = false; } else { ui.ctx().request_repaint(); }
                    }
                    let mut ok = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let mut cancel = ui.input(|i| i.key_pressed(Key::Escape));
                    ui.add_space(theme::SP_S);
                    ui.horizontal(|ui| {
                        ok |= ui.add(primary_button(ui, tr!("Select"))).clicked();
                        cancel |= ui.button(tr!("Cancel")).clicked();
                    });
                    if ok && !pattern.trim().is_empty() {
                        close = true;
                        act = Some(Action::SelectPattern { pattern: pattern.trim().to_owned(), add: *add });
                    } else if cancel {
                        close = true;
                    }
                }
                #[cfg(unix)]
                Dialog::RunFile { path, script, never_ask } => {
                    ui.heading(trf!("Run \u{201c}{}\u{201d}?", fs::display_name(path)));
                    ui.add_space(theme::SP_S);
                    ui.add(egui::Label::new(if *script {
                        tr!("This is an executable script. Run it, or open it as a document?")
                    } else {
                        tr!("This is a program. Only run programs you trust.")
                    }).wrap());
                    ui.add_space(theme::SP_XS);
                    ui.checkbox(never_ask, tr!("Don't ask again (Settings > General can turn it back on)"));
                    ui.add_space(theme::SP_S);
                    ui.horizontal(|ui| {
                        if ui.add(primary_button(ui, tr!("Run"))).clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
                            close = true;
                            act = Some(Action::RunFile(path.clone(), *never_ask));
                        }
                        if *script && ui.button(tr!("Open as document")).clicked() {
                            close = true;
                            act = Some(Action::OpenAsDocument(path.clone()));
                        }
                        if ui.button(tr!("Cancel")).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                            close = true;
                        }
                    });
                }
                #[cfg(not(windows))]
                Dialog::Properties(pr) => {
                    properties_ui(ui, pr, &mut close, &mut act);
                }
                Dialog::SortByRules(d) => submit = rules_ui::sort_dialog(ui, d, &mut close, &mut act),
                Dialog::Bin => submit = bin_ui::bin_dialog(ui, &self.pal, &mut self.bins, &mut self.result_cols, &self.keymap, self.selection_mode, &mut close),
                Dialog::Health(root) => health_ui::health_dialog(ui, &self.pal, &mut self.health, root, &mut close),
                Dialog::Extract(d) => {
                    extract_go = extract_ui::extract_ui(ui, d, &mut close);
                }
                Dialog::Undo(u) => {
                    ui.heading(tr!("Undo this?"));
                    ui.add_space(theme::SP_S);
                    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(u.ended.max(0) as u64);
                    ui.label(format!("{}, {}", u.label, fs::format_time(Some(at))));
                    ui.add_space(theme::SP_XS);
                    let about = u.about();
                    for p in about.iter().take(6) {
                        ui.label(RichText::new(p.display().to_string()).color(ui.visuals().weak_text_color()));
                    }
                    if about.len() > 6 {
                        ui.label(trf!("…and {} more", about.len() - 6));
                    }
                    ui.add_space(theme::SP_XS);
                    ui.label(tr!("Files that have changed since then are left alone."));
                    ui.add_space(theme::SP_S);
                    ui.horizontal(|ui| {
                        if ui.add(primary_button(ui, tr!("Undo"))).clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
                            close = true;
                            undo_go = Some((**u).clone());
                        }
                        if ui.button(tr!("Cancel")).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                            close = true;
                        }
                    });
                }
                Dialog::ConfirmDelete { paths, no_trash } => {
                    ui.heading(tr!("Delete permanently?"));
                    ui.add_space(theme::SP_S);
                    if *no_trash {
                        ui.label(if cfg!(windows) {
                            tr!("The Recycle Bin can't take this: the drive has none, it is turned off, or it is too small.").to_owned()
                        } else if paths.len() == 1 {
                            trf!("This item can't be moved to the {TRASH_NAME}: this drive has none, or you can't create one on it.")
                        } else {
                            trf!("These items can't be moved to the {TRASH_NAME}: this drive has none, or you can't create one on it.")
                        });
                        ui.add_space(theme::SP_XS);
                    }
                    for p in paths.iter().take(6) {
                        ui.label(p.display().to_string());
                    }
                    if paths.len() > 6 {
                        ui.label(trf!("…and {} more", paths.len() - 6));
                    }
                    ui.label(
                        RichText::new(tr!("This cannot be undone.")).color(ui.visuals().warn_fg_color),
                    );
                    ui.add_space(theme::SP_S);
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::Button::new(RichText::new(tr!("Delete")).color(Color32::WHITE)).fill(Color32::from_rgb(196, 43, 28)))
                            .clicked()
                            // This question can come up while the user types elsewhere.
                            || !*no_trash && ui.input(|i| i.key_pressed(Key::Enter))
                        {
                            close = true;
                            submit = Some(Op::DeletePermanently {
                                paths: paths.clone(),
                            });
                        }
                        if ui.button(tr!("Cancel")).clicked() || ui.input(|i| i.key_pressed(Key::Escape))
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
        if let Some(a) = act {
            self.actions.push(a);
        }
        if let Some(u) = undo_go {
            self.undo_this(&u);
        }
        if let Some((ops, show)) = extract_go {
            for op in ops {
                self.ops.submit(op);
            }
            if let Some(dir) = show.filter(|d| *d != self.current_dir()) {
                std::fs::create_dir_all(&dir).ok();
                self.search = None;
                self.navigate(&dir, true);
            }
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
            self.status = Some((trf!("Saved view {name}"), false));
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
                self.deselect_deleted(&paths);
                self.deleted.extend(paths);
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
    ui.add_space(theme::SP_S);
    ui.horizontal(|ui| {
        ok |= ui.add(primary_button(ui, "OK")).clicked();
        cancel |= ui.button(tr!("Cancel")).clicked();
    });
    (ok && !name.trim().is_empty(), cancel)
}

/// The calendar day of a time, for sorting by it with more levels after it.
pub(crate) fn day_of() -> impl Fn(Option<std::time::SystemTime>) -> Option<i64> {
    let offset = jiff::tz::TimeZone::system().to_offset(jiff::Timestamp::now()).seconds() as i64;
    move |t| t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| (d.as_secs() as i64 + offset).div_euclid(86_400))
}

/// `sizes`: of all entries, with those of folders; may be empty.
fn sort_indices(entries: &[Entry], idx: &mut [usize], sort: Sort, sizes: &[u64]) {
    use std::cmp::Ordering;
    let levels = sort.levels();
    let n = levels.len();
    // A date that is not the last level groups by calendar day, otherwise
    // "by date, then by name" would never get to the names.
    let day = day_of();
    idx.sort_by(|&a, &b| {
        let (x, y) = (&entries[a], &entries[b]);
        let dirs = if sort.mix_folders { Ordering::Equal } else { y.is_dir.cmp(&x.is_dir) };
        if dirs != Ordering::Equal {
            return dirs;
        }
        for (i, &(key, asc)) in levels.iter().enumerate() {
            let last = i + 1 == n;
            let o = match key {
                SortKey::Name => fs::natural_cmp(&x.name_lower, &y.name_lower),
                SortKey::Modified if last => x.modified.cmp(&y.modified),
                SortKey::Modified => day(x.modified).cmp(&day(y.modified)),
                SortKey::Created if last => x.created.cmp(&y.created),
                SortKey::Created => day(x.created).cmp(&day(y.created)),
                SortKey::Size => sizes.get(a).unwrap_or(&x.size).cmp(sizes.get(b).unwrap_or(&y.size)),
                SortKey::Kind => fs::kind_label(x).cmp(&fs::kind_label(y)),
            };
            let o = if asc { o } else { o.reverse() };
            if o != Ordering::Equal {
                return o;
            }
        }
        // Same day and all else the same: now the time of day counts.
        for &(key, asc) in &levels {
            let o = match key {
                SortKey::Modified => x.modified.cmp(&y.modified),
                SortKey::Created => x.created.cmp(&y.created),
                _ => Ordering::Equal,
            };
            if o != Ordering::Equal {
                return if asc { o } else { o.reverse() };
            }
        }
        fs::natural_cmp(&x.name_lower, &y.name_lower)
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

/// 30×30 toolbar button with a painted glyph. `on` shows it as toggled.
fn icon_button(ui: &mut Ui, pal: &Palette, g: Glyph, enabled: bool, on: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(
        vec2(30.0, 30.0),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    if on {
        ui.painter().rect_filled(if pal.glass() { rect.shrink2(vec2(0.0, 2.0)) } else { rect }, pal.pill(6.0, rect.height()), pal.tint(0.18));
    } else if enabled && resp.hovered() {
        ui.painter().rect_filled(if pal.glass() { rect.shrink2(vec2(0.0, 2.0)) } else { rect }, pal.pill(6.0, rect.height()), if pal.glass() { pal.hover } else { pal.hover_solid() });
    }
    let color = match (enabled, on) {
        (false, _) => pal.faint,
        (true, true) => pal.accent,
        _ => pal.text,
    };
    paint_glyph(
        ui.painter(),
        Rect::from_center_size(rect.center(), vec2(16.0, 16.0)),
        g,
        color,
    );
    resp
}

/// Segment of the view switcher.
/// The Top bar page of Settings: show, hide and reorder the toolbar items.
fn toolbar_page(ui: &mut Ui, pal: &Palette, tb: &mut Vec<(ToolItem, bool)>, drag: &mut Option<usize>, sel: &mut Option<usize>, action_bar: &mut bool) {
    ui.label(RichText::new(tr!("Action bar")).size(theme::TEXT_L).strong());
    ui.add_space(theme::SP_XS);
    ui.checkbox(action_bar, tr!("Show the action bar above the files"));
    set_hint(ui, pal, tr!("New folder, plus Cut, Copy, Paste, Rename, Delete and Star for the selection, with their names."));
    set_heading(ui, tr!("Top bar"));
    set_hint(ui, pal, tr!("Tick what the top bar shows. Drag a row by its handle, or use the arrows (Alt+Up/Down moves the picked row), to change the order. Right-click the top bar to come back here."));
    ui.add_space(theme::SP_S);
    let mut moved: Option<(usize, usize)> = None;
    if let Some(k) = *sel {
        let (up, down) = ui.input_mut(|i| (i.consume_key(Modifiers::ALT, Key::ArrowUp), i.consume_key(Modifiers::ALT, Key::ArrowDown)));
        if up && k > 0 {
            moved = Some((k, k - 1));
        } else if down && k + 1 < tb.len() {
            moved = Some((k, k + 1));
        }
    }
    let mut rows: Vec<Rect> = Vec::new();
    egui::ScrollArea::vertical().max_height(ui.available_height() - 40.0).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        for k in 0..tb.len() {
            let (item, mut on) = tb[k];
            let row = ui.horizontal(|ui| {
                ui.set_min_height(28.0);
                let (h, hr) = ui.allocate_exact_size(vec2(18.0, 24.0), Sense::drag());
                let hc = if hr.hovered() || *drag == Some(k) { pal.text } else { pal.faint };
                for dy in [-4.0, 0.0, 4.0] {
                    for dx in [-3.0, 3.0] {
                        ui.painter().circle_filled(h.center() + vec2(dx, dy), 1.3, hc);
                    }
                }
                if hr.drag_started() {
                    *drag = Some(k);
                    *sel = Some(k);
                }
                let fixed = item == ToolItem::More;
                let cb = ui.add_enabled(!fixed, egui::Checkbox::new(&mut on, item.label()));
                if cb.changed() {
                    tb[k].1 = on;
                }
                if cb.has_focus() || cb.clicked() {
                    *sel = Some(k);
                }
                if fixed {
                    ui.label(RichText::new(tr!("always shown")).size(theme::TEXT_S).color(pal.muted));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let d = icon_button(ui, pal, Glyph::ArrowDown, k + 1 < tb.len(), false).on_hover_text(tr!("Move down (Alt+Down)"));
                    let u = icon_button(ui, pal, Glyph::ArrowUp, k > 0, false).on_hover_text(tr!("Move up (Alt+Up)"));
                    if u.clicked() {
                        moved = Some((k, k - 1));
                    }
                    if d.clicked() {
                        moved = Some((k, k + 1));
                    }
                    if u.has_focus() || d.has_focus() {
                        *sel = Some(k);
                    }
                });
            });
            let r = row.response.rect;
            if *sel == Some(k) {
                ui.painter().rect_stroke(r.expand(1.0), 5.0, Stroke::new(1.0, pal.tint(0.6)), egui::StrokeKind::Inside);
            }
            rows.push(r);
        }
    });
    if let Some(from) = *drag {
        if let Some(pos) = ui.ctx().pointer_latest_pos() {
            let to = rows.iter().enumerate().filter(|(i, r)| *i != from && r.center().y < pos.y).count();
            let others: Vec<&Rect> = rows.iter().enumerate().filter(|(i, _)| *i != from).map(|(_, r)| r).collect();
            let y = match (to.checked_sub(1).and_then(|i| others.get(i)), others.get(to)) {
                (_, Some(r)) => r.top() - 1.0,
                (Some(r), None) => r.bottom() + 1.0,
                _ => pos.y,
            };
            if let Some(r) = rows.first() {
                ui.painter().hline(r.x_range(), y, Stroke::new(2.0, pal.accent));
            }
            if ui.input(|i| i.pointer.any_released()) {
                if to != from {
                    let it = tb.remove(from);
                    tb.insert(to, it);
                    *sel = Some(to);
                }
                *drag = None;
            }
        } else {
            *drag = None;
        }
    }
    if let Some((a, b)) = moved {
        tb.swap(a, b);
        *sel = Some(b);
    }
    ui.add_space(theme::SP_M);
    if ui.button(tr!("Reset the top bar")).clicked() {
        *tb = ToolItem::DEFAULT.to_vec();
        *sel = None;
    }
}

/// A close button (X) that lights up under the mouse.
fn close_x(ui: &mut Ui, pal: &Palette) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(28.0, 26.0), Sense::click());
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(r, 5.0, Color32::from_rgb(196, 43, 28));
    }
    let c = if resp.hovered() { Color32::WHITE } else { pal.muted };
    paint_glyph(p, Rect::from_center_size(r.center(), vec2(12.0, 12.0)), Glyph::Close, c);
    resp
}

/// Make CircleBack open folders instead of File Explorer / GNOME Files.
fn default_fm_section(ui: &mut Ui, pal: &Palette, cached: &mut Option<bool>, msg: &mut Option<(String, bool)>) {
    set_heading(ui, tr!("Default file manager"));
    let mut on = *cached.get_or_insert_with(crate::default_fm::is_default);
    let other = if cfg!(windows) { tr!("File Explorer") } else { "GNOME Files" };
    if ui.checkbox(&mut on, trf!("Open folders in CircleBack instead of {other}")).changed() {
        let r = if on { crate::default_fm::enable() } else { crate::default_fm::disable() };
        match r {
            Ok(()) => {
                *cached = Some(on);
                *msg = Some((
                    if on {
                        tr!("CircleBack is now the default file manager").to_owned()
                    } else {
                        trf!("{other} is the default file manager again")
                    },
                    false,
                ));
            }
            Err(e) => *msg = Some((trf!("Could not change the default: {e}"), true)),
        }
    }
    set_hint(
        ui,
        pal,
        if cfg!(windows) {
            tr!("Folders you open from the desktop, shortcuts and other programs, and Win+E, open \
             in CircleBack. Only your own account is changed and no administrator rights are \
             needed. Untick to go back to File Explorer. If you move CircleBack.exe, tick it again. \
             \"Open in File Explorer\" (right-click a folder, or Ctrl+K) still reaches Explorer, and \
             running CircleBack.exe --restore-explorer gives folders back to Explorer without \
             opening CircleBack.")
        } else {
            tr!("Folders you open from Activities, other apps and \"Show in folder\" in browsers \
             open in CircleBack. Only your own account is changed (no root needed). Untick to go \
             back to GNOME Files. If you move the circleback program, tick it again.")
        },
    );
}

/// Settings → General on Windows: install for this user (Start menu
/// shortcut), which is what taskbar pinning needs.
/// What's new, as bullets; a heading per version when there are several.
fn notes_list(ui: &mut Ui, pal: &Palette, notes: &[crate::update::Notes]) {
    egui::ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show(ui, |ui| notes_items(ui, pal, notes));
}

fn notes_items(ui: &mut Ui, pal: &Palette, notes: &[crate::update::Notes]) {
    for n in notes {
        if notes.len() > 1 {
            ui.add_space(theme::SP_XS);
            ui.label(RichText::new(n.version.clone()).size(theme::TEXT_S).strong().color(pal.muted));
        }
        for item in &n.items {
            ui.horizontal_top(|ui| {
                ui.label(RichText::new("•").color(pal.accent));
                ui.add(egui::Label::new(RichText::new(item.clone()).size(theme::TEXT_M).color(pal.text)).wrap());
            });
        }
    }
}

/// Settings > General > Updates: the version, Check now and the options.
fn update_section(ui: &mut Ui, pal: &Palette, up: &mut crate::update::Updater) {
    use crate::update::State;
    set_heading(ui, tr!("Updates"));
    ui.horizontal(|ui| {
        ui.label(format!("CircleBack {}", env!("CARGO_PKG_VERSION")));
        ui.add_space(theme::SP_S);
        let (line, err) = match &up.state {
            State::Idle => (String::new(), false),
            State::Checking => (tr!("Checking GitHub…").to_owned(), false),
            State::UpToDate => (tr!("This is the latest version.").to_owned(), false),
            State::Available(r) if r.asset.is_none() => (
                trf!("Version {} is out. Download it from the release page.", r.version),
                false,
            ),
            State::Available(r) => (trf!("Version {} is available.", r.version), false),
            State::Downloading { rel, got, .. } => {
                let total = rel.asset.as_ref().map(|a| a.size).unwrap_or(0).max(1);
                (trf!("Downloading {}: {}%", rel.version, got * 100 / total), false)
            }
            State::Ready { rel, .. } => (
                if cfg!(windows) {
                    trf!("Version {} is downloaded. It installs when you close CircleBack.", rel.version)
                } else {
                    trf!("Version {} is downloaded.", rel.version)
                },
                false,
            ),
            State::Installing(r) => (trf!("Installing {}…", r.version), false),
            State::Installed(r) => (trf!("Version {} is installed. Restart CircleBack to use it.", r.version), false),
            State::Failed(e) => (e.clone(), true),
        };
        if matches!(up.state, State::Checking | State::Downloading { .. } | State::Installing(_)) {
            ui.spinner();
        }
        if !line.is_empty() {
            ui.label(RichText::new(line).color(if err { ui.visuals().error_fg_color } else { pal.muted }));
        }
    });
    ui.horizontal(|ui| {
        let busy = up.busy();
        if ui.add_enabled(!busy, egui::Button::new(tr!("Check now"))).clicked() {
            up.check(true);
        }
        let label = match &up.state {
            State::Available(r) if r.asset.is_none() => Some(tr!("Open the release page")),
            State::Available(_) | State::Downloading { then_install: false, .. } => Some(tr!("Update now")),
            State::Ready { .. } => Some(if cfg!(windows) { tr!("Install and restart now") } else { tr!("Install now") }),
            State::Installed(_) => Some(tr!("Restart CircleBack")),
            _ => None,
        };
        if let Some(l) = label {
            if ui.add(primary_button(ui, l)).clicked() {
                up.update_now();
                if up.wants_restart() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        if let Some(r) = up.release() {
            if ui.link(tr!("What's new")).clicked() {
                let _ = open::that_detached(&r.page);
            }
        }
    });
    if let Some(r) = up.release().filter(|r| !r.notes.is_empty()).cloned() {
        ui.add_space(theme::SP_XS);
        ui.label(RichText::new(tr!("What's new")).size(theme::TEXT_S).strong().color(pal.muted));
        notes_list(ui, pal, &r.notes);
        ui.add_space(theme::SP_XS);
    }
    ui.checkbox(&mut up.auto_check, tr!("Check for updates when CircleBack starts (once a day)"));
    if cfg!(windows) {
        ui.add_enabled(
            up.auto_check,
            egui::Checkbox::new(&mut up.background, tr!("Download updates in the background and install them when I close CircleBack")),
        );
    }
    set_hint(
        ui,
        pal,
        if cfg!(windows) {
            tr!("Updates come from the Releases page of github.com/nannolo45/circleback. \
             CircleBack Setup replaces this copy in place and keeps your settings.")
        } else {
            tr!("Updates come from the Releases page of github.com/nannolo45/circleback. \
             The RPM installs with dnf after you approve it with your password.")
        },
    );
}

fn install_section(ui: &mut Ui, pal: &Palette, msg: &mut Option<(String, bool)>) {
    use crate::install;
    set_heading(ui, tr!("Install"));
    if let Some(dir) = install::installer_dir() {
        ui.label(trf!("Installed with CircleBack Setup in {}.", dir.display()));
        set_hint(
            ui,
            pal,
            tr!("Updates install from the Updates section above (or run a newer setup by hand). \
             To remove CircleBack, use Windows Settings > Apps."),
        );
        return;
    }
    let installed = install::is_installed_copy();
    let has_lnk = install::has_shortcut();
    if installed && has_lnk {
        ui.label(trf!(
            "Installed for your account in {} with a Start menu shortcut.",
            install::install_dir().map(|d| d.display().to_string()).unwrap_or_default()
        ));
        ui.horizontal(|ui| {
            if ui.button(tr!("Remove the Start menu shortcut")).clicked() {
                *msg = Some(match install::remove_shortcut() {
                    Ok(()) => (tr!("Start menu shortcut removed").to_owned(), false),
                    Err(e) => (trf!("Could not remove the shortcut: {e}"), true),
                });
            }
        });
    } else {
        let label = if installed { tr!("Add to the Start menu") } else { tr!("Install for this user") };
        if ui.button(label).clicked() {
            match install::install() {
                Ok(exe) if installed => {
                    let _ = exe;
                    *msg = Some((tr!("Added to the Start menu").to_owned(), false));
                }
                Ok(exe) => {
                    // Continue in the installed copy.
                    match std::process::Command::new(&exe).spawn() {
                        Ok(_) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                        Err(e) => *msg = Some((trf!("Installed, but could not start it: {e}"), true)),
                    }
                }
                Err(e) => *msg = Some((trf!("Could not install: {e}"), true)),
            }
        }
    }
    set_hint(
        ui,
        pal,
        tr!("Copies CircleBack to your user folder (no administrator rights) and adds it to the \
         Start menu, so Windows lets you pin it to the taskbar and Start, and the download \
         can be deleted. To pin: open Start, find CircleBack, right-click it, Pin to taskbar."),
    );
}

/// The Design page of Settings: pick a look and change its own settings.
fn appearance_page(ui: &mut Ui, pal: &Palette, look: &mut Look, looks: &mut [LookPrefs; 5]) {
    use theme::{AccentChoice, Edge, PreviewAt, SelStyle, Side};
    set_heading(ui, tr!("Design"));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::SP_M;
        let n = Look::ALL.len() as f32;
        let card_w = ((ui.available_width() - (n - 1.0) * theme::SP_M) / n).clamp(96.0, 136.0).floor();
        for l in Look::ALL {
            let p = looks[l.index()];
            let dark = match p.mode {
                ThemeChoice::Dark => true,
                ThemeChoice::Light => false,
                ThemeChoice::System => ui.ctx().theme() == egui::Theme::Dark,
            };
            let lp = Palette::new(dark, l, &p);
            ui.vertical(|ui| {
                let (r, resp) = ui.allocate_exact_size(vec2(card_w, 88.0), Sense::click());
                let painter = ui.painter();
                let cr = 8.0;
                painter.rect_filled(r, cr, lp.canvas);
                if l == Look::Glass {
                    // A hint of the wallpaper behind the glass.
                    painter.rect_filled(r, cr, lp.accent.gamma_multiply(0.25));
                }
                let g = (lp.gap * 0.4).min(5.0);
                let inner = r.shrink(g.max(0.0));
                let side = Rect::from_min_max(inner.min, egui::pos2(inner.left() + 34.0, inner.bottom()));
                let main = Rect::from_min_max(egui::pos2(side.right() + g, inner.top()), inner.max);
                let tr = if g > 0.0 { 4.0 } else { 0.0 };
                painter.rect_filled(side, tr, if l == Look::Glass { lp.pane } else { lp.sidebar });
                painter.rect_filled(main, tr, lp.bg);
                if g == 0.0 {
                    painter.vline(side.right(), side.y_range(), Stroke::new(lp.rule, lp.border));
                }
                for k in 0..4 {
                    let y = main.top() + 12.0 + k as f32 * 15.0;
                    let row = Rect::from_min_size(egui::pos2(main.left() + 6.0, y), vec2(main.width() - 12.0, 12.0));
                    if k == 1 {
                        painter.rect_filled(row, lp.r.min(4.0), lp.sel_bg);
                        if lp.sel_bar {
                            painter.rect_filled(Rect::from_min_size(row.min + vec2(0.0, 3.0), vec2(2.0, 6.0)), 1.0, lp.accent);
                        }
                    }
                    let c = if k == 1 { lp.sel_text } else { lp.muted };
                    painter.rect_filled(Rect::from_min_size(row.min + vec2(6.0, 4.0), vec2(40.0 - k as f32 * 5.0, 4.0)), 2.0, c);
                }
                for k in 0..3 {
                    painter.rect_filled(Rect::from_min_size(side.min + vec2(6.0, 12.0 + k as f32 * 12.0), vec2(20.0, 4.0)), 2.0, lp.muted);
                }
                painter.circle_filled(main.right_bottom() - vec2(12.0, 12.0), 5.0, lp.accent);
                let on = *look == l;
                painter.rect_stroke(
                    r,
                    cr,
                    Stroke::new(if on { 2.0 } else { 1.0 }, if on { pal.accent } else { pal.border }),
                    egui::StrokeKind::Outside,
                );
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    *look = l;
                }
                ui.label(RichText::new(l.label()).size(theme::TEXT_M).color(if on { pal.accent } else { pal.text }));
            });
        }
    });
    set_hint(ui, pal, look.blurb());

    let l = *look;
    let p = &mut looks[l.index()];
    ui.add_space(theme::SP_S);
    ui.horizontal(|ui| {
        set_heading(ui, &trf!("Customize {}", l.label()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(tr!("Reset to defaults")).clicked() {
                *p = LookPrefs::defaults(l);
            }
        });
    });
    set_hint(ui, pal, tr!("Every design keeps its own settings, so you can switch back and forth."));
    ui.add_space(theme::SP_XS);
    egui::Grid::new("look_grid")
        .num_columns(2)
        .spacing(vec2(theme::SP_L, theme::SP_S))
        .min_col_width(150.0)
        .show(ui, |ui| {
            ui.label(tr!("Theme"));
            ui.horizontal(|ui| {
                for t in ThemeChoice::ALL {
                    ui.radio_value(&mut p.mode, t, t.label());
                }
            });
            ui.end_row();

            ui.label(tr!("Accent color"));
            ui.horizontal(|ui| {
                let dark = ui.ctx().theme() == egui::Theme::Dark;
                let mut choices: Vec<(AccentChoice, Color32, String)> =
                    vec![(AccentChoice::Theme, LookPrefs { accent: AccentChoice::Theme, ..*p }.accent_color(l, dark), trf!("{} default", l.label()))];
                for (i, (name, d, li)) in theme::ACCENTS.iter().enumerate() {
                    let c = if dark { *d } else { *li };
                    choices.push((AccentChoice::Preset(i), Color32::from_rgb(c[0], c[1], c[2]), crate::i18n::color(name).to_owned()));
                }
                for (choice, c, name) in choices {
                    let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
                    ui.painter().circle_filled(r.center(), 9.0, c);
                    if p.accent == choice {
                        ui.painter().circle_stroke(r.center(), 11.0, Stroke::new(1.5, pal.text));
                    }
                    if resp.on_hover_text(name).clicked() {
                        p.accent = choice;
                    }
                }
                let mut rgb = match p.accent {
                    AccentChoice::Custom(c) => c,
                    _ => {
                        let c = p.accent_color(l, dark);
                        [c.r(), c.g(), c.b()]
                    }
                };
                ui.add_space(theme::SP_XS);
                if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).on_hover_text(tr!("Any color")).changed() {
                    p.accent = AccentChoice::Custom(rgb);
                }
            });
            ui.end_row();

            ui.label(tr!("Selected row"));
            ui.horizontal(|ui| {
                for s in SelStyle::ALL {
                    ui.radio_value(&mut p.sel, s, s.label());
                }
            });
            ui.end_row();

            ui.label(tr!("Corner radius"));
            ui.add(egui::Slider::new(&mut p.radius, 0.0..=14.0).suffix(" px").fixed_decimals(0));
            ui.end_row();

            ui.label(tr!("Space between panels"));
            ui.add(egui::Slider::new(&mut p.gap, 0.0..=20.0).suffix(" px").fixed_decimals(0))
                .on_hover_text(tr!("0 joins the panels; more turns each panel into a rounded tile"));
            ui.end_row();

            if l == Look::Glass {
                ui.label(tr!("Clearness"));
                ui.add(egui::Slider::new(&mut p.clarity, 5.0..=80.0).suffix(" %").fixed_decimals(0))
                    .on_hover_text(tr!("How much of your wallpaper shows through the glass. More looks bolder, less is easier to read."));
                ui.end_row();
            }

            ui.label(tr!("Lines"));
            ui.checkbox(&mut p.bold_rules, tr!("Bold ink lines between panels"));
            ui.end_row();

            ui.label(tr!("Folder title"));
            ui.checkbox(&mut p.title_header, tr!("Big folder name above the files"));
            ui.end_row();

            ui.label(tr!("Font"));
            let font = match l {
                Look::Classic => "Segoe UI",
                Look::Swiss => "Inter and Inter Display",
                Look::Fluent => "Segoe UI Variable",
                Look::Bento => theme::bento_font(),
                Look::Glass => if cfg!(windows) { "Segoe UI" } else { "Inter" },
            };
            ui.checkbox(&mut p.theme_font, trf!("Use the design's font ({font}); off: the system font"));
            ui.end_row();
        });

    set_heading(ui, tr!("Layout"));
    egui::Grid::new("look_layout")
        .num_columns(2)
        .spacing(vec2(theme::SP_L, theme::SP_S))
        .min_col_width(150.0)
        .show(ui, |ui| {
            ui.label(tr!("Sidebar"));
            ui.horizontal(|ui| {
                ui.radio_value(&mut p.sidebar, Side::Left, tr!("Left"));
                ui.radio_value(&mut p.sidebar, Side::Right, tr!("Right"));
            });
            ui.end_row();
            ui.label(tr!("Preview pane"));
            ui.horizontal(|ui| {
                ui.radio_value(&mut p.preview, PreviewAt::Right, tr!("Right"));
                ui.radio_value(&mut p.preview, PreviewAt::Bottom, tr!("Below the files"));
            });
            ui.end_row();
            ui.label(tr!("Top bar (path, search, views)"));
            ui.horizontal(|ui| {
                ui.radio_value(&mut p.toolbar, Edge::Top, tr!("Top"));
                ui.radio_value(&mut p.toolbar, Edge::Bottom, tr!("Bottom"));
            });
            ui.end_row();
        });
    set_hint(ui, pal, tr!("Layout choices also belong to the design they were made in."));
}

/// The General page of Settings.
fn general_page(ui: &mut Ui, pal: &Palette, g: &mut General) {
    set_heading(ui, tr!("Language"));
    egui::ComboBox::from_id_salt("language").width(220.0).selected_text(g.language.label()).show_ui(ui, |ui| {
        for l in LangChoice::ALL {
            ui.selectable_value(&mut g.language, l, l.label());
        }
    });

    set_heading(ui, tr!("Sorting"));
    ui.label(tr!("When you change the sort order, it applies to:"));
    ui.radio_value(&mut g.sort_global, false, tr!("Only the folder you are in (each folder remembers its own)"));
    ui.radio_value(&mut g.sort_global, true, tr!("All folders"));
    ui.add_space(theme::SP_XS);
    ui.checkbox(&mut g.folders_first, tr!("Folders first (off: folders sort in with the files)"));
    set_hint(ui, pal, tr!("Ctrl+Shift+S opens the sort menu; G there switches the first choice, F folders first for the folder you are in."));

    set_heading(ui, tr!("Thumbnails"));
    ui.checkbox(&mut g.list_thumbs, tr!("Show pictures of images and PDFs in Columns and Details"));
    ui.add_space(theme::SP_XS);
    egui::Grid::new("settings_sizes")
        .num_columns(2)
        .spacing(vec2(theme::SP_L, theme::SP_S))
        .min_col_width(220.0)
        .show(ui, |ui| {
            ui.label(tr!("Row height in Columns and Details"));
            ui.add(egui::Slider::new(&mut g.row_h, ROW_H..=MAX_ROW_H).suffix(" px").fixed_decimals(0));
            ui.end_row();
            ui.label(tr!("Size in the Thumbnails layout"));
            ui.add(egui::Slider::new(&mut g.thumb_size, MIN_THUMB..=MAX_THUMB).suffix(" px").fixed_decimals(0));
            ui.end_row();
        });
    set_hint(ui, pal, tr!("Ctrl+mouse wheel or Ctrl+Plus and Ctrl+Minus change these sizes in the layout you are in. Ctrl+3 shows the Thumbnails layout."));

    set_heading(ui, tr!("Browsing"));
    ui.checkbox(&mut g.show_hidden, tr!("Show hidden files"));
    ui.checkbox(&mut g.git, tr!("Show git status on icons"));
    ui.checkbox(&mut g.search_new_tab, tr!("Open searches in a new tab"));
    ui.checkbox(&mut g.term_follow, tr!("The terminal panel follows the folder in front"));
    if cfg!(unix) {
        ui.checkbox(&mut g.ask_to_run, tr!("Ask before running a program (executable files, AppImages, scripts)"));
    }

    set_heading(ui, tr!("Moving files"));
    ui.checkbox(&mut g.check_moves, tr!("When moving to another drive, check every copy before the original is deleted"));
    set_hint(ui, pal, tr!("CircleBack reads each copy back from the drive and compares it with the original. If they differ, the original stays. Moves take longer this way, up to about twice as long."));

    bin_ui::settings(ui, pal, &mut g.bin, &mut g.bin_days);

    set_heading(ui, tr!("Window"));
    ui.checkbox(&mut g.custom_titlebar, tr!("Tabs in the title bar (CircleBack draws the window buttons)"));
    ui.add_enabled_ui(g.custom_titlebar, |ui| {
        ui.horizontal(|ui| {
            ui.label(tr!("Close, minimize and maximize:"));
            ui.radio_value(&mut g.buttons_left, true, tr!("On the left"));
            ui.radio_value(&mut g.buttons_left, false, tr!("On the right"));
        });
    });
    set_hint(
        ui,
        pal,
        if cfg!(windows) {
            tr!("With tabs off, Windows draws its usual title bar, with Snap Layouts on the maximize button.")
        } else {
            tr!("With tabs off, the desktop draws its usual title bar and buttons.")
        },
    );
}

/// A section title on a Settings page. The first one on a page sits right
/// under the tabs; the others get a larger gap above.
fn set_heading(ui: &mut Ui, title: &str) {
    let first = ui.min_rect().height() < 1.0;
    ui.add_space(if first { 0.0 } else { theme::SP_XL - theme::SP_XS });
    ui.label(RichText::new(title).size(theme::TEXT_L).strong());
    ui.add_space(theme::SP_XS);
}

/// Explanatory text under a setting.
fn set_hint(ui: &mut Ui, pal: &Palette, text: &str) {
    ui.add_space(2.0);
    ui.add(egui::Label::new(RichText::new(text).size(theme::TEXT_S).color(pal.muted)).wrap());
}

/// A small arrow showing a sort direction: up for ascending.
fn paint_arrow(p: &egui::Painter, r: Rect, ascending: bool, color: Color32) {
    paint_glyph(p, r, if ascending { Glyph::ArrowUp } else { Glyph::ArrowDown }, color);
}

/// How wide `label_button` is with this word; without one there is only the icon.
fn label_button_width(ui: &Ui, text: &str) -> f32 {
    if text.is_empty() {
        return 30.0;
    }
    34.0 + ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), FontId::proportional(theme::TEXT_M), Color32::WHITE).size().x)
}

/// A flat button with an icon and a word.
fn label_button(ui: &mut Ui, pal: &Palette, g: Glyph, text: &str, enabled: bool) -> egui::Response {
    let font = FontId::proportional(theme::TEXT_M);
    let w = label_button_width(ui, text);
    let (r, resp) = ui.allocate_exact_size(vec2(w, 28.0), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.painter().rect_filled(r, pal.pill(6.0, r.height()), if pal.glass() { pal.hover } else { pal.hover_solid() });
    }
    let c = if enabled { pal.text } else { pal.faint };
    paint_glyph(ui.painter(), Rect::from_center_size(r.left_center() + vec2(15.0, 0.0), vec2(15.0, 15.0)), g, c);
    ui.painter().text(r.left_center() + vec2(28.0, 0.0), Align2::LEFT_CENTER, text, font, c);
    resp
}

fn small_toggle(ui: &mut Ui, pal: &Palette, g: Glyph, on: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 24.0), Sense::click());
    if on {
        ui.painter().rect_filled(rect, pal.pill(4.0, rect.height()), pal.tint(0.18));
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, pal.pill(4.0, rect.height()), pal.hover);
    }
    paint_glyph(
        ui.painter(),
        Rect::from_center_size(rect.center(), vec2(15.0, 15.0)),
        g,
        if on { pal.accent } else { pal.muted },
    );
    resp
}

const TOOLBAR_SEP_W: f32 = 12.0;

fn toolbar_sep(ui: &mut Ui, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(TOOLBAR_SEP_W, 30.0), Sense::hover());
    ui.painter().vline(
        rect.center().x,
        (rect.top() + 6.0)..=(rect.bottom() - 6.0),
        Stroke::new(1.0, pal.border),
    );
}

enum SideIcon {
    Glyph(Glyph),
    /// A glyph in its own color (known folders).
    Tinted(Glyph, Color32),
    /// A painted folder in a color, with an optional emblem.
    Folder(Color32, Option<Glyph>),
}

/// A plain click on blank space (Ctrl or Shift keep the selection, like Explorer).
fn blank_click(r: &egui::Response) -> bool {
    !r.ctx.input(|i| i.modifiers.command || i.modifiers.shift)
}

fn side_item(
    ui: &mut Ui,
    pal: &Palette,
    icon: SideIcon,
    label: &str,
    meta: &str,
    selected: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, if pal.glass() { pal.r } else { 6.0 }, pal.tint(if pal.glass() { 0.24 } else { 0.16 }));
    } else if resp.hovered() {
        p.rect_filled(rect, if pal.glass() { pal.r } else { 6.0 }, pal.hover);
    }
    let ir = Rect::from_center_size(rect.left_center() + vec2(18.0, 0.0), vec2(15.0, 15.0));
    match icon {
        SideIcon::Glyph(g) => paint_glyph(p, ir, g, pal.muted),
        SideIcon::Tinted(g, c) => paint_glyph(p, ir, g, c),
        SideIcon::Folder(c, e) => theme::paint_folder(p, ir, c, e, false),
    }
    let meta_w = if meta.is_empty() {
        0.0
    } else {
        let g = p.layout_no_wrap(meta.to_owned(), FontId::proportional(theme::TEXT_S), pal.muted);
        let w = g.size().x;
        p.galley(
            egui::pos2(rect.right() - 8.0 - w, rect.center().y - g.size().y / 2.0),
            g,
            pal.muted,
        );
        w + 12.0
    };
    p.with_clip_rect(Rect::from_min_max(
        rect.min,
        egui::pos2(rect.right() - 8.0 - meta_w, rect.bottom()),
    ))
    .text(
        rect.left_center() + vec2(36.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(theme::TEXT_M),
        if selected { pal.text } else { pal.text.gamma_multiply(0.92) },
    );
    resp
}

fn side_item_muted(ui: &mut Ui, pal: &Palette, g: Glyph, label: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, pal.hover);
    }
    paint_glyph(
        ui.painter(),
        Rect::from_center_size(rect.left_center() + vec2(18.0, 0.0), vec2(12.0, 12.0)),
        g,
        pal.muted,
    );
    ui.painter().text(
        rect.left_center() + vec2(36.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(theme::TEXT_M),
        pal.muted,
    );
    resp
}

/// A right-click on an item: its menu acts on the active column's selection,
/// so that has to be this item (or the selection it is part of).
fn menu_aim(col: usize, e: &Entry, selected: bool) -> Action {
    if selected {
        // Keeps a multi-selection. The folder of an open column is still
        // selected in its parent while a deeper column is active.
        Action::FocusColumn(col)
    } else {
        Action::Select {
            col,
            path: e.path.clone(),
            is_dir: e.is_dir,
        }
    }
}

/// The item selected in `c` when it is exactly one.
fn single_selected(c: &Column) -> Option<&Path> {
    // With several selected, `selected` is only where the cursor is.
    c.selected.as_deref().filter(|_| c.marked.is_empty())
}

/// Where a list row takes the mouse: as wide as its shape, and as high as its
/// line plus half the blank space (`gap`) on either side. Rows meet, so a click
/// between two names picks one of them instead of counting as blank space.
fn row_zone(shape: Rect, line: Rect, gap: f32) -> Rect {
    Rect::from_x_y_ranges(shape.x_range(), line.y_range().expand(gap / 2.0))
}

/// Widths of the active column and of the folder open next to it, narrowed
/// where needed so that both show in `area`. The active column keeps at least
/// half, or all but a small column if its width was `set` by hand. Windows too
/// small for two columns leave both as they are.
fn share_width(active: f32, set: bool, open: f32, area: f32) -> (f32, f32) {
    let half = area / 2.0;
    if active + open <= area || half < MIN_COL_W {
        return (active, open);
    }
    let keep = if set { half.max(area - MIN_AUTO_COL_W) } else { half };
    let a = active.min(keep.max(area - open));
    (a, open.min(area - a))
}

/// Leaves out fields until the rest fit in `room`, so names stay readable in
/// a squeezed column. The size (or item count) goes last.
fn drop_fields(fields: &mut Vec<Field>, room: f32) {
    for f in [Field::Kind, Field::Created, Field::Modified, Field::Size] {
        if fields.iter().map(|f| f.width(true)).sum::<f32>() <= room {
            break;
        }
        fields.retain(|x| *x != f);
    }
}

/// The folder shown in the column after `col`.
fn open_child(columns: &[Column], col: usize) -> Option<&Path> {
    columns.get(col + 1).map(|c| c.dir.as_path())
}

/// A click on blank space in column `col`: the folder open right after it
/// stays, anything deeper closes. So the last column survives a click in its
/// parent and closes on a click in its grandparent.
fn close_past_child(columns: &mut Vec<Column>, col: usize) {
    if columns.len() > col + 2 {
        columns.truncate(col + 2);
        // What it had selected was the folder that just closed.
        let child = &mut columns[col + 1];
        child.selected = None;
        child.sel_hint = None;
        child.anchor = None;
    }
}

/// Columns from the root down to `dir`, each with its child on the path selected.
fn chain_columns(dir: &Path) -> Vec<Column> {
    let chain = fs::ancestors_from_root(dir);
    let mut cols: Vec<Column> = chain.iter().map(|d| Column::new(d.clone())).collect();
    for i in 0..chain.len().saturating_sub(1) {
        cols[i].selected = Some(chain[i + 1].clone());
    }
    if let Some(last) = cols.last_mut() {
        last.select_first = true;
        last.overview = fs::is_drives(dir);
    }
    cols
}

fn system_theme(t: ThemeChoice) -> egui::SystemTheme {
    match t {
        ThemeChoice::System => egui::SystemTheme::SystemDefault,
        ThemeChoice::Dark => egui::SystemTheme::Dark,
        ThemeChoice::Light => egui::SystemTheme::Light,
    }
}

fn multi_summary(ui: &mut Ui, count: usize, files: usize, bytes: u64) {
    ui.vertical_centered(|ui| {
        ui.add_space(40.0);
        ui.label(
            RichText::new(trf!("{count} items selected"))
                .strong()
                .size(theme::TEXT_L),
        );
        ui.add_space(theme::SP_S);
        if files > 0 {
            ui.label(
                RichText::new(format!("{}, {}", crate::i18n::files(files as u64), fs::format_size(bytes)))
                .weak(),
            );
        }
    });
}

fn nothing_selected(ui: &mut Ui, pal: &Palette) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(tr!("Nothing selected")).color(pal.muted));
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

/// Drag source for Wayland windows (None on X11, or when it can't be set up).
#[cfg(target_os = "linux")]
fn wayland_dragger(frame: &eframe::Frame) -> Option<crate::wl_drag::Dragger> {
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    let RawDisplayHandle::Wayland(d) = frame.display_handle().ok()?.as_raw() else {
        return None;
    };
    let RawWindowHandle::Wayland(w) = frame.window_handle().ok()?.as_raw() else {
        return None;
    };
    // Safety: winit keeps the display and the window's surface for as long
    // as the app runs.
    if let Err(e) = unsafe { crate::wl_activate::init(d.display.as_ptr(), w.surface.as_ptr()) } {
        crate::crash::log(&format!("Wayland window activation unavailable: {e}"));
    }
    match unsafe { crate::wl_drag::Dragger::new(d.display.as_ptr(), w.surface.as_ptr()) } {
        Ok(drag) => Some(drag),
        Err(e) => {
            crate::crash::log(&format!("Wayland drag and drop unavailable: {e}"));
            None
        }
    }
}

fn native_hwnd(frame: &eframe::Frame) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Whether a text box (not just any widget) has the keyboard.
/// Text on the system clipboard, for Ctrl+V in text boxes.
fn paste_text() -> Option<String> {
    #[cfg(windows)]
    {
        if let Ok(t) = clipboard_win::get_clipboard_string() {
            return Some(t);
        }
    }
    let t = arboard::Clipboard::new().ok().and_then(|mut c| c.get_text().ok());
    // GNOME's Wayland has no data-control protocol, and the X11 bridge can
    // miss text copied in Wayland apps: ask wl-paste then.
    #[cfg(target_os = "linux")]
    if t.as_deref().is_none_or(str::is_empty) && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        if let Ok(o) = std::process::Command::new("wl-paste").args(["--no-newline", "--type", "text/plain;charset=utf-8"]).output() {
            if o.status.success() && !o.stdout.is_empty() {
                return Some(String::from_utf8_lossy(&o.stdout).into_owned());
            }
        }
    }
    t
}

fn text_has_focus(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.focused())
        .is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

/// A menu row with an on/off switch on the right (and an optional key).
/// The label lines up with the plain menu items above and below.
fn menu_toggle(ui: &mut Ui, pal: &Palette, label: &str, on: bool, keys: &str) -> egui::Response {
    menu_row(ui, pal, label, keys, |p, r| {
        let sw = Rect::from_center_size(r.center(), vec2(26.0, 14.0));
        p.rect_filled(sw, 7.0, if on { pal.accent } else { pal.border });
        let x = if on { sw.right() - 7.0 } else { sw.left() + 7.0 };
        p.circle_filled(egui::pos2(x, sw.center().y), 5.0, if on { Color32::WHITE } else { pal.muted });
    })
}

/// A menu row that is one of several choices; the chosen one has a check.
fn menu_pick(ui: &mut Ui, pal: &Palette, label: &str, chosen: bool) -> egui::Response {
    menu_row(ui, pal, label, "", |p, r| {
        if chosen {
            paint_glyph(p, Rect::from_center_size(r.center(), vec2(14.0, 14.0)), Glyph::Check, pal.accent);
        }
    })
}

fn menu_row(ui: &mut Ui, pal: &Palette, label: &str, keys: &str, right: impl FnOnce(&egui::Painter, Rect)) -> egui::Response {
    let pad = ui.spacing().button_padding.x;
    let font = FontId::proportional(theme::TEXT_M);
    let tw = |t: &str| ui.fonts_mut(|f| f.layout_no_wrap(t.to_owned(), font.clone(), pal.text).size().x);
    let keys_w = if keys.is_empty() { 0.0 } else { tw(keys) + theme::SP_S };
    let want = pad + tw(label) + theme::SP_L + keys_w + 26.0 + pad;
    // As wide as the menu already is, never wider than needed.
    let w = want.max(ui.min_rect().width()).max(200.0).min(ui.available_width().max(want));
    let (r, resp) = ui.allocate_exact_size(vec2(w, ui.spacing().interact_size.y), Sense::click());
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(r, if pal.glass() { pal.r } else { theme::RADIUS as f32 }, if pal.glass() { pal.accent.gamma_multiply(MENU_GLOW) } else { pal.hover_solid() });
    }
    p.text(r.left_center() + vec2(pad, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(theme::TEXT_M), pal.text);
    let sw = Rect::from_center_size(r.right_center() - vec2(pad + 13.0, 0.0), vec2(26.0, r.height()));
    right(p, sw);
    if !keys.is_empty() {
        p.text(sw.left_center() - vec2(theme::SP_S, 0.0), Align2::RIGHT_CENTER, keys, FontId::proportional(theme::TEXT_M), pal.muted);
    }
    resp
}

/// A small gray heading inside a menu, lined up with the items.
fn menu_caption(ui: &mut Ui, pal: &Palette, text: &str) -> egui::Response {
    let pad = ui.spacing().button_padding.x;
    ui.horizontal(|ui| {
        ui.add_space(pad);
        ui.label(RichText::new(text).size(theme::TEXT_S).color(pal.muted))
    })
    .inner
}

/// The main button of a dialog (OK, Rename, Select): filled with the accent.
fn primary_button(ui: &Ui, text: &str) -> egui::Button<'static> {
    let accent = ui.visuals().hyperlink_color;
    egui::Button::new(RichText::new(text.to_owned()).color(Color32::WHITE)).fill(accent.gamma_multiply(0.85))
}

fn sort_label(key: SortKey) -> String {
    let name = match key {
        SortKey::Name => tr!("Name"),
        SortKey::Modified => tr!("Modified"),
        SortKey::Created => tr!("Created"),
        SortKey::Kind => tr!("Type"),
        SortKey::Size => tr!("Size"),
    };
    sort_text(name)
}

fn sort_text(name: &str) -> String {
    trf!("Sort: {name}")
}

/// A progress bar whose empty part shows on every background (egui's own
/// track is the panel's color in some designs).
fn thin_bar(ui: &mut Ui, pal: &Palette, frac: f32, width: f32, fill: Color32) {
    ui.scope(|ui| {
        ui.visuals_mut().extreme_bg_color = pal.text.gamma_multiply(0.18);
        ui.add(egui::ProgressBar::new(frac).desired_width(width).desired_height(6.0).fill(fill));
    });
}

/// A progress bar with its text beside it. Never on the bar: no one color
/// reads well on both the filled and the empty part.
fn labeled_bar(ui: &mut Ui, pal: &Palette, frac: f32, text: &str, width: f32, fill: Color32) {
    const TEXT_W: f32 = 62.0;
    let gap = theme::SP_S;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        thin_bar(ui, pal, frac, (width - TEXT_W - gap).max(40.0), fill);
        // A fixed width, so the bar doesn't move when the text changes.
        ui.allocate_ui_with_layout(vec2(TEXT_W, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(TEXT_W);
            ui.add(egui::Label::new(RichText::new(text).size(theme::TEXT_S).color(pal.text)).extend());
        });
    });
}

/// A compact button for rows and headings: small text, but always with room
/// around it (egui's own small button has none above and below, so tall fonts
/// touch its edges). A long text is cut to the space left in the row.
pub fn mini_button(ui: &mut Ui, text: impl Into<String>) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = vec2(theme::SP_S + 1.0, 3.0);
        ui.spacing_mut().interact_size.y = 22.0;
        ui.add(egui::Button::new(RichText::new(text).size(theme::TEXT_S)).truncate())
    })
    .inner
}

/// Strength of the accent under the pointer in Glass menus.
const MENU_GLOW: f32 = 0.38;

/// Menus: roomier items, the same everywhere.
fn menu_look(ui: &mut Ui) {
    ui.spacing_mut().button_padding = vec2(theme::SP_S, 3.0);
    ui.spacing_mut().interact_size.y = 24.0;
    ui.spacing_mut().item_spacing.y = 1.0;
    // Glass menus light up in the accent color.
    if ui.visuals().popup_shadow == egui::Shadow::NONE {
        let v = ui.visuals_mut();
        let c = v.hyperlink_color.gamma_multiply(MENU_GLOW);
        v.widgets.hovered.weak_bg_fill = c;
        v.widgets.open.weak_bg_fill = c;
    }
    ui.set_min_width(200.0);
}

fn setup_style(ctx: &egui::Context) {
    use egui::TextStyle as TS;
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TS::Small, FontId::proportional(theme::TEXT_S)),
            (TS::Body, FontId::proportional(theme::TEXT_M)),
            (TS::Button, FontId::proportional(theme::TEXT_M)),
            (TS::Heading, FontId::proportional(theme::TEXT_XL)),
            (TS::Monospace, FontId::monospace(theme::TEXT_S + 0.5)),
        ]
        .into();
        s.spacing.item_spacing = vec2(6.0, 4.0);
        s.spacing.button_padding = vec2(10.0, 4.0);
        s.spacing.icon_width = 16.0;
        s.spacing.icon_width_inner = 9.0;
        s.spacing.icon_spacing = 8.0;
        s.spacing.menu_margin = egui::Margin::same(6);
        s.spacing.window_margin = egui::Margin::same(theme::SP_L as i8);
        s.spacing.slider_width = 200.0;
        s.interaction.selectable_labels = false;
        s.visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    });
}

/// The window edge under `pos` to resize by, and its cursor. None when maximized.
fn resize_edge(ctx: &egui::Context, pos: egui::Pos2) -> Option<(egui::ResizeDirection, egui::CursorIcon)> {
    if ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
        return None;
    }
    let r = ctx.content_rect();
    let m = 5.0;
    let (l, rt, t, b) = (
        pos.x < r.left() + m,
        pos.x > r.right() - m,
        pos.y < r.top() + m,
        pos.y > r.bottom() - m,
    );
    use egui::{CursorIcon as C, ResizeDirection as D};
    match (l, rt, t, b) {
        (true, _, true, _) => Some((D::NorthWest, C::ResizeNwSe)),
        (_, true, true, _) => Some((D::NorthEast, C::ResizeNeSw)),
        (true, _, _, true) => Some((D::SouthWest, C::ResizeNeSw)),
        (_, true, _, true) => Some((D::SouthEast, C::ResizeNwSe)),
        (true, ..) => Some((D::West, C::ResizeHorizontal)),
        (_, true, ..) => Some((D::East, C::ResizeHorizontal)),
        (_, _, true, _) => Some((D::North, C::ResizeVertical)),
        (_, _, _, true) => Some((D::South, C::ResizeVertical)),
        _ => None,
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.hwnd.is_none() {
            self.hwnd = native_hwnd(frame);
            if let Some(h) = self.hwnd {
                crate::elevate::set_owner_window(h);
            }
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| crate::crash::log("first frame"));
        }
        if self.on_screen.check(self.hwnd) {
            ctx.request_repaint();
        }
        #[cfg(target_os = "linux")]
        if !self.wl_drag_tried {
            self.wl_drag_tried = true;
            self.wl_drag = wayland_dragger(frame);
        }
        self.open_requests(&ctx);
        self.icons.poll(&ctx);
        self.thumbs.poll(&ctx);
        self.handle_drops(&ctx);
        self.row_zones.clear();
        self.col_zones.clear();
        self.spring_zones.clear();
        self.loader.poll();
        self.undo_from_before(false);
        self.poll_rules();
        let ended = self.ops.poll();
        self.note_new_jobs(ended.iter().map(|e| e.0).max());
        for (id, r) in ended {
            let from = self.job_from.iter().position(|j| j.0 == id).map(|k| self.job_from.remove(k));
            if r.auto {
                self.auto_sorted(r.message, r.is_error, r.undo);
                continue;
            }
            // Whoever went on to select something else keeps that.
            let c = &self.columns[self.active];
            if let (Some(p), Some((_, dir, selected))) = (r.select, from)
                && c.marked.is_empty()
                && c.selected == selected
                && self.current_dir() == dir
            {
                self.pending_select = Some(p);
            }
            self.eject_done(id);
            self.refresh_results(r.undo.as_ref());
            self.cleanup_ops_done(id, &r.no_trash);
            if let Some(c) = self.compare.as_mut() {
                c.touch();
            }
            self.usage_ops_done();
            if let Some(u) = r.undo {
                crate::undo::push(&mut self.undo_stack, u);
            }
            if !r.no_trash.is_empty() {
                self.ask_delete.extend(r.no_trash);
            }
            self.status = Some((r.message, r.is_error));
            let dir = self.current_dir();
            self.loader.request(&dir);
        }
        if self.dialog.is_none() && !self.ask_delete.is_empty() {
            let paths = std::mem::take(&mut self.ask_delete);
            self.dialog = Some(Dialog::ConfirmDelete { paths, no_trash: true });
        }
        self.counts.poll();
        self.git.poll();
        self.updater.poll(&ctx);
        self.nearby_poll();
        self.cleanup_poll();
        self.compare_poll();
        self.usage_poll();
        self.health.poll();
        self.bin_poll();
        if let Some(t) = self.search_restart {
            if t.elapsed() > std::time::Duration::from_millis(180) {
                self.apply(Action::StartSearch);
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(60));
            }
        }
        let prefs = self.prefs();
        if self.fonts_for != (self.look, prefs.theme_font, crate::i18n::lang()) {
            self.fonts_for = (self.look, prefs.theme_font, crate::i18n::lang());
            theme::load_fonts(&ctx, self.look, prefs.theme_font);
        }
        self.pal = Palette::of(&ctx, self.look, &prefs);
        if self.logo_key != Some((self.look, self.pal.accent)) {
            self.logo_key = Some((self.look, self.pal.accent));
            crate::logo::apply(&ctx, self.hwnd, self.look, self.pal.accent);
        }
        let pal = self.pal;
        self.resize_edges(&ctx);
        self.text_clipboard_shortcuts(&ctx);
        if self.term_focus && ctx.input(|i| i.pointer.any_pressed()) {
            let pos = ctx.input(|i| i.pointer.interact_pos());
            if !pos.zip(self.term_rect).is_some_and(|(p, r)| r.contains(p)) {
                self.term_focus = false;
            }
        }
        if (self.side_focus.is_some() || self.ring.is_some()) && ctx.input(|i| i.pointer.any_click()) {
            self.side_focus = None;
            self.ring = None;
        }
        self.handle_keys(&ctx);
        self.fixups();
        self.track_recent();

        // Every look is drawn with the same panels; a look's settings move
        // them around (sidebar side, preview below, top bar at the bottom) and,
        // with a gap, turn each one into a rounded tile on a canvas.
        let prefs = self.prefs();
        let g = pal.gap.round().clamp(0.0, 40.0);
        let tiled = g > 0.0;
        let half = (g / 2.0).round() as i8;
        let rt = pal.r_tile().round() as u8;
        let seps = !tiled;
        // Fluent: the files sit on a white sheet with a rounded corner over the mica.
        let sheet = pal.look == Look::Fluent && !tiled;
        let sheet_r = (pal.r + 4.0).round() as u8;
        let glass = pal.glass();
        if glass {
            self.backdrop.update(&ctx, pal.dark);
            let p = ctx.layer_painter(egui::LayerId::background());
            let all = ctx.content_rect();
            self.backdrop.paint(&p, all, crate::backdrop::place_on_monitor(self.hwnd), pal.canvas);
            p.rect_filled(all, 0.0, pal.wash);
        } else if tiled || sheet {
            ctx.layer_painter(egui::LayerId::background()).rect_filled(ctx.content_rect(), 0.0, pal.canvas);
        }
        // Glass draws the top bar, sidebar and status line straight on the window.
        let on_glass = |c: Color32| if glass { Color32::TRANSPARENT } else { c };
        let bar = |fill: Color32, x: i8, y: i8| {
            let f = egui::Frame::new()
                .fill(fill)
                .inner_margin(egui::Margin::symmetric(x, y));
            if glass && fill == Color32::TRANSPARENT {
                // Straight on the glass: no tile, only its margins.
                f.outer_margin(egui::Margin::symmetric(half, 0))
            } else if tiled {
                f.outer_margin(egui::Margin::same(half)).corner_radius(rt)
            } else {
                f
            }
        };
        egui::Panel::top("tabs")
            .frame(egui::Frame::new().fill(if glass { Color32::TRANSPARENT } else if tiled { pal.canvas } else { pal.tabbar }))
            .exact_size(TAB_STRIP_H)
            .show_separator_line(false)
            .show(ui, |ui| self.tab_strip(ui));
        if tiled {
            // The window edges get the same gap as the space between tiles.
            for (id, side) in [("pad_l", 0), ("pad_r", 1), ("pad_b", 2)] {
                let f = egui::Frame::new();
                match side {
                    0 => egui::Panel::left(id).frame(f).exact_size(half as f32).show_separator_line(false).resizable(false).show(ui, |_| {}),
                    1 => egui::Panel::right(id).frame(f).exact_size(half as f32).show_separator_line(false).resizable(false).show(ui, |_| {}),
                    _ => egui::Panel::bottom(id).frame(f).exact_size(half as f32).show_separator_line(false).resizable(false).show(ui, |_| {}),
                };
            }
        }
        if prefs.toolbar == theme::Edge::Top {
            egui::Panel::top("toolbar")
                .frame(bar(on_glass(pal.chrome), if glass { 4 } else { 8 }, 7))
                .show_separator_line(seps)
                .show(ui, |ui| self.toolbar(ui));
        }
        if prefs.toolbar == theme::Edge::Bottom {
            egui::Panel::bottom("toolbar")
                .frame(bar(on_glass(pal.chrome), if glass { 4 } else { 8 }, 7))
                .show_separator_line(seps)
                .show(ui, |ui| self.toolbar(ui));
        }
        // The sidebar runs down to the bottom, and the status line starts beside
        // it: the item count belongs to the files, not under Nearby and Settings.
        let side = if prefs.sidebar == theme::Side::Left {
            egui::Panel::left("sidebar")
        } else {
            egui::Panel::right("sidebar")
        };
        side.resizable(true)
            .default_size(212.0)
            .size_range(150.0..=360.0)
            .frame(bar(on_glass(pal.sidebar), if glass { 2 } else { 8 }, 6))
            .show_separator_line(seps && !sheet)
            .show(ui, |ui| self.sidebar(ui));
        egui::Panel::bottom("status")
            .frame(bar(on_glass(if tiled { pal.chrome } else { pal.tabbar }), 12, 2))
            .show_separator_line(seps)
            .show(ui, |ui| self.status_bar(ui));
        if self.show_term {
            egui::Panel::bottom("terminal")
                .resizable(true)
                .default_size(230.0)
                .size_range(90.0..=700.0)
                .frame(bar(pal.chrome, 0, 0))
                .show_separator_line(seps)
                .show(ui, |ui| self.terminal_panel(ui));
        } else {
            self.term_rect = None;
        }
        let mut work = self.cleanup_work();
        work.extend(self.compare_work());
        work.extend(self.usage_work());
        if !self.ops.jobs.is_empty() || !work.is_empty() {
            egui::Panel::bottom("ops")
                .frame(bar(pal.chrome, 12, 6))
                .show_separator_line(seps)
                .show(ui, |ui| self.ops_panel(ui, work));
        }
        if self.nearby_panel_shown() {
            egui::Panel::bottom("nearby")
                .frame(bar(pal.chrome, 12, 6))
                .show_separator_line(seps)
                .show(ui, |ui| self.nearby_panel(ui));
        }
        // A page takes the place of everything about the files.
        let cleaning = self.page_open();
        if self.split && !cleaning {
            egui::Panel::bottom("fkeys")
                .frame(bar(on_glass(if tiled { pal.chrome } else { pal.tabbar }), 6, 3))
                .show_separator_line(false)
                .show(ui, |ui| self.fkey_bar(ui));
        }
        if self.show_preview && (!cleaning || self.cleanup.open && self.cleanup.reviewing()) {
            let under = ui.painter().add(egui::Shape::Noop);
            let pane = if glass { egui::Frame::new().outer_margin(egui::Margin::same(half)) } else { bar(pal.chrome, 0, 0) };
            let lo = if self.info_mode { 380.0 } else { 200.0 };
            let shown = if prefs.preview == theme::PreviewAt::Right {
                egui::Panel::right("preview")
                    .resizable(true)
                    .default_size(300.0)
                    .size_range(lo..=640.0)
                    .frame(pane)
                    .show_separator_line(seps)
                    .show(ui, |ui| self.preview_pane(ui))
            } else {
                egui::Panel::bottom("preview_b")
                    .resizable(true)
                    .default_size(260.0)
                    .size_range(140.0..=640.0)
                    .frame(pane)
                    .show_separator_line(seps)
                    .show(ui, |ui| self.preview_pane(ui))
            };
            if glass {
                ui.painter().set(under, pal.glass_shape(shown.response.rect.shrink(half as f32), rt as f32));
            }
        }
        // The folder title, the action bar and the files make one tile.
        let title = pal.title_header && self.search.is_none() && !cleaning;
        let action_bar = self.action_bar && !cleaning;
        let stack = [title, action_bar];
        let first = stack.iter().position(|x| *x);
        let part = |k: usize, fill: Color32, x: i8, y: i8| {
            let f = egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(x, y));
            if sheet && first == Some(k) {
                let mut c = egui::CornerRadius::ZERO;
                if prefs.sidebar == theme::Side::Left {
                    c.nw = sheet_r;
                } else {
                    c.ne = sheet_r;
                }
                return f.corner_radius(c);
            }
            if !tiled {
                return f;
            }
            let top = first == Some(k);
            let mut m = egui::Margin::same(half);
            if !top {
                m.top = 0;
            }
            m.bottom = 0;
            let mut c = egui::CornerRadius::ZERO;
            if top {
                c.nw = rt;
                c.ne = rt;
            }
            f.outer_margin(m).corner_radius(c)
        };
        // Title, action bar and files share one outline.
        let whole = ui.available_rect_before_wrap();
        self.sheet = whole.shrink(half as f32);
        if title {
            egui::Panel::top("title")
                .frame(part(0, pal.sheet, 22, 12))
                .show_separator_line(seps)
                .show(ui, |ui| self.title_header(ui));
        }
        if action_bar {
            egui::Panel::top("actionbar")
                .frame(part(1, pal.sheet, 8, 4))
                .show_separator_line(seps)
                .show(ui, |ui| {
                    if glass {
                        let r = ui.max_rect().expand2(vec2(8.0, 4.0));
                        ui.painter().with_clip_rect(r.expand(1.0)).hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, pal.divider));
                    }
                    self.action_bar_ui(ui)
                });
        }
        let mut center = egui::Frame::new().fill(pal.sheet);
        if tiled {
            let mut m = egui::Margin::same(half);
            let mut c = egui::CornerRadius::same(rt);
            if first.is_some() {
                m.top = 0;
                c.nw = 0;
                c.ne = 0;
            }
            center = center.outer_margin(m).corner_radius(c);
        } else if sheet && first.is_none() {
            let mut c = egui::CornerRadius::ZERO;
            if prefs.sidebar == theme::Side::Left {
                c.nw = sheet_r;
            } else {
                c.ne = sheet_r;
            }
            center = center.corner_radius(c);
        }
        egui::CentralPanel::default()
            .frame(center)
            .show(ui, |ui| {
                if self.usage.open {
                    self.usage_view(ui);
                } else if cleaning {
                    self.cleanup_view(ui);
                } else if self.split {
                    if self.compare.is_some() {
                        let m = egui::Margin::symmetric(theme::SP_M as i8, 6);
                        egui::Panel::top("compare")
                            .frame(egui::Frame::new().inner_margin(m))
                            .show_separator_line(false)
                            .show(ui, |ui| self.compare_bar(ui));
                    }
                    self.split_view(ui);
                } else {
                    self.drawing_focused = true;
                    self.pane_view(ui);
                }
            });
        if glass {
            let r = self.sheet;
            ui.painter().rect_stroke(r, rt as f32, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
            ui.painter().add(theme::lit_edge(r, rt as f32, pal.rim));
        }
        self.dialogs(&ctx);
        self.conflict_overlay(&ctx);
        self.update_window(&ctx);
        self.update_taskbar(&ctx);
        self.settings_window(&ctx);
        self.quick_look_overlay(&ctx);
        self.palette_window(&ctx);
        self.global_bar_window(&ctx);
        self.sort_picker_window(&ctx);
        self.nearby_windows(&ctx);
        self.news_coach(&ctx);
        self.ring_items = std::mem::take(&mut self.ring_items_next);
        if let Some((z, k)) = self.ring {
            if self.ring_items.get(k).is_none_or(|i| i.0 != z) {
                self.ring = None;
            }
        }
        self.ring_paint(&ctx);
        if pal.glass_menus() {
            crate::blur::frost_menus(&ctx, pal.chrome, pal.menu_radius().into(), pal.rim);
        }
        if self.custom_titlebar {
            // No system frame: draw a hairline border so the window has an edge.
            ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("frame")))
                .rect_stroke(
                    ctx.content_rect(),
                    0.0,
                    Stroke::new(1.0, pal.border),
                    egui::StrokeKind::Inside,
                );
        }
        if self.applied_titlebar != self.custom_titlebar {
            self.applied_titlebar = self.custom_titlebar;
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(!self.custom_titlebar));
        }

        for a in std::mem::take(&mut self.actions) {
            self.apply(a);
        }
        if self.release_after_drag {
            ctx.request_repaint();
        }
        if let Some(t) = self.copy_text.take() {
            ctx.copy_text(t);
        }
        // Windows: put copied text on the clipboard ourselves, straight
        // through Win32 (retrying while another app holds the clipboard),
        // instead of leaving it to the window layer.
        #[cfg(windows)]
        ctx.output_mut(|o| {
            o.commands.retain(|c| match c {
                egui::OutputCommand::CopyText(t) => {
                    clipboard_win::set_clipboard_string(t).is_err()
                }
                _ => true,
            })
        });
    }

    /// Tab switches panes in the split view. Take it before egui uses it to
    /// move keyboard focus between widgets.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if std::mem::take(&mut self.release_after_drag) {
            let pos = self.drop_pointer(ctx).unwrap_or(egui::Pos2::ZERO);
            raw.events.insert(
                0,
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::default(),
                },
            );
        }
        // The terminal has the keyboard: everything goes to the shell except
        // the keys that leave it (F4, Alt+arrows).
        if self.term_focus && self.show_term && self.dialog.is_none() && self.palette.is_none() && self.global_bar.is_none() && self.settings.is_none() {
            let keys = self.keymap.clone();
            let mut taken = Vec::new();
            raw.events.retain(|e| {
                let keep = match e {
                    egui::Event::Key { key, modifiers, .. } => {
                        let sc = keymap::Shortcut::from_event(*key, *modifiers);
                        let leave = [keymap::Command::Terminal, keymap::Command::FocusTop, keymap::Command::FocusBottom, keymap::Command::FocusSidebar, keymap::Command::FocusFiles, keymap::Command::Palette]
                            .iter()
                            .any(|c| keys.keys(*c).contains(&sc));
                        leave
                    }
                    egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Copy | egui::Event::Cut => false,
                    _ => true,
                };
                if !keep {
                    taken.push(e.clone());
                }
                keep
            });
            self.term_input.extend(taken);
            let _ = ctx;
            return;
        }
        // Settings is waiting for a new shortcut: take the next key press.
        if let Some(cmd) = self.settings.as_ref().and_then(|s| s.capture) {
            let hit = raw.events.iter().find_map(|e| match e {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if !keymap::is_modifier(*key) => Some((*key, *modifiers)),
                _ => None,
            });
            raw.events.retain(|e| {
                !matches!(
                    e,
                    egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_)
                )
            });
            // Ctrl+C/X/V arrive as clipboard events, not keys.
            if let Some((key, m)) = hit {
                if let Some(st) = self.settings.as_mut() {
                    st.capture = None;
                }
                if key != Key::Escape {
                    let sc = keymap::Shortcut::from_event(key, m);
                    if sc.types_text() {
                        self.status = Some((
                            trf!("{} would type text; add Ctrl or Alt", sc.label()),
                            true,
                        ));
                    } else {
                        let taken = self.keymap.bind(cmd, sc);
                        let msg = if taken.is_empty() {
                            trf!("{} now does \"{}\"", sc.label(), cmd.label())
                        } else {
                            let from: Vec<&str> = taken.iter().map(|c| c.label()).collect();
                            trf!("{} moved from \"{}\" to \"{}\"", sc.label(), from.join(", "), cmd.label())
                        };
                        self.status = Some((msg, false));
                    }
                }
            }
            return;
        }
        // Tab opens a folder in the Extract window's picker.
        if let Some(Dialog::Extract(d)) = self.dialog.as_mut()
            && d.field_focused
        {
            raw.events.retain(|e| match e {
                egui::Event::Key { key: Key::Tab, modifiers, pressed, .. } if modifiers.is_none() => {
                    if *pressed {
                        d.tab = true;
                    }
                    false
                }
                // Up/Down would move the focus out of the path box.
                egui::Event::Key { key: k @ (Key::ArrowDown | Key::ArrowUp), modifiers, pressed, .. } if modifiers.is_none() => {
                    if *pressed {
                        d.step += if *k == Key::ArrowDown { 1 } else { -1 };
                    }
                    false
                }
                _ => true,
            });
            return;
        }
        // Tab completes in the address bar instead of moving the focus.
        if self.path_edit.is_some() {
            raw.events.retain(|e| match e {
                egui::Event::Key { key: Key::Tab, modifiers, pressed, .. } if modifiers.is_none() => {
                    if *pressed {
                        self.path_tab = true;
                    }
                    false
                }
                _ => true,
            });
            return;
        }
        if !self.split
            || self.dialog.is_some()
            || self.settings.is_some()
            || self.quick_look.is_some()
            || self.palette.is_some()
            || self.side_focus.is_some()
            || text_has_focus(ctx)
        {
            return;
        }
        let mut tab = false;
        raw.events.retain(|e| {
            let is_tab = matches!(e, egui::Event::Key { key: Key::Tab, modifiers, .. }
                if modifiers.is_none());
            if is_tab {
                if let egui::Event::Key { pressed: true, .. } = e {
                    tab = true;
                }
            }
            !is_tab
        });
        if tab {
            self.actions.push(Action::FocusPane(1 - self.pane));
        }
    }

    fn auto_save_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(5)
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        crate::single::close();
        self.cleanup_exit();
        self.updater.on_exit();
        crate::index::stop();
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let p = Persisted {
            last_dir: self.pane_dir(0),
            view: self.view,
            show_hidden: self.show_hidden,
            sort: self.sort,
            miller_fields: self.miller_fields.clone(),
            details_fields: self.details_fields.clone(),
            views: self.views.clone(),
            default_view: self.default_view.clone(),
            last_tabs: self.tab_dirs(),
            last_active_tab: self.tab,
            theme: self.looks[0].mode,
            accent: match self.looks[0].accent {
                theme::AccentChoice::Preset(i) => i,
                _ => 0,
            },
            look: self.look,
            looks: Look::ALL.iter().map(|l| (*l, self.looks[l.index()])).collect(),
            show_preview: self.show_preview,
            split: self.split,
            split_dir: if self.split { self.pane_dir(1) } else { None },
            pins: self.pins.clone(),
            recent_dirs: self.recent_dirs.clone(),
            recent_files: self.recent_files.clone(),
            starred: self.starred.iter().cloned().collect(),
            git_status: self.git.enabled,
            term_follow: self.term_follow,
            sort_global: self.sort_global,
            thumb_size: self.thumb_size,
            list_thumbs: self.list_thumbs,
            miller_w: self.miller_w,
            field_w: self.field_w.iter().map(|(f, w)| (*f, *w)).collect(),
            result_cols: self.result_cols,
            // Keep the list bounded.
            col_w: self.col_w.iter().take(400).map(|(d, w)| (d.clone(), *w)).collect(),
            row_h: self.row_h,
            toolbar: self.toolbar.clone(),
            toolbar_v: 3,
            action_bar: self.action_bar,
            custom_titlebar: self.custom_titlebar,
            buttons_left: self.buttons_left,
            fast_scan: self.usage.fast,
            run_without_asking: self.run_without_asking,
            bin_off: !crate::drivebin::ON.load(std::sync::atomic::Ordering::Relaxed),
            moves_unchecked: !crate::copy::CHECK_MOVES.load(std::sync::atomic::Ordering::Relaxed),
            bin_days: self.bins.days,
            bin_shares: crate::drivebin::shares(),
            language: self.language,
            search_new_tab: self.search_new_tab,
            collapsed: self.collapsed.iter().cloned().collect(),
            folder_colors: self.folder_colors.iter().map(|(p, c)| (p.clone(), *c)).collect(),
            folder_sorts: self.folder_sorts.clone(),
            shortcuts: self.keymap.overrides(),
            update_check: self.updater.auto_check,
            update_background: self.updater.background,
            update_last: self.updater.last_check,
            last_version: env!("CARGO_PKG_VERSION").to_owned(),
            news_cards: true,
            news_marks: self.news.marks.clone(),
            news_marked: self.news.marked,
            rules: self.rules.clone(),
        };
        eframe::set_value(storage, eframe::APP_KEY, &p);
    }
}

/// A small spinner at a fixed spot.
/// A small toggle pill (sort and group choices).
fn chip(ui: &mut Ui, pal: &Palette, label: &str, on: bool) -> egui::Response {
    let font = FontId::proportional(theme::TEXT_S);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, if on { pal.accent } else { pal.text });
    let size = vec2(galley.size().x + 18.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let fill = if on {
        pal.tint(0.18)
    } else if resp.hovered() {
        pal.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect(
        rect,
        11.0,
        fill,
        Stroke::new(1.0, if on { pal.accent } else { pal.border }),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, pal.text);
    resp
}

fn ctx_spin(ui: &mut Ui, r: Rect) {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
    child.add(egui::Spinner::new().size(r.width()));
}

/// Text typed in the omnibox that is a path rather than a search: `/`, `\\`,
/// `~`, `smb:` or a drive letter like `C:`.
fn looks_like_path(t: &str) -> bool {
    let b = t.as_bytes();
    t.starts_with('/')
        || t.starts_with('\\')
        || t.starts_with('~')
        || t.to_lowercase().starts_with("smb:")
        || (b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorting_by_type_keeps_the_date_order() {
        let e = |name: &str, is_dir, secs: u64| Entry {
            name: name.into(),
            name_lower: name.into(),
            path: Path::new("/x").join(name),
            is_dir,
            modified: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + secs)),
            ..Entry::default()
        };
        // All within minutes, so on the same day.
        let all = [e("a", true, 10), e("b", true, 30), e("c", true, 20), e("d.txt", false, 5), e("e.txt", false, 9)];
        let order = |s: Sort| {
            let mut idx: Vec<usize> = (0..all.len()).collect();
            sort_indices(&all, &mut idx, s, &[]);
            idx.iter().map(|&k| all[k].name.as_str()).collect::<Vec<_>>().join(" ")
        };
        let by_date = Sort::default().with_primary(SortKey::Modified);
        assert_eq!(order(by_date), "b c a e.txt d.txt");
        // Type as a further level, or clicked after the date.
        assert_eq!(order(by_date.with_then(SortKey::Kind)), "b c a e.txt d.txt");
        let by_type = by_date.with_primary(SortKey::Kind);
        assert_eq!(by_type.levels(), [(SortKey::Kind, true), (SortKey::Modified, false)]);
        assert_eq!(order(by_type), "b c a e.txt d.txt");
        // Back to the date alone.
        assert_eq!(by_type.with_primary(SortKey::Modified), by_date);
        assert_eq!(by_type.with_primary(SortKey::Created).levels(), [(SortKey::Created, false)]);
        // Names have the last word where they are asked for.
        assert_eq!(order(by_date.with_then(SortKey::Name)), "a b c d.txt e.txt");
    }

    #[test]
    fn reveal_counts_the_space_between_rows() {
        let l = Lines { pitch: 30.0, item_h: 26.0, cols: 1 };
        // Row 100 is at 3000: in view from 2900, so a click doesn't scroll.
        assert_eq!(l.reveal(100, 2900.0, 400.0, false), None);
        assert_eq!(l.reveal(100, 3100.0, 400.0, false), Some(3000.0));
        assert_eq!(l.reveal(100, 0.0, 400.0, false), Some(2626.0));
        assert_eq!(l.reveal(100, 0.0, 400.0, true), Some(2813.0));
        assert_eq!(l.reveal(3, 500.0, 400.0, true), Some(0.0));
        // Thumbnails: item 100 of 7 per line is on line 14.
        let g = Lines { pitch: 200.0, item_h: 200.0, cols: 7 };
        assert_eq!(g.reveal(100, 0.0, 500.0, false), Some(2500.0));
    }

    #[test]
    fn open_folder_fits_next_to_its_parent() {
        // Room for both: nothing changes.
        assert_eq!(share_width(400.0, false, 300.0, 700.0), (400.0, 300.0));
        // The parent gives way first, down to half.
        assert_eq!(share_width(560.0, false, 220.0, 600.0), (380.0, 220.0));
        assert_eq!(share_width(560.0, false, 560.0, 600.0), (300.0, 300.0));
        // A narrow parent keeps its width, the open folder takes the rest.
        assert_eq!(share_width(220.0, false, 560.0, 600.0), (220.0, 380.0));
        // Set by hand: only as much narrower as a small column needs.
        assert_eq!(share_width(900.0, true, 400.0, 600.0), (380.0, 220.0));
        let mut f = vec![Field::Modified, Field::Size];
        drop_fields(&mut f, 1000.0);
        assert_eq!(f.len(), 2);
        drop_fields(&mut f, Field::Size.width(true));
        assert_eq!(f, [Field::Size]);
        drop_fields(&mut f, 0.0);
        assert!(f.is_empty());
        // Too small for two.
        assert_eq!(share_width(300.0, false, 300.0, 250.0), (300.0, 300.0));
    }

    #[test]
    fn rows_take_the_mouse_without_gaps() {
        let gap = 4.0;
        let zone = |k: usize| {
            let line = Rect::from_min_size(egui::pos2(0.0, k as f32 * (ROW_H + gap)), vec2(300.0, ROW_H));
            row_zone(line.shrink2(vec2(ROW_INSET, 1.0)), line, gap)
        };
        for k in 0..5 {
            assert_eq!(zone(k).bottom(), zone(k + 1).top());
        }
        // The margins still belong to the folder.
        assert_eq!(zone(0).left(), ROW_INSET);
        assert_eq!(zone(0).right(), 300.0 - ROW_INSET);
    }

    fn dirs(columns: &[Column]) -> Vec<&str> {
        columns.iter().map(|c| c.dir.to_str().unwrap()).collect()
    }

    #[test]
    fn blank_click_keeps_the_child_and_closes_deeper_columns() {
        let chain = || {
            let mut cols: Vec<Column> = ["/a", "/a/b", "/a/b/c"].iter().map(|d| Column::new(PathBuf::from(d))).collect();
            cols[0].selected = Some("/a/b".into());
            cols[1].selected = Some("/a/b/c".into());
            cols
        };
        // The last column and its parent: nothing closes.
        for col in [2, 1] {
            let mut cols = chain();
            close_past_child(&mut cols, col);
            assert_eq!(dirs(&cols), ["/a", "/a/b", "/a/b/c"]);
        }
        // The grandparent: only the last column closes.
        let mut cols = chain();
        close_past_child(&mut cols, 0);
        assert_eq!(dirs(&cols), ["/a", "/a/b"]);
        assert_eq!(cols[1].selected, None);
        assert_eq!(open_child(&cols, 0), Some(Path::new("/a/b")));
        assert_eq!(open_child(&cols, 1), None);
    }

    #[test]
    fn the_path_ends_in_the_one_selected_item() {
        let mut c = Column::new(PathBuf::from("/a"));
        assert_eq!(single_selected(&c), None);
        c.selected = Some("/a/b.txt".into());
        assert_eq!(single_selected(&c), Some(Path::new("/a/b.txt")));
        c.marked = ["/a/b.txt".into(), "/a/c".into()].into();
        assert_eq!(single_selected(&c), None);
    }

    #[test]
    fn a_menu_acts_on_the_item_under_it() {
        let dir = std::env::temp_dir();
        let e = fs::entry_of(&dir).unwrap();
        // The open folder of a parent column counts as selected there while a
        // deeper column is active: the menu must bring its column back.
        assert!(matches!(menu_aim(1, &e, true), Action::FocusColumn(1)));
        assert!(matches!(menu_aim(1, &e, false), Action::Select { col: 1, path, is_dir: true } if path == dir));
    }
}
