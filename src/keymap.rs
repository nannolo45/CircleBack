//! Keyboard shortcuts that can be changed in Settings.
//!
//! Arrow keys, Enter, Esc, Backspace, Tab, typing to filter and the system
//! clipboard keys (Ctrl+C/X/V) stay fixed; everything else goes through here.

use egui::{InputState, Key, Modifiers};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Command {
    Palette,
    FocusSidebar,
    FocusTop,
    FocusBottom,
    FocusFiles,
    Search,
    GlobalSearch,
    QuickLook,
    EditPath,
    Back,
    Forward,
    Up,
    Refresh,
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    ToggleSplit,
    Compare,
    CopyToOther,
    MoveToOther,
    ColumnsView,
    DetailsView,
    GridView,
    Drives,
    Cleanup,
    DriveMap,
    TogglePreview,
    InfoPanel,
    Terminal,
    ToggleHidden,
    SelectAll,
    Rename,
    Delete,
    DeletePermanently,
    NewFolder,
    CopyPath,
    Properties,
    Compress,
    ExtractHere,
    ExtractToFolder,
    ExtractTo,
    SortByRules,
    SendNearby,
    Undo,
    ToggleMark,
    MarkAndDown,
    SelectionMode,
    SelectPattern,
    InvertSelection,
    ToggleStar,
    SortMenu,
    SortName,
    SortDate,
    SortType,
    SortSize,
    WiderColumn,
    NarrowerColumn,
    FitColumn,
    FitAllColumns,
    Settings,
}

