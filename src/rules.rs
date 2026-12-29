//! Folder rules: sort the files of one folder (Downloads by default) by
//! name, type, size or age, on request with a preview or by themselves when
//! new files arrive.
//!
//! The first rule that matches a file decides what happens to it. Nothing is
//! ever overwritten or deleted for good, folders and unfinished downloads are
//! left alone, and every run can be undone. The moving itself is a normal job
//! of [`crate::ops`] (`Op::Organize`).
//!
//! The behaviour (first match wins, a pause before new files are touched,
//! age rules only by hand) follows the folder organizer of RustyFiles
//! (https://github.com/gelenmedya/rustyfiles, MIT); the code is our own.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use notify::event::{EventKind, ModifyKind, RenameMode};
use notify::{RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};

use crate::fs::{self, Entry};
use crate::ops::{Op, Submitter, TRASH_NAME};

/// A new file must be left alone this long before the rules look at it.
const SETTLE: Duration = Duration::from_secs(3);
/// Then it is looked at twice, this far apart, and must not have changed.
const CONFIRM: Duration = Duration::from_secs(1);
/// A file some program still has open is looked at again after this.
const BUSY_RETRY: Duration = Duration::from_secs(10);
/// A file that goes and comes back this soon is the same file (programs
/// save by replacing the file), not a new download.
const REAPPEAR: Duration = Duration::from_secs(10);
/// A folder that can't be watched (a drive that isn't there) is tried again.
const RETRY_WATCH: Duration = Duration::from_secs(30);

// ----------------------------------------------------------------------
// The rules

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Program,
    Other,
}

impl Kind {
    pub const ALL: [Kind; 7] = [
        Kind::Image,
        Kind::Video,
        Kind::Audio,
        Kind::Document,
        Kind::Archive,
        Kind::Program,
        Kind::Other,
    ];