impl Command {
    pub const ALL: [Command; 61] = [
        Command::Palette,
        Command::FocusSidebar,
        Command::FocusTop,
        Command::FocusBottom,
        Command::FocusFiles,
        Command::Search,
        Command::GlobalSearch,
        Command::QuickLook,
        Command::EditPath,
        Command::Back,
        Command::Forward,
        Command::Up,
        Command::Refresh,
        Command::NewTab,
        Command::CloseTab,
        Command::NextTab,
        Command::PrevTab,
        Command::ToggleSplit,
        Command::Compare,
        Command::CopyToOther,
        Command::MoveToOther,
        Command::ColumnsView,
        Command::DetailsView,
        Command::GridView,
        Command::Drives,
        Command::Cleanup,
        Command::DriveMap,
        Command::TogglePreview,
        Command::InfoPanel,
        Command::Terminal,
        Command::ToggleHidden,
        Command::SelectAll,
        Command::Rename,
        Command::Delete,
        Command::DeletePermanently,
        Command::NewFolder,
        Command::CopyPath,
        Command::Properties,
        Command::Compress,
        Command::ExtractHere,
        Command::ExtractToFolder,
        Command::ExtractTo,
        Command::SortByRules,
        Command::SendNearby,
        Command::Undo,
        Command::ToggleMark,
        Command::MarkAndDown,
        Command::SelectionMode,
        Command::SelectPattern,
        Command::InvertSelection,
        Command::ToggleStar,
        Command::SortMenu,
        Command::SortName,
        Command::SortDate,
        Command::SortType,
        Command::SortSize,
        Command::WiderColumn,
        Command::NarrowerColumn,
        Command::FitColumn,
        Command::FitAllColumns,
        Command::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Command::Palette => tr!("Command palette (every action, sort and filter)"),
            Command::FocusSidebar => tr!("Go to the sidebar (left edge)"),
            Command::FocusTop => tr!("Up a row: top bar, then tabs (letters jump to items)"),
            Command::FocusBottom => tr!("Down a row: back toward the files, then the bottom bar"),
            Command::FocusFiles => tr!("Go to the files"),
            Command::Search => tr!("Search / filter this folder"),
            Command::GlobalSearch => tr!("Search everywhere"),
            Command::QuickLook => tr!("Full-screen preview"),
            Command::EditPath => tr!("Type a path"),
            Command::Back => tr!("Back"),
            Command::Forward => tr!("Forward"),
            Command::Up => tr!("Parent folder"),
            Command::Refresh => tr!("Refresh"),
            Command::NewTab => tr!("New tab"),
            Command::CloseTab => tr!("Close tab"),
            Command::NextTab => tr!("Next tab"),
            Command::PrevTab => tr!("Previous tab"),
            Command::ToggleSplit => tr!("Split view on/off"),
            Command::Compare => tr!("Compare the folders of the split view, or two selected folders"),
            Command::CopyToOther => tr!("Copy to other pane (split view)"),
            Command::MoveToOther => tr!("Move to other pane (split view)"),
            Command::ColumnsView => tr!("Columns layout"),
            Command::DetailsView => tr!("Details layout"),
            Command::GridView => tr!("Thumbnails layout"),
            Command::Drives => tr!("Drives: all drives and their free space"),
            Command::Cleanup => tr!("Clean up: duplicates, large files and more"),
            Command::DriveMap => tr!("Drive map: what fills a drive, and which folders grew"),
            Command::TogglePreview => tr!("Preview pane on/off"),
            Command::InfoPanel => tr!("Info panel: photo and audio details"),
            Command::Terminal => tr!("Terminal panel (follows the folder)"),
            Command::ToggleHidden => tr!("Show hidden files"),
            Command::SelectAll => tr!("Select all"),
            Command::Rename => tr!("Rename"),
            Command::Delete => if cfg!(windows) { tr!("Delete (to Recycle Bin)") } else { tr!("Delete (to Trash)") },
            Command::DeletePermanently => tr!("Delete permanently"),
            Command::NewFolder => tr!("New folder"),
            Command::CopyPath => tr!("Copy path"),
            Command::Properties => tr!("Properties"),
            Command::Compress => tr!("Compress the selection to a ZIP file"),
            Command::ExtractHere => tr!("Extract archive here (zip, 7z, tar.gz…)"),
            Command::ExtractToFolder => tr!("Extract archive to a folder named after it"),
            Command::ExtractTo => tr!("Extract archive to… (choose where)"),
            Command::SortByRules => tr!("Sort Downloads by your folder rules (preview first)"),
            Command::SendNearby => tr!("Send the selection to a nearby computer or phone"),
            Command::Undo => tr!("Undo the last file operation"),
            Command::ToggleMark => tr!("Select / unselect the item at the cursor"),
            Command::MarkAndDown => tr!("Select / unselect and move down"),
            Command::SelectionMode => tr!("Selection mode (arrows move, Space selects)"),
            Command::SelectPattern => tr!("Select by pattern (*.jpg)"),
            Command::InvertSelection => tr!("Invert selection"),
            Command::ToggleStar => tr!("Star or unstar the selection"),
            Command::SortMenu => tr!("Sort menu: pick the order with one key"),
            Command::SortName => tr!("Sort this folder by name (again: reverse)"),
            Command::SortDate => tr!("Sort this folder by date (again: reverse)"),
            Command::SortType => tr!("Sort this folder by type (again: reverse)"),
            Command::SortSize => tr!("Sort this folder by size (again: reverse)"),
            Command::WiderColumn => tr!("Make the column wider"),
            Command::NarrowerColumn => tr!("Make the column narrower"),
            Command::FitColumn => tr!("Fit the column to its names and data"),
            Command::FitAllColumns => tr!("Fit all columns to their names and data"),
            Command::Settings => tr!("Settings and shortcuts"),
        }
    }

    /// Works even while typing in a text box (path bar, search box).
    pub fn global(self) -> bool {
        !matches!(
            self,
            Command::QuickLook
                | Command::Back
                | Command::Forward
                | Command::Up
                | Command::SelectAll
                | Command::Rename
                | Command::Delete
                | Command::DeletePermanently
                | Command::NewFolder
                | Command::CopyPath
                | Command::Properties
                | Command::Compress
                | Command::ExtractHere
                | Command::ExtractToFolder
                | Command::ExtractTo
                | Command::SortByRules
                | Command::SendNearby
                | Command::Undo
                | Command::ToggleMark
                | Command::MarkAndDown
                | Command::SelectionMode
                | Command::SelectPattern
                | Command::InvertSelection
                | Command::SortMenu
                | Command::ToggleStar
                | Command::WiderColumn
                | Command::NarrowerColumn
                | Command::FitColumn
                | Command::FitAllColumns
                | Command::SortName
                | Command::SortDate
                | Command::SortType
                | Command::SortSize
                | Command::CopyToOther
                | Command::MoveToOther
        )
    }

    fn defaults(self) -> Vec<Shortcut> {
        use Key as K;
        let c = |k| Shortcut::new(true, false, false, k);
        let cs = |k| Shortcut::new(true, true, false, k);
        let a = |k| Shortcut::new(false, false, true, k);
        let n = |k| Shortcut::new(false, false, false, k);
        let s = |k| Shortcut::new(false, true, false, k);
        match self {
            Command::Palette => vec![c(K::K), s(K::F10)],
            Command::FocusSidebar => vec![a(K::ArrowLeft), a(K::Num1)],
            Command::FocusTop => vec![a(K::ArrowUp)],
            Command::FocusBottom => vec![a(K::ArrowDown)],
            Command::FocusFiles => vec![a(K::ArrowRight)],
            Command::Search => vec![c(K::F)],
            Command::GlobalSearch => vec![cs(K::F)],
            Command::QuickLook => vec![n(K::Space)],
            Command::EditPath => vec![c(K::L)],
            Command::Back => vec![c(K::ArrowLeft)],
            Command::Forward => vec![c(K::ArrowRight)],
            Command::Up => vec![c(K::ArrowUp)],
            Command::Refresh => vec![c(K::R), n(K::F5)],
            Command::NewTab => vec![c(K::T)],
            Command::CloseTab => vec![c(K::W)],
            Command::NextTab => vec![c(K::Tab)],
            Command::PrevTab => vec![cs(K::Tab)],
            Command::ToggleSplit => vec![cs(K::E)],
            Command::Compare => vec![n(K::F3)],
            Command::CopyToOther => vec![n(K::F5)],
            Command::MoveToOther => vec![n(K::F6)],
            Command::ColumnsView => vec![c(K::Num1)],
            Command::DetailsView => vec![c(K::Num2)],
            Command::GridView => vec![c(K::Num3)],
            Command::Drives => vec![c(K::Num4)],
            Command::Cleanup => vec![c(K::Num5)],
            Command::DriveMap => vec![c(K::Num6)],
            Command::TogglePreview => vec![a(K::P)],
            Command::InfoPanel => vec![n(K::F11)],
            Command::Terminal => vec![n(K::F4)],
            Command::ToggleHidden => vec![c(K::H)],
            Command::SelectAll => vec![c(K::A)],
            Command::Rename => vec![n(K::F2)],
            Command::Delete => vec![n(K::Delete), n(K::F8)],
            Command::DeletePermanently => vec![s(K::Delete)],
            Command::NewFolder => vec![cs(K::N), n(K::F7)],
            Command::CopyPath => vec![cs(K::C)],
            Command::Properties => vec![a(K::Enter), c(K::I)],
            Command::Compress => vec![a(K::Z)],
            Command::ExtractHere => vec![a(K::E)],
            Command::ExtractToFolder => vec![c(K::E)],
            Command::ExtractTo => vec![cs(K::X)],
            Command::SortByRules => vec![cs(K::D)],
            Command::SendNearby => vec![a(K::S)],
            Command::Undo => vec![c(K::Z)],
            Command::ToggleMark => vec![c(K::Space)],
            Command::MarkAndDown => vec![n(K::Insert)],
            Command::SelectionMode => vec![c(K::M)],
            Command::SelectPattern => vec![c(K::S)],
            Command::InvertSelection => vec![cs(K::I)],
            Command::ToggleStar => vec![c(K::D)],
            Command::SortMenu => vec![cs(K::S)],
            Command::SortName => vec![cs(K::Num1)],
            Command::SortDate => vec![cs(K::Num2)],
            Command::SortType => vec![cs(K::Num3)],
            Command::SortSize => vec![cs(K::Num4)],
            Command::WiderColumn => vec![cs(K::ArrowRight)],
            Command::NarrowerColumn => vec![cs(K::ArrowLeft)],
            Command::FitColumn => vec![cs(K::W)],
            Command::FitAllColumns => vec![cs(K::A)],
            Command::Settings => vec![c(K::Comma), n(K::F1)],
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Shortcut {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

impl Shortcut {
    pub const fn new(ctrl: bool, shift: bool, alt: bool, key: Key) -> Self {
        Self {
            ctrl,
            shift,
            alt,
            key,
        }
    }

    pub fn from_event(key: Key, m: Modifiers) -> Self {
        Self::new(m.ctrl || m.command, m.shift, m.alt, key)
    }

    fn matches(&self, key: Key, m: Modifiers) -> bool {
        self.key == key
            && self.ctrl == (m.ctrl || m.command)
            && self.shift == m.shift
            && self.alt == m.alt
    }

    pub fn label(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str(tr!("Ctrl+"));
        }
        if self.shift {
            s.push_str(tr!("Shift+"));
        }
        if self.alt {
            s.push_str("Alt+");
        }
        s.push_str(key_name(self.key));
        s
    }

    /// Keys that would also type text: allowed only with Ctrl or Alt.
    pub fn types_text(&self) -> bool {
        if self.ctrl || self.alt {
            return false;
        }
        let n = self.key.name();
        n.chars().count() == 1 && self.key != Key::Space
    }

    /// Take this shortcut's key press out of the input, if it was pressed.
    pub fn consume(&self, i: &mut InputState) -> bool {
        let mut hit = false;
        i.events.retain(|e| {
            if hit {
                return true;
            }
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = e
            {
                if self.matches(*key, *modifiers) {
                    hit = true;
                    return false;
                }
            }
            true
        });
        // Space, and letters with Alt (Linux), also arrive as typed text;
        // drop that too, or it lands in the filter box.
        let typed = if self.key == Key::Space && !self.ctrl && !self.alt {
            Some(" ".to_owned())
        } else if self.alt && !self.ctrl && self.key.name().chars().count() == 1 {
            Some(self.key.name().to_lowercase())
        } else {
            None
        };
        if hit && let Some(typed) = typed {
            if let Some(k) = i
                .events
                .iter()
                .position(|e| matches!(e, egui::Event::Text(t) if t.to_lowercase() == typed))
            {
                i.events.remove(k);
            }
        }
        hit
    }
}

/// Shift, Ctrl, Alt or the Windows key on its own.
pub fn is_modifier(k: Key) -> bool {
    matches!(
        k,
        Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::SuperLeft
            | Key::SuperRight
    )
}

fn key_name(k: Key) -> &'static str {
    match k {
        Key::ArrowLeft => tr!("Left##key"),
        Key::ArrowRight => tr!("Right##key"),
        Key::ArrowUp => tr!("Up##key"),
        Key::ArrowDown => tr!("Down##key"),
        Key::Space => tr!("Space"),
        Key::Enter => tr!("Enter"),
        Key::Delete => tr!("Delete##key"),
        Key::Backspace => tr!("Backspace"),
        Key::Comma => ",",
        Key::Num0 => "0",
        Key::Num1 => "1",
        Key::Num2 => "2",
        Key::Num3 => "3",
        Key::Num4 => "4",
        Key::Num5 => "5",
        Key::Num6 => "6",
        Key::Num7 => "7",
        Key::Num8 => "8",
        Key::Num9 => "9",
        other => other.name(),
    }
}

/// The keys that cannot be changed, for the Settings list.
pub fn fixed() -> [(&'static str, &'static str); 11] {
    [
    (tr!("Up / Down, Page Up / Down, Home / End"), tr!("Move the selection (Shift extends it)")),
    (tr!("Right or Enter"), tr!("Open the folder or file")),
    (tr!("Left or Backspace"), tr!("Close the folder, back to the parent")),
    (tr!("Left in the first column"), tr!("Go to the sidebar")),
    (tr!("In the sidebar: Up / Down, Enter, Esc"), tr!("Pick a place or view, open it, go back")),
    (tr!("Type letters"), tr!("Filter the current folder (Enter searches subfolders)")),
    (tr!("Esc"), tr!("Clear the filter, close search or preview")),
    (tr!("Tab"), tr!("Switch pane in split view")),
    (tr!("Ctrl+C / Ctrl+X / Ctrl+V"), tr!("Copy, cut, paste")),
    (tr!("Ctrl+Enter"), tr!("Open a search result")),
    (tr!("Shift+right-click"), tr!("Full Windows menu")),
    ]
}

/// Every command's shortcuts: the defaults, with the user's changes on top.
#[derive(Clone)]
pub struct Keymap {
    map: Vec<(Command, Vec<Shortcut>)>,
}

impl Keymap {
    pub fn new(overrides: &[(Command, Vec<Shortcut>)]) -> Self {
        let map = Command::ALL
            .iter()
            .map(|&c| {
                let keys = overrides
                    .iter()
                    .find(|(o, _)| *o == c)
                    .map(|(_, k)| k.clone())
                    .unwrap_or_else(|| c.defaults());
                (c, keys)
            })
            .collect();
        Self { map }
    }

    /// Only what differs from the defaults, for saving.
    pub fn overrides(&self) -> Vec<(Command, Vec<Shortcut>)> {
        self.map
            .iter()
            .filter(|(c, k)| *k != c.defaults())
            .cloned()
            .collect()
    }

    pub fn keys(&self, c: Command) -> &[Shortcut] {
        self.map
            .iter()
            .find(|(o, _)| *o == c)
            .map(|(_, k)| k.as_slice())
            .unwrap_or(&[])
    }

    /// The first shortcut's label, or "" when it has none.
    pub fn label(&self, c: Command) -> String {
        self.keys(c).first().map(|s| s.label()).unwrap_or_default()
    }

    pub fn is_default(&self, c: Command) -> bool {
        self.keys(c) == c.defaults().as_slice()
    }

    /// Give `s` to `c`. Returns the commands it was taken from.
    pub fn bind(&mut self, c: Command, s: Shortcut) -> Vec<Command> {
        let mut taken = Vec::new();
        for (o, keys) in &mut self.map {
            // F5 / F6 are shared on purpose: in split view they copy/move.
            if *o != c && keys.contains(&s) && !shared(*o, c) {
                keys.retain(|k| *k != s);
                taken.push(*o);
            }
        }
        if let Some((_, keys)) = self.map.iter_mut().find(|(o, _)| *o == c) {
            if !keys.contains(&s) {
                keys.push(s);
            }
        }
        taken
    }

    pub fn unbind(&mut self, c: Command, s: Shortcut) {
        if let Some((_, keys)) = self.map.iter_mut().find(|(o, _)| *o == c) {
            keys.retain(|k| *k != s);
        }
    }

    pub fn reset(&mut self, c: Command) {
        if let Some((_, keys)) = self.map.iter_mut().find(|(o, _)| *o == c) {
            *keys = c.defaults();
        }
    }

    pub fn reset_all(&mut self) {
        *self = Self::new(&[]);
    }

    /// Whether `c` was pressed; its key press is consumed.
    pub fn pressed(&self, i: &mut InputState, c: Command) -> bool {
        self.keys(c).iter().any(|s| s.consume(i))
    }
}

/// Commands that may share a key because only one of them is live at a time.
fn shared(a: Command, b: Command) -> bool {
    let pair = |x, y| (a == x && b == y) || (a == y && b == x);
    pair(Command::Refresh, Command::CopyToOther)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebinding_moves_a_key() {
        let mut k = Keymap::new(&[]);
        let s = Shortcut::new(true, false, false, Key::R);
        let taken = k.bind(Command::NewTab, s);
        assert_eq!(taken, vec![Command::Refresh]);
        assert!(!k.keys(Command::Refresh).contains(&s));
        let saved = k.overrides();
        let k2 = Keymap::new(&saved);
        assert!(k2.keys(Command::NewTab).contains(&s));
        assert!(k2.is_default(Command::Search));
    }

    #[test]
    fn labels() {
        assert_eq!(Shortcut::new(true, true, false, Key::F).label(), "Ctrl+Shift+F");
        assert!(Shortcut::new(false, false, false, Key::Q).types_text());
        assert!(!Shortcut::new(false, false, false, Key::F5).types_text());
    }
}