    /// What `{kind}` becomes in a folder name. The same in every language, so
    /// files don't start going elsewhere when the language changes.
    pub fn folder(self) -> &'static str {
        match self {
            Kind::Image => "Images",
            Kind::Video => "Videos",
            Kind::Audio => "Music",
            Kind::Document => "Documents",
            Kind::Archive => "Archives",
            Kind::Program => "Programs",
            Kind::Other => "Other",
        }
    }

    /// The name in the UI, and of the folder in a new usual rule.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Image => tr!("Images"),
            Kind::Video => tr!("Videos"),
            Kind::Audio => tr!("Music"),
            Kind::Document => tr!("Documents"),
            Kind::Archive => tr!("Archives"),
            Kind::Program => tr!("Programs"),
            Kind::Other => tr!("Other"),
        }
    }

    pub fn of(name_lower: &str) -> Kind {
        match ext_of(name_lower) {
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "tif" | "tiff" | "heic" | "heif" | "avif"
            | "jxl" | "raw" | "dng" | "cr2" | "cr3" | "nef" | "arw" | "psd" | "xcf" => Kind::Image,
            "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" | "m4v" | "mpg" | "mpeg" | "flv" | "3gp" => Kind::Video,
            "mp3" | "wav" | "flac" | "ogg" | "opus" | "m4a" | "aac" | "wma" | "aiff" | "mid" => Kind::Audio,
            "pdf" | "doc" | "docx" | "txt" | "md" | "rtf" | "odt" | "ods" | "odp" | "xls" | "xlsx" | "csv" | "ppt"
            | "pptx" | "epub" | "mobi" | "pages" | "numbers" | "key" => Kind::Document,
            "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "xz" | "bz2" | "zst" | "iso" => Kind::Archive,
            "exe" | "msi" | "msix" | "appx" | "bat" | "cmd" | "com" | "rpm" | "deb" | "appimage" | "flatpak"
            | "flatpakref" | "dmg" | "pkg" | "apk" => Kind::Program,
            _ => Kind::Other,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum NameOp {
    Contains,
    Starts,
    Ends,
    /// `*` and `?`; several patterns separated by `;`.
    Pattern,
}

impl NameOp {
    pub const ALL: [NameOp; 4] = [NameOp::Contains, NameOp::Starts, NameOp::Ends, NameOp::Pattern];
    pub fn label(self) -> &'static str {
        match self {
            NameOp::Contains => tr!("contains"),
            NameOp::Starts => tr!("starts with"),
            NameOp::Ends => tr!("ends with"),
            NameOp::Pattern => tr!("matches"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum Cond {
    Name { op: NameOp, text: String },
    Kind(Vec<Kind>),
    /// Extensions as typed: "jpg, .png".
    Ext(String),
    Size { more: bool, mb: f64 },
    /// Changed more (`older`) or less than `days` days ago.
    Age { older: bool, days: u32 },
}

fn exts(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .map(|e| e.trim_start_matches('*').trim_matches('.').to_lowercase())
        .filter(|e| !e.is_empty())
}

impl Cond {
    /// Nothing filled in yet: such a condition never matches.
    fn is_empty(&self) -> bool {
        match self {
            Cond::Name { text, .. } => text.trim().is_empty(),
            Cond::Kind(k) => k.is_empty(),
            Cond::Ext(t) => exts(t).next().is_none(),
            Cond::Size { .. } | Cond::Age { .. } => false,
        }
    }

    fn matches(&self, e: &Entry, now: SystemTime) -> bool {
        if self.is_empty() {
            return false;
        }
        match self {
            Cond::Name { op, text } => {
                let t = text.trim().to_lowercase();
                match op {
                    NameOp::Contains => e.name_lower.contains(&t),
                    NameOp::Starts => e.name_lower.starts_with(&t),
                    NameOp::Ends => e.name_lower.ends_with(&t),
                    NameOp::Pattern => t.split(';').map(str::trim).any(|p| !p.is_empty() && crate::batch::glob_whole(p, &e.name)),
                }
            }
            Cond::Kind(k) => k.contains(&Kind::of(&e.name_lower)),
            // "tar.gz" works too; a file that is only ".jpg" has no extension.
            Cond::Ext(t) => exts(t).any(|x| {
                e.name_lower.strip_suffix(&x).and_then(|s| s.strip_suffix('.')).is_some_and(|stem| !stem.is_empty())
            }),
            Cond::Size { more, mb } => {
                let limit = mb * 1024.0 * 1024.0;
                if *more { e.size as f64 > limit } else { (e.size as f64) < limit }
            }
            Cond::Age { older, days } => {
                let Some(m) = e.modified else { return false };
                // A time in the future counts as brand new.
                let age = now.duration_since(m).unwrap_or_default();
                let limit = Duration::from_secs(u64::from(*days) * 86_400);
                if *older { age > limit } else { age < limit }
            }
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Cond::Name { op, text } => trf!("name {} \u{201c}{}\u{201d}", op.label(), text.trim()),
            Cond::Kind(k) => k.iter().map(|k| k.label().to_lowercase()).collect::<Vec<_>>().join(tr!(" or ")),
            Cond::Ext(t) => exts(t).map(|e| format!(".{e}")).collect::<Vec<_>>().join(tr!(" or ")),
            Cond::Size { more: true, mb } => trf!("larger than {mb} MB"),
            Cond::Size { more: false, mb } => trf!("smaller than {mb} MB"),
            Cond::Age { older, days } => match (*older, *days) {
                (true, 1) => tr!("older than 1 day").to_owned(),
                (true, days) => trf!("older than {days} days"),
                (false, 1) => tr!("newer than 1 day").to_owned(),
                (false, days) => trf!("newer than {days} days"),
            },
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum Act {
    /// Into this folder. A plain name is a folder inside the sorted one;
    /// `{year}`, `{month}`, `{day}`, `{kind}` and `{ext}` are filled in.
    Move(String),
    /// To the Recycle Bin / Trash, never a permanent delete.
    Trash,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Rule {
    pub name: String,
    pub on: bool,
    /// Any one condition is enough (otherwise all must hold).
    pub any: bool,
    pub conds: Vec<Cond>,
    pub act: Act,
    /// Runs by itself when automatic sorting is on.
    pub auto: bool,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            name: String::new(),
            on: true,
            any: false,
            conds: vec![Cond::Kind(Vec::new())],
            act: Act::Move(String::new()),
            auto: true,
        }
    }
}

impl Rule {
    fn matches(&self, e: &Entry, now: SystemTime) -> bool {
        if self.any {
            self.conds.iter().any(|c| c.matches(e, now))
        } else {
            !self.conds.is_empty() && self.conds.iter().all(|c| c.matches(e, now))
        }
    }

    /// "Older than" rules run by hand only: a file that just arrived (from a
    /// ZIP, another drive) often has an old date, and the rule would take
    /// what was only just put there.
    pub fn by_hand_only(&self) -> bool {
        self.conds.iter().any(|c| matches!(c, Cond::Age { older: true, .. }))
    }

    /// Why the rule can't be used as it is.
    pub fn problem(&self, folder: &Path) -> Option<String> {
        if self.conds.is_empty() {
            return Some(tr!("Add at least one condition").into());
        }
        if self.conds.iter().any(Cond::is_empty) {
            return Some(tr!("Fill in or remove the empty condition").into());
        }
        match &self.act {
            Act::Trash => None,
            Act::Move(t) => {
                let probe = Entry {
                    name: "x.txt".into(),
                    name_lower: "x.txt".into(),
                    path: folder.join("x.txt"),
                    is_dir: false,
                    size: 1,
                    modified: Some(SystemTime::now()),
                    created: None,
                    hidden: false,
                };
                match target_dir(t, folder, &probe) {
                    Err(e) => Some(e),
                    Ok(d) if d == folder => Some(tr!("The files are already in that folder").into()),
                    Ok(_) => None,
                }
            }
        }
    }

    pub fn describe(&self) -> String {
        let c: Vec<String> = self.conds.iter().map(Cond::describe).collect();
        let what = c.join(if self.any { tr!(", or ") } else { tr!(", and ") });
        match &self.act {
            Act::Move(t) => trf!("{what}: move to {}", t.trim()),
            Act::Trash => trf!("{what}: move to the {TRASH_NAME}"),
        }
    }

    /// The name, or the description for a rule without one.
    pub fn title(&self) -> String {
        if self.name.trim().is_empty() { self.describe() } else { self.name.trim().to_owned() }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct RuleSet {
    /// The folder to sort (None: Downloads).
    pub folder: Option<PathBuf>,
    /// Sort new files by themselves while CircleBack is open.
    pub auto: bool,
    pub rules: Vec<Rule>,
}

impl RuleSet {
    pub fn folder(&self) -> Option<PathBuf> {
        self.folder.clone().or_else(|| crate::shell::known_folder(crate::shell::Special::Downloads))
    }

    /// A rule per type, each into its own folder inside the sorted one.
    pub fn usual() -> Vec<Rule> {
        Kind::ALL
            .into_iter()
            .filter(|k| *k != Kind::Other)
            .map(|k| Rule {
                name: k.label().to_owned(),
                conds: vec![Cond::Kind(vec![k])],
                act: Act::Move(k.label().to_owned()),
                ..Rule::default()
            })
            .collect()
    }
}

/// Why this folder can't be sorted, if so.
pub fn folder_problem(folder: &Path) -> Option<String> {
    if !folder.is_absolute() {
        return Some(tr!("Type a full folder path").into());
    }
    let real = std::fs::canonicalize(folder).ok().filter(|p| p.is_dir());
    let Some(real) = real else {
        return Some(tr!("This folder can't be found").into());
    };
    let canon = |p: PathBuf| std::fs::canonicalize(&p).unwrap_or(p);
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(|h| canon(h.into()));
    if real.parent().is_none() || home.is_some_and(|h| h.starts_with(&real)) {
        return Some(tr!("Choose a more specific folder, such as Downloads").into());
    }
    let system: Vec<PathBuf> = if cfg!(windows) {
        ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "APPDATA"]
            .iter()
            .filter_map(|v| std::env::var_os(v).filter(|v| !v.is_empty()).map(PathBuf::from))
            .collect()
    } else {
        ["/usr", "/etc", "/bin", "/sbin", "/lib", "/lib64", "/boot", "/dev", "/proc", "/sys", "/opt"].map(PathBuf::from).into()
    };
    if system.into_iter().any(|s| real.starts_with(canon(s))) {
        return Some(tr!("System folders can't be sorted").into());
    }
    None
}

fn ext_of(name_lower: &str) -> &str {
    match name_lower.rfind('.') {
        Some(k) if k > 0 => &name_lower[k + 1..],
        _ => "",
    }
}

/// Files a browser or another program is still writing, and lock files.
fn is_partial(name: &str) -> bool {
    let n = name.to_lowercase();
    n.starts_with("~$")
        || n.starts_with(".~lock.")
        || matches!(
            ext_of(&n),
            "crdownload" | "part" | "partial" | "tmp" | "temp" | "download" | "opdownload" | "!ut" | "!bt" | "!qb"
                | "bc!" | "aria2" | "filepart" | "downloading" | "unconfirmed" | "crswap" | "swp"
        )
}

/// The folder `template` means for this file.
fn target_dir(template: &str, folder: &Path, e: &Entry) -> Result<PathBuf, String> {
    let t = template.trim();
    if t.is_empty() {
        return Err(tr!("Say which folder the files go to").into());
    }
    let mut out = String::new();
    let mut rest = t;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('}') else { break };
        let var = &rest[i + 1..i + j];
        let date = || {
            let ts = jiff::Timestamp::try_from(e.modified.ok_or(tr!("The file has no date"))?).map_err(|e| e.to_string())?;
            Ok::<_, String>(jiff::tz::TimeZone::system().to_datetime(ts).date())
        };
        match var {
            "year" => out.push_str(&format!("{:04}", date()?.year())),
            "month" => out.push_str(&format!("{:02}", date()?.month())),
            "day" => out.push_str(&format!("{:02}", date()?.day())),
            "kind" => out.push_str(Kind::of(&e.name_lower).folder()),
            "ext" => {
                // Whatever the file is called, it stays one folder name.
                let x: String = ext_of(&e.name_lower).chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).collect();
                out.push_str(if x.is_empty() { "no extension" } else { &x });
            }
            _ => return Err(trf!("{{{var}}} is unknown: use {{year}}, {{month}}, {{day}}, {{kind}} or {{ext}}")),
        }
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    if out.contains(['{', '}']) {
        return Err(tr!("A { or } is missing its other half").into());
    }
    let p = match out.strip_prefix('~') {
        Some(r) if r.is_empty() || r.starts_with(['/', '\\']) => {
            std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .map(PathBuf::from)
                .ok_or(tr!("The home folder is unknown"))?
                .join(r.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(&out),
    };
    let rooted = p.has_root() || matches!(p.components().next(), Some(Component::Prefix(_)));
    if rooted && !p.is_absolute() {
        return Err(tr!("Type the full path, with its drive").into());
    }
    for c in p.components() {
        match c {
            Component::ParentDir => return Err(tr!("\u{201c}..\u{201d} can't be used here").into()),
            Component::Normal(n) if cfg!(windows) => {
                let n = n.to_string_lossy();
                if n.contains(['<', '>', ':', '"', '|', '?', '*']) || n.ends_with([' ', '.']) {
                    return Err(trf!("\u{201c}{n}\u{201d} can't be a folder name"));
                }
            }
            _ => {}
        }
    }
    Ok(if rooted { p } else { folder.join(p) })
}

/// Same folder, also through a link.
fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

// ----------------------------------------------------------------------
// Planning

/// What happens to one file.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub src: PathBuf,
    /// The folder it goes to (None: the Trash).
    pub to: Option<PathBuf>,
    /// The rule that decided.
    pub rule: String,
    /// What the file looked like when this was planned: if it has changed
    /// since, it is left alone.
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// A file with this name is already there (the new one gets a number).
    pub taken: bool,
}

impl Step {
    pub fn unchanged(&self) -> bool {
        std::fs::symlink_metadata(&self.src)
            .is_ok_and(|m| m.is_file() && m.len() == self.size && m.modified().ok() == self.modified)
    }
}

/// `name`, or "name (2)", "name (3)"... if it is taken in `dir`.
pub fn free_name(dir: &Path, name: &str) -> PathBuf {
    let taken = |p: &Path| std::fs::symlink_metadata(p).is_ok();
    let first = dir.join(name);
    if !taken(&first) {
        return first;
    }
    let (stem, ext) = fs::split_ext(name, false);
    (2..).map(|i| dir.join(format!("{stem} ({i}){ext}"))).find(|p| !taken(p)).unwrap_or(first)
}

/// Whether the rules may look at this file at all.
fn eligible(e: &Entry) -> bool {
    !e.is_dir && !e.hidden && !is_partial(&e.name) && std::fs::symlink_metadata(&e.path).is_ok_and(|m| m.is_file())
}

/// The first rule that takes the file decides. `auto`: a rule that doesn't
/// run by itself still decides, and the file then stays where it is.
fn step_for(rules: &[Rule], folder: &Path, e: &Entry, now: SystemTime, auto: bool) -> Option<Step> {
    let r = rules.iter().find(|r| r.on && r.matches(e, now) && r.problem(folder).is_none())?;
    if auto && (!r.auto || r.by_hand_only()) {
        return None;
    }
    let to = match &r.act {
        Act::Trash => None,
        Act::Move(t) => Some(target_dir(t, folder, e).ok().filter(|d| !same_dir(d, folder))?),
    };
    Some(Step {
        taken: to.as_ref().is_some_and(|d| std::fs::symlink_metadata(d.join(&e.name)).is_ok()),
        src: e.path.clone(),
        to,
        rule: r.title(),
        size: e.size,
        modified: e.modified,
    })
}

/// What sorting the whole folder now would do.
pub fn plan(set: &RuleSet) -> Result<Vec<Step>, String> {
    let folder = set.folder().ok_or(tr!("The Downloads folder can't be found"))?;
    if let Some(p) = folder_problem(&folder) {
        return Err(p);
    }
    let now = SystemTime::now();
    let list = fs::list_dir(&folder).map_err(|e| e.to_string())?;
    // An empty file next to an unfinished download is the browser holding
    // the name for it.
    let downloading = list.iter().any(|e| !e.is_dir && is_partial(&e.name));
    Ok(list
        .iter()
        .filter(|e| eligible(e) && !(downloading && e.size == 0))
        .filter_map(|e| step_for(&set.rules, &folder, e, now, false))
        .collect())
}

/// Whether a program still has the file open (for writing, on Linux).
pub fn in_use(p: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Asking for the file without sharing it fails while it is open.
        let r = std::fs::OpenOptions::new().read(true).share_mode(0).open(p);
        matches!(r, Err(e) if matches!(e.raw_os_error(), Some(32 | 33)))
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        let Ok(f) = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(p) else {
            return false;
        };
        // A read lease is refused with EAGAIN while the file is open for
        // writing. Other errors mean the drive has no leases: can't tell.
        unsafe {
            if libc::fcntl(f.as_raw_fd(), libc::F_SETLEASE, libc::F_RDLCK) == 0 {
                libc::fcntl(f.as_raw_fd(), libc::F_SETLEASE, libc::F_UNLCK);
                return false;
            }
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EAGAIN)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = p;
        false
    }
}

// ----------------------------------------------------------------------
// New files

struct Pending {
    due: Instant,
    /// Size and date at the last look.
    seen: Option<(u64, Option<SystemTime>)>,
}

/// Tells files that have just arrived from those that were already there.
/// Only the former are sorted by themselves: editing, saving or renaming a
/// file that lives in the folder never moves it.
struct Tracker {
    folder: PathBuf,
    known: HashSet<PathBuf>,
    pending: HashMap<PathBuf, Pending>,
    /// Known files that went away a moment ago.
    gone: HashMap<PathBuf, Instant>,
    /// First half of a rename: old name, its cookie, whether it was known.
    from: Option<(Option<usize>, bool)>,
}

impl Tracker {
    fn new(folder: &Path) -> std::io::Result<Self> {
        let known = std::fs::read_dir(folder)?
            .flatten()
            // Unfinished downloads are still to arrive.
            .filter(|d| !is_partial(&d.file_name().to_string_lossy()))
            .map(|d| d.path())
            .collect();
        Ok(Self { folder: folder.to_path_buf(), known, pending: HashMap::new(), gone: HashMap::new(), from: None })
    }

    fn event(&mut self, ev: &notify::Event, now: Instant) {
        let from = self.from.take();
        for p in &ev.paths {
            if p.parent() != Some(&self.folder) {
                continue;
            }
            match ev.kind {
                EventKind::Access(_) | EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {}
                EventKind::Remove(_) => {
                    self.left(p, now);
                }
                EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                    let known = self.left(p, now);
                    self.from = Some((ev.attrs.tracker(), known));
                }
                EventKind::Modify(ModifyKind::Name(RenameMode::To)) => match from {
                    // A file that was already here got another name.
                    Some((cookie, true)) if cookie == ev.attrs.tracker() => {
                        self.pending.remove(p);
                        self.known.insert(p.clone());
                    }
                    _ => self.arrived(p, now),
                },
                _ => self.arrived(p, now),
            }
        }
    }

    /// Returns whether it was a known file.
    fn left(&mut self, p: &Path, now: Instant) -> bool {
        self.pending.remove(p);
        let known = self.known.remove(p);
        if known {
            self.gone.retain(|_, t| now.duration_since(*t) < REAPPEAR);
            self.gone.insert(p.to_path_buf(), now);
        }
        known
    }

    fn arrived(&mut self, p: &Path, now: Instant) {
        if self.known.contains(p) || is_partial(&p.file_name().unwrap_or_default().to_string_lossy()) {
            return;
        }
        if self.gone.remove(p).is_some_and(|t| now.duration_since(t) < REAPPEAR) {
            self.known.insert(p.to_path_buf());
            return;
        }
        self.pending.insert(p.to_path_buf(), Pending { due: now + SETTLE, seen: None });
    }

    /// The watcher lost events: look for new files ourselves.
    fn rescan(&mut self, now: Instant) {
        for d in std::fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let p = d.path();
            if !self.pending.contains_key(&p) {
                self.arrived(&p, now);
            }
        }
    }

    fn next_due(&self) -> Option<Instant> {
        self.pending.values().map(|p| p.due).min()
    }

    /// New files that are complete, and what the rules do with them.
    fn ready(&mut self, rules: &[Rule], now: Instant) -> Vec<Step> {
        let due: Vec<PathBuf> = self.pending.iter().filter(|(_, p)| p.due <= now).map(|(k, _)| k.clone()).collect();
        let mut steps = Vec::new();
        for path in due {
            let Some(e) = fs::entry_of(&path) else {
                self.pending.remove(&path);
                continue;
            };
            if !eligible(&e) {
                self.pending.remove(&path);
                self.known.insert(path);
                continue;
            }
            if e.size == 0 {
                // Firefox keeps the name with an empty file until the
                // download is done; the finished file makes a new event.
                self.pending.remove(&path);
                continue;
            }
            let look = Some((e.size, e.modified));
            let p = self.pending.get_mut(&path).expect("pending");
            if p.seen != look {
                p.seen = look;
                p.due = now + CONFIRM;
                continue;
            }
            if in_use(&path) {
                p.due = now + BUSY_RETRY;
                continue;
            }
            self.pending.remove(&path);
            match step_for(rules, &self.folder, &e, SystemTime::now(), true) {
                Some(s) => steps.push(s),
                None => {
                    self.known.insert(path);
                }
            }
        }
        steps
    }
}

// ----------------------------------------------------------------------
// The background thread

enum Cmd {
    Set(RuleSet),
    Preview(RuleSet),
    /// These files are coming back (an undo): leave them alone.
    Known(Vec<PathBuf>),
    Fs(notify::Result<notify::Event>),
}

pub type Preview = Result<Vec<Step>, String>;

/// Plans and watches off the UI thread. There is no thread and no watcher
/// until automatic sorting is on or a preview is asked for.
pub struct Organizer {
    ctx: egui::Context,
    submit: Submitter,
    tx: Option<Sender<Cmd>>,
    previews: (Sender<Preview>, Receiver<Preview>),
    problem: Arc<Mutex<Option<String>>>,
}

impl Organizer {
    pub fn new(ctx: egui::Context, submit: Submitter) -> Self {
        Self { ctx, submit, tx: None, previews: unbounded(), problem: Arc::default() }
    }

    fn send(&mut self, c: Cmd) {
        let tx = self.tx.get_or_insert_with(|| {
            let (tx, rx) = unbounded();
            let mut w = Watching {
                ctx: self.ctx.clone(),
                submit: self.submit.clone(),
                previews: self.previews.0.clone(),
                problem: self.problem.clone(),
                tx: tx.clone(),
                set: RuleSet::default(),
                live: None,
                retry: None,
            };
            std::thread::Builder::new()
                .name("folder-rules".into())
                .spawn(move || w.run(rx))
                .expect("spawn rules thread");
            tx
        });
        let _ = tx.send(c);
    }

    /// The rules changed (or CircleBack started).
    pub fn set(&mut self, set: &RuleSet) {
        if set.auto || self.tx.is_some() {
            self.send(Cmd::Set(set.clone()));
        }
    }

    pub fn preview(&mut self, set: &RuleSet) {
        while self.previews.1.try_recv().is_ok() {}
        self.send(Cmd::Preview(set.clone()));
    }

    pub fn poll_preview(&self) -> Option<Preview> {
        self.previews.1.try_recv().ok()
    }

    /// Before an undo: files that come back must not be sorted again.
    pub fn leave_alone(&mut self, paths: Vec<PathBuf>) {
        if self.tx.is_some() && !paths.is_empty() {
            self.send(Cmd::Known(paths));
        }
    }

    /// Why new files are not being sorted although that is switched on.
    pub fn problem(&self) -> Option<String> {
        self.problem.lock().ok()?.clone()
    }
}

struct Watching {
    ctx: egui::Context,
    submit: Submitter,
    previews: Sender<Preview>,
    problem: Arc<Mutex<Option<String>>>,
    tx: Sender<Cmd>,
    set: RuleSet,
    live: Option<(notify::RecommendedWatcher, Tracker)>,
    /// When to try watching again after it failed.
    retry: Option<Instant>,
}

impl Watching {
    fn run(&mut self, rx: Receiver<Cmd>) {
        loop {
            let next = self.live.as_ref().and_then(|l| l.1.next_due()).into_iter().chain(self.retry).min();
            let got = match next {
                Some(t) => rx.recv_deadline(t),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let now = Instant::now();
            match got {
                Ok(Cmd::Set(s)) => {
                    let same = s.auto == self.set.auto && s.folder() == self.set.folder() && self.live.is_some();
                    self.set = s;
                    if !same {
                        self.watch();
                    }
                }
                Ok(Cmd::Preview(s)) => {
                    let _ = self.previews.send(plan(&s));
                    self.ctx.request_repaint();
                }
                Ok(Cmd::Known(paths)) => {
                    if let Some((_, t)) = &mut self.live {
                        for p in paths.into_iter().filter(|p| p.parent() == Some(&t.folder)) {
                            t.pending.remove(&p);
                            t.known.insert(p);
                        }
                    }
                }
                Ok(Cmd::Fs(ev)) => self.fs_event(ev, now),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if self.retry.is_some_and(|t| t <= now) {
                self.watch();
            }
            if let Some((_, t)) = &mut self.live {
                let steps = t.ready(&self.set.rules, now);
                if !steps.is_empty() {
                    self.submit.submit(Op::Organize { steps, auto: true });
                    self.ctx.request_repaint();
                }
            }
        }
    }

    fn fs_event(&mut self, ev: notify::Result<notify::Event>, now: Instant) {
        let Some((_, t)) = &mut self.live else { return };
        match ev {
            Ok(ev) => {
                if ev.need_rescan() {
                    t.rescan(now);
                }
                t.event(&ev, now);
                // The folder itself went away.
                if ev.paths.iter().any(|p| *p == t.folder) && !t.folder.is_dir() {
                    self.watch();
                }
            }
            Err(_) => t.rescan(now),
        }
    }

    /// Start or stop watching, as the settings say.
    fn watch(&mut self) {
        self.live = None;
        self.retry = None;
        let mut problem = None;
        if self.set.auto {
            match self.try_watch() {
                Ok(l) => self.live = Some(l),
                Err(e) => {
                    problem = Some(e);
                    self.retry = Some(Instant::now() + RETRY_WATCH);
                }
            }
        }
        if let Ok(mut p) = self.problem.lock()
            && *p != problem
        {
            *p = problem;
            self.ctx.request_repaint();
        }
    }

    fn try_watch(&self) -> Result<(notify::RecommendedWatcher, Tracker), String> {
        let folder = self.set.folder().ok_or(tr!("The Downloads folder can't be found"))?;
        if let Some(p) = folder_problem(&folder) {
            return Err(p);
        }
        let tx = self.tx.clone();
        let mut w = notify::recommended_watcher(move |ev: notify::Result<notify::Event>| {
            if !matches!(&ev, Ok(e) if matches!(e.kind, EventKind::Access(_))) {
                let _ = tx.send(Cmd::Fs(ev));
            }
        })
        .map_err(|e| e.to_string())?;
        w.watch(&folder, RecursiveMode::NonRecursive).map_err(|e| e.to_string())?;
        let t = Tracker::new(&folder).map_err(|e| e.to_string())?;
        Ok((w, t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, RemoveKind};

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cb-rules-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // The watcher and the tests must spell it the same way.
        d
    }

    fn entry(name: &str, size: u64, days_old: u64) -> Entry {
        Entry {
            name: name.into(),
            name_lower: name.to_lowercase(),
            path: Path::new("/d").join(name),
            is_dir: false,
            size,
            modified: Some(SystemTime::now() - Duration::from_secs(days_old * 86_400 + 60)),
            created: None,
            hidden: false,
        }
    }

    fn fits(c: Cond, e: &Entry) -> bool {
        c.matches(e, SystemTime::now())
    }

    #[test]
    fn conditions() {
        let e = entry("Invoice March.PDF", 5 << 20, 10);
        let name = |op, t: &str| Cond::Name { op, text: t.into() };
        assert!(fits(name(NameOp::Contains, "march"), &e));
        assert!(fits(name(NameOp::Starts, "invoice"), &e));
        assert!(fits(name(NameOp::Ends, ".pdf"), &e));
        assert!(fits(name(NameOp::Pattern, "x*; invoice *.pdf"), &e));
        // A pattern with a space is one pattern, not two.
        assert!(!fits(name(NameOp::Pattern, "report *.pdf"), &e));
        assert!(!fits(name(NameOp::Contains, " "), &e), "an empty condition fits nothing");
        assert!(fits(Cond::Ext("jpg, .PDF".into()), &e));
        assert!(fits(Cond::Ext("tar.gz".into()), &entry("a.tar.gz", 1, 0)));
        assert!(!fits(Cond::Ext("pdf".into()), &entry(".pdf", 1, 0)));
        assert!(fits(Cond::Kind(vec![Kind::Document]), &e));
        assert!(!fits(Cond::Kind(vec![]), &e));
        assert!(fits(Cond::Size { more: true, mb: 4.5 }, &e) && !fits(Cond::Size { more: false, mb: 5.0 }, &e));
        assert!(fits(Cond::Age { older: true, days: 9 }, &e) && !fits(Cond::Age { older: true, days: 11 }, &e));
        assert!(fits(Cond::Age { older: false, days: 11 }, &e));
    }

    #[test]
    fn destinations() {
        let d = if cfg!(windows) { Path::new("C:\\d") } else { Path::new("/d") };
        let mut e = entry("a.JPG", 1, 0);
        // Noon, so the date is the same in every time zone near UTC.
        e.modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_772_366_400));
        let to = |t: &str| target_dir(t, d, &e);
        assert_eq!(to("Images").unwrap(), d.join("Images"));
        assert_eq!(to("{kind}/{year}/{month}").unwrap(), d.join("Images/2026/03"));
        assert_eq!(to("{ext}").unwrap(), d.join("jpg"));
        for bad in ["", "../x", "a/../../x", "{yeer}", "{year", "year}"] {
            assert!(to(bad).is_err(), "{bad}");
        }
        let r = Rule { conds: vec![Cond::Ext("jpg".into())], act: Act::Move("./".into()), ..Rule::default() };
        assert!(r.problem(d).is_some(), "moving to the same folder is no rule");
    }

    #[test]
    fn first_rule_wins_and_unfinished_files_stay() {
        let d = dir("plan");
        for (n, c) in [("a.jpg", "x"), ("b.pdf", "x"), ("c.zip.part", "x"), ("c.zip", ""), ("d.bin", "x"), (".hidden.jpg", "x")] {
            std::fs::write(d.join(n), c).unwrap();
        }
        std::fs::create_dir_all(d.join("folder.jpg")).unwrap();
        let mut rules = vec![Rule { conds: vec![Cond::Ext("jpg".into())], act: Act::Move("First".into()), ..Rule::default() }];
        rules.extend(RuleSet::usual());
        let set = RuleSet { folder: Some(d.clone()), auto: false, rules };
        let mut got: Vec<_> = plan(&set).unwrap().into_iter().map(|s| (fs::display_name(&s.src), s.to.unwrap())).collect();
        got.sort();
        #[cfg(windows)] // A leading dot doesn't hide a file there.
        got.retain(|g| g.0 != ".hidden.jpg");
        assert_eq!(got, [("a.jpg".into(), d.join("First")), ("b.pdf".into(), d.join("Documents"))]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn folders_that_are_refused() {
        assert!(folder_problem(Path::new("Downloads")).is_some());
        let home = PathBuf::from(std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap());
        assert!(folder_problem(&home).is_some());
        assert!(folder_problem(home.parent().unwrap_or(&home)).is_some());
        assert!(folder_problem(Path::new(if cfg!(windows) { "C:\\Windows" } else { "/usr" })).is_some());
        let d = dir("ok");
        assert_eq!(folder_problem(&d), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    fn auto_rules() -> Vec<Rule> {
        let mut v = RuleSet::usual();
        v[0].auto = false; // images only by hand
        v
    }

    /// Everything due from now on, looked at twice.
    fn settle(t: &mut Tracker, now: Instant) -> Vec<String> {
        let mut v = t.ready(&auto_rules(), now + SETTLE);
        assert!(v.is_empty(), "looked at only once");
        v = t.ready(&auto_rules(), now + SETTLE + CONFIRM);
        v.iter().map(|s| fs::display_name(&s.src)).collect()
    }

    #[test]
    fn only_files_that_arrive_are_sorted() {
        let d = dir("track");
        std::fs::write(d.join("old.pdf"), "x").unwrap();
        std::fs::write(d.join("big.zip.crdownload"), "x").unwrap();
        let mut t = Tracker::new(&d).unwrap();
        let now = Instant::now();
        let ev = |k, n: &str| notify::Event::new(k).add_path(d.join(n));
        let name = |m| EventKind::Modify(ModifyKind::Name(m));
        let created = EventKind::Create(CreateKind::Any);
        let changed = EventKind::Modify(ModifyKind::Any);

        // Editing a file that lives here, and saving by replacing it.
        t.event(&ev(changed, "old.pdf"), now);
        t.event(&ev(EventKind::Remove(RemoveKind::Any), "old.pdf"), now);
        t.event(&ev(created, "old.pdf"), now);
        assert!(t.pending.is_empty());
        // Renaming it.
        std::fs::rename(d.join("old.pdf"), d.join("new.pdf")).unwrap();
        t.event(&ev(name(RenameMode::From), "old.pdf"), now);
        t.event(&ev(name(RenameMode::To), "new.pdf"), now);
        assert!(t.pending.is_empty());

        // A download that finishes, one that is still running, an image
        // (its rule is by hand), and one moved in from elsewhere.
        std::fs::rename(d.join("big.zip.crdownload"), d.join("big.zip")).unwrap();
        t.event(&ev(name(RenameMode::From), "big.zip.crdownload"), now);
        t.event(&ev(name(RenameMode::To), "big.zip"), now);
        std::fs::write(d.join("run.zip"), "").unwrap();
        std::fs::write(d.join("run.zip.part"), "x").unwrap();
        t.event(&ev(created, "run.zip"), now);
        t.event(&ev(created, "run.zip.part"), now);
        std::fs::write(d.join("pic.png"), "x").unwrap();
        t.event(&ev(created, "pic.png"), now);
        std::fs::write(d.join("moved.mp3"), "x").unwrap();
        t.event(&ev(name(RenameMode::To), "moved.mp3"), now);
        let mut got = settle(&mut t, now);
        got.sort();
        assert_eq!(got, ["big.zip", "moved.mp3"]);
        assert!(t.pending.is_empty());

        // Firefox's placeholder becomes the real file.
        std::fs::rename(d.join("run.zip.part"), d.join("run.zip")).unwrap();
        t.event(&ev(name(RenameMode::From), "run.zip.part"), now);
        t.event(&ev(name(RenameMode::To), "run.zip"), now);
        assert_eq!(settle(&mut t, now), ["run.zip"]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_growing_or_open_file_waits() {
        let d = dir("grow");
        let mut t = Tracker::new(&d).unwrap();
        let now = Instant::now();
        let p = d.join("a.zip");
        std::fs::write(&p, "x").unwrap();
        t.arrived(&p, now);
        assert!(t.ready(&auto_rules(), now + SETTLE).is_empty());
        std::fs::write(&p, "xxxx").unwrap();
        let later = now + SETTLE + CONFIRM;
        assert!(t.ready(&auto_rules(), later).is_empty(), "it changed");
        #[cfg(any(windows, target_os = "linux"))]
        {
            let f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
            assert!(in_use(&p));
            assert!(t.ready(&auto_rules(), later + CONFIRM).is_empty(), "it is open");
            drop(f);
            assert!(!in_use(&p));
        }
        assert_eq!(t.ready(&auto_rules(), later + CONFIRM + BUSY_RETRY).len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The real thing: watcher, thread, file operations and undo.
    #[test]
    fn new_files_are_sorted_and_undo_sticks() {
        let d = dir("live");
        std::fs::write(d.join("before.zip"), "x").unwrap();
        let ctx = egui::Context::default();
        let mut ops = crate::ops::Ops::new(ctx.clone());
        let mut o = Organizer::new(ctx, ops.submitter());
        o.set(&RuleSet { folder: Some(d.clone()), auto: true, rules: RuleSet::usual() });
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(o.problem(), None);
        std::fs::write(d.join("new.zip.part"), "zip").unwrap();
        std::fs::rename(d.join("new.zip.part"), d.join("new.zip")).unwrap();
        let mut wait = |secs: u64| {
            let end = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < end {
                if let Some((_, r)) = ops.poll().pop() {
                    return Some(r);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            None
        };
        let r = wait(15).expect("sorted by itself");
        assert!(r.auto && !r.is_error, "{}", r.message);
        assert_eq!(r.message, "Sorted 1 new file");
        assert_eq!(std::fs::read_to_string(d.join("Archives/new.zip")).unwrap(), "zip");
        assert!(d.join("before.zip").exists());
        // Undone files stay put.
        o.leave_alone(vec![d.join("new.zip")]);
        o.submit.submit(Op::Undo(r.undo.unwrap()));
        let r = wait(5).unwrap();
        assert!(!r.is_error, "{}", r.message);
        assert!(d.join("new.zip").exists() && !d.join("Archives").exists());
        assert!(wait(6).is_none(), "sorted again after the undo");
        assert!(d.join("new.zip").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
