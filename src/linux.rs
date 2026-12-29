//! Linux (freedesktop / GNOME) integration: icon theme lookup, MIME types,
//! installed applications for "Open with", mounted volumes, and the GNOME
//! file clipboard. Everything is read straight from the standard files under
//! XDG data dirs (no GTK), indexed once on first use, and cheap afterwards.

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::shell::IconImage;

// ----------------------------------------------------------------------
// XDG locations

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".local/share"))
}

fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".config"))
}

/// $XDG_DATA_HOME first, then $XDG_DATA_DIRS (which on Fedora also holds the
/// Flatpak export dirs, so Flatpak apps and their icons are found too).
fn data_dirs() -> Vec<PathBuf> {
    let mut v = vec![data_home()];
    let dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    for d in dirs.split(':').filter(|d| !d.is_empty()) {
        let p = PathBuf::from(d);
        if !v.contains(&p) {
            v.push(p);
        }
    }
    for extra in [
        home().join(".local/share/flatpak/exports/share"),
        PathBuf::from("/var/lib/flatpak/exports/share"),
        PathBuf::from("/usr/share"),
    ] {
        if !v.contains(&extra) {
            v.push(extra);
        }
    }
    v
}

/// The XDG user dirs (Desktop, Downloads, ...), which may be localized
/// ("Scaricati") or moved. Keys are the XDG names: DESKTOP, DOWNLOAD, ...
pub fn user_dirs() -> &'static HashMap<String, PathBuf> {
    static DIRS: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();
    DIRS.get_or_init(|| {
        let mut out = HashMap::new();
        let home = home();
        let text = fs::read_to_string(config_home().join("user-dirs.dirs")).unwrap_or_default();
        for line in text.lines() {
            let line = line.trim();
            let Some(rest) = line.strip_prefix("XDG_") else { continue };
            let Some((key, val)) = rest.split_once('=') else { continue };
            let Some(key) = key.strip_suffix("_DIR") else { continue };
            let val = val.trim().trim_matches('"');
            let p = if let Some(r) = val.strip_prefix("$HOME") {
                home.join(r.trim_start_matches('/'))
            } else {
                PathBuf::from(val)
            };
            // A dir set to $HOME itself means "disabled".
            if p != home {
                out.insert(key.to_owned(), p);
            }
        }
        for (key, name) in [
            ("DESKTOP", "Desktop"),
            ("DOCUMENTS", "Documents"),
            ("DOWNLOAD", "Downloads"),
            ("MUSIC", "Music"),
            ("PICTURES", "Pictures"),
            ("VIDEOS", "Videos"),
            ("TEMPLATES", "Templates"),
            ("PUBLICSHARE", "Public"),
        ] {
            out.entry(key.to_owned()).or_insert_with(|| home.join(name));
        }
        out
    })
}

pub fn trash_files_dir() -> PathBuf {
    data_home().join("Trash/files")
}

// ----------------------------------------------------------------------
// Mounted volumes

#[derive(Clone, Debug)]
pub struct Mount {
    pub path: PathBuf,
    /// "btrfs", "exfat", "fuse.gvfsd-fuse", ...
    pub fstype: String,
}

/// "/" plus user-visible mounts (USB sticks, other disks, network shares
/// mounted by GNOME), like the volumes GNOME Files lists in its sidebar.
pub fn mounts() -> Vec<Mount> {
    // The sidebar asks every frame; re-read mountinfo at most twice a second.
    static CACHE: Mutex<Option<(Instant, Vec<Mount>)>> = Mutex::new(None);
    let mut g = CACHE.lock().unwrap();
    if let Some((at, v)) = g.as_ref() {
        if at.elapsed() < Duration::from_millis(500) {
            return v.clone();
        }
    }
    let v = read_mounts();
    *g = Some((Instant::now(), v.clone()));
    v
}

fn read_mounts() -> Vec<Mount> {
    let mut out = vec![Mount {
        path: PathBuf::from("/"),
        fstype: String::new(),
    }];
    let text = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let user_media = ["/run/media/", "/media/", "/mnt/"];
    for line in text.lines() {
        // id parent maj:min root mountpoint opts ... - fstype source superopts
        let cols: Vec<&str> = line.split(' ').collect();
        let Some(mp) = cols.get(4) else { continue };
        let mp = unescape_mount(mp);
        let fstype = cols
            .iter()
            .position(|c| *c == "-")
            .and_then(|i| cols.get(i + 1))
            .copied()
            .unwrap_or("");
        if mp == "/" {
            // The last one listed is on top.
            out[0].fstype = fstype.to_owned();
            continue;
        }
        let visible = user_media.iter().any(|m| mp.starts_with(m))
            || (mp.starts_with("/run/user/") && mp.contains("/gvfs/"));
        if !visible || matches!(fstype, "autofs" | "tmpfs" | "squashfs" | "fuse.portal") {
            continue;
        }
        let path = PathBuf::from(&mp);
        if out.iter().any(|m| m.path == path) {
            continue;
        }
        out.push(Mount { path, fstype: fstype.to_owned() });
    }
    out
}

fn unescape_mount(s: &str) -> String {
    // mountinfo escapes space, tab, newline and backslash as \ooo.
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 4 <= b.len() {
            if let Some(n) = std::str::from_utf8(&b[i + 1..i + 4]).ok().and_then(|t| u8::from_str_radix(t, 8).ok()) {
                out.push(n);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// "Fedora Linux", from /etc/os-release.
pub fn os_name() -> String {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        let text = fs::read_to_string("/etc/os-release")
            .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
            .unwrap_or_default();
        text.lines()
            .find_map(|l| l.strip_prefix("NAME="))
            .map(|v| v.trim_matches('"').to_owned())
            .unwrap_or_else(|| "Computer".to_owned())
    })
    .clone()
}

pub fn is_removable_mount(p: &Path) -> bool {
    let s = p.to_string_lossy();
    (s.starts_with("/run/media/") && p.components().count() == 5)
        || (s.starts_with("/media/") && p.components().count() >= 3)
}

/// The block device ("nvme0n1p3", "dm-0") of the filesystem holding `p`.
pub fn device_of(p: &Path) -> Option<String> {
    let text = fs::read_to_string("/proc/self/mountinfo").ok()?;
    let source = mount_source(&text, p)?;
    // "/dev/mapper/…" and "/dev/disk/…" are links to the device itself.
    let dev = fs::canonicalize(source).ok().filter(|d| d.starts_with("/dev"))?;
    Some(dev.file_name()?.to_string_lossy().into_owned())
}

/// What is mounted where `p` is: the deepest mount, and the last one there.
fn mount_source(mountinfo: &str, p: &Path) -> Option<String> {
    mountinfo
        .lines()
        .filter_map(|l| {
            let (left, right) = l.split_once(" - ")?;
            let at = PathBuf::from(unescape_mount(left.split(' ').nth(4)?));
            p.starts_with(&at).then(|| (at.components().count(), right.split(' ').nth(1).map(unescape_mount)))
        })
        .max_by_key(|m| m.0)?
        .1
}

/// Free and total bytes of the filesystem holding `p`.
pub fn disk_space(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let bs = st.f_frsize as u64;
    Some((st.f_bavail as u64 * bs, st.f_blocks as u64 * bs))
}

// ----------------------------------------------------------------------
// MIME types (shared-mime-info)

struct MimeDb {
    by_ext: HashMap<String, String>,
    generic_icon: HashMap<String, String>,
    icon: HashMap<String, String>,
    parents: HashMap<String, Vec<String>>,
    aliases: HashMap<String, String>,
}

fn mime_db() -> &'static MimeDb {
    static DB: OnceLock<MimeDb> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = MimeDb {
            by_ext: HashMap::new(),
            generic_icon: HashMap::new(),
            icon: HashMap::new(),
            parents: HashMap::new(),
            aliases: HashMap::new(),
        };
        // Highest-priority dirs first; first definition wins.
        for d in data_dirs() {
            let m = d.join("mime");
            let mut weighted: Vec<(u32, String, String)> = Vec::new();
            for line in read_lines(&m.join("globs2")) {
                let mut it = line.splitn(4, ':');
                let (Some(w), Some(mime), Some(glob)) = (it.next(), it.next(), it.next()) else {
                    continue;
                };
                let Some(ext) = glob.strip_prefix("*.") else { continue };
                if ext.contains(['*', '?', '[']) {
                    continue;
                }
                weighted.push((w.parse().unwrap_or(50), ext.to_lowercase(), mime.to_owned()));
            }
            weighted.sort_by(|a, b| b.0.cmp(&a.0));
            for (_, ext, mime) in weighted {
                db.by_ext.entry(ext).or_insert(mime);
            }
            for line in read_lines(&m.join("generic-icons")) {
                if let Some((a, b)) = line.split_once(':') {
                    db.generic_icon.entry(a.to_owned()).or_insert(b.to_owned());
                }
            }
            for line in read_lines(&m.join("icons")) {
                if let Some((a, b)) = line.split_once(':') {
                    db.icon.entry(a.to_owned()).or_insert(b.to_owned());
                }
            }
            for line in read_lines(&m.join("subclasses")) {
                if let Some((a, b)) = line.split_once(' ') {
                    let v = db.parents.entry(a.to_owned()).or_default();
                    if !v.iter().any(|x| x == b) {
                        v.push(b.to_owned());
                    }
                }
            }
            for line in read_lines(&m.join("aliases")) {
                if let Some((a, b)) = line.split_once(' ') {
                    db.aliases.entry(a.to_owned()).or_insert(b.to_owned());
                }
            }
        }
        db
    })
}

fn read_lines(p: &Path) -> Vec<String> {
    fs::read_to_string(p)
        .map(|t| {
            t.lines()
                .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The MIME type of a file, guessed from its name.
pub fn mime_of(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return "inode/directory".to_owned();
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let db = mime_db();
    // Try the longest suffix first, so "x.tar.gz" finds "tar.gz".
    let mut rest = name.as_str();
    while let Some(i) = rest.find('.') {
        let ext = &rest[i + 1..];
        if let Some(m) = db.by_ext.get(ext) {
            return m.clone();
        }
        rest = ext;
    }
    "application/octet-stream".to_owned()
}

/// The type plus its ancestors (text/x-rust -> text/plain -> ...).
fn mime_chain(mime: &str) -> Vec<String> {
    let db = mime_db();
    let mut out = vec![db.aliases.get(mime).cloned().unwrap_or_else(|| mime.to_owned())];
    let mut i = 0;
    while i < out.len() && out.len() < 12 {
        if let Some(ps) = db.parents.get(&out[i]) {
            for p in ps {
                if !out.contains(p) {
                    out.push(p.clone());
                }
            }
        }
        i += 1;
    }
    if mime.starts_with("text/") && !out.iter().any(|m| m == "text/plain") {
        out.push("text/plain".to_owned());
    }
    out
}

// ----------------------------------------------------------------------
// Icon theme

const ICON_PX: u32 = 48;

struct IconIndex {
    /// name -> (score, file). Lower theme index wins, then higher score.
    files: HashMap<String, PathBuf>,
}

fn current_icon_theme() -> Option<String> {
    let out = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "icon-theme"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_owned();
    (!s.is_empty()).then_some(s)
}

fn icon_index() -> &'static IconIndex {
    static IDX: OnceLock<IconIndex> = OnceLock::new();
    IDX.get_or_init(|| {
        let mut bases = vec![home().join(".icons")];
        bases.extend(data_dirs().into_iter().map(|d| d.join("icons")));

        // The theme chain: user's theme, what it inherits, Adwaita, hicolor.
        let mut chain: Vec<String> = Vec::new();
        let mut queue: Vec<String> = current_icon_theme().into_iter().collect();
        queue.push("Adwaita".into());
        queue.push("AdwaitaLegacy".into());
        while let Some(t) = (!queue.is_empty()).then(|| queue.remove(0)) {
            if chain.contains(&t) || chain.len() > 8 {
                continue;
            }
            for b in &bases {
                let idx = b.join(&t).join("index.theme");
                for line in read_lines(&idx) {
                    if let Some(v) = line.strip_prefix("Inherits=") {
                        for p in v.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                            if p != "hicolor" {
                                queue.insert(0, p.to_owned());
                            }
                        }
                    }
                }
            }
            chain.push(t);
        }
        chain.push("hicolor".into());

        let mut files: HashMap<String, PathBuf> = HashMap::new();
        for theme in &chain {
            let mut best: HashMap<String, (u32, PathBuf)> = HashMap::new();
            for b in &bases {
                collect_icons(&b.join(theme), 0, &mut best);
            }
            for (name, (_, p)) in best {
                files.entry(name).or_insert(p);
            }
        }
        // Unthemed fallbacks (some apps install only here).
        for b in data_dirs() {
            if let Ok(rd) = fs::read_dir(b.join("pixmaps")) {
                for e in rd.flatten() {
                    let p = e.path();
                    if let (Some(stem), Some(ext)) = (p.file_stem(), p.extension()) {
                        if ext == "png" || ext == "svg" {
                            files
                                .entry(stem.to_string_lossy().into_owned())
                                .or_insert(p);
                        }
                    }
                }
            }
        }
        IconIndex { files }
    })
}

fn collect_icons(dir: &Path, depth: usize, best: &mut HashMap<String, (u32, PathBuf)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let dname = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    for e in rd.flatten() {
        let p = e.path();
        let ft = match e.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        let is_dir = ft.is_dir() || (ft.is_symlink() && p.is_dir());
        if is_dir {
            let n = e.file_name().to_string_lossy().into_owned();
            if depth < 3 && !n.starts_with("symbolic") && n != "cursors" {
                collect_icons(&p, depth + 1, best);
            }
            continue;
        }
        let Some(ext) = p.extension().and_then(|x| x.to_str()) else { continue };
        if ext != "svg" && ext != "png" {
            continue;
        }
        let Some(stem) = p.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        if stem.ends_with("-symbolic") {
            continue;
        }
        // Score by the size dir in the path ("48x48", "scalable", "256x256@2").
        let size_dir = p
            .ancestors()
            .skip(1)
            .take(3)
            .filter_map(|a| a.file_name()?.to_str().map(str::to_owned))
            .find(|n| n == "scalable" || n.contains('x'))
            .unwrap_or_else(|| dname.clone());
        let score = if size_dir == "scalable" && ext == "svg" {
            1000
        } else {
            let n: u32 = size_dir
                .split(['x', '@'])
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            if n >= ICON_PX { 900 - (n - ICON_PX).min(800) } else { n * 10 }
        };
        match best.get(&stem) {
            Some((s, _)) if *s >= score => {}
            _ => {
                best.insert(stem, (score, p));
            }
        }
    }
}

fn lookup_icon(name: &str) -> Option<IconImage> {
    if name.starts_with('/') {
        return render(Path::new(name));
    }
    let p = icon_index().files.get(name)?;
    render(p)
}

fn render(p: &Path) -> Option<IconImage> {
    let size = ICON_PX;
    if p.extension().is_some_and(|e| e == "svg") {
        render_svg(&fs::read(p).ok()?, size)
    } else {
        let img = image::open(p).ok()?;
        let img = if img.width() > size || img.height() > size {
            img.resize(size, size, image::imageops::FilterType::Triangle)
        } else {
            img
        };
        let rgba = img.to_rgba8();
        Some(IconImage {
            width: rgba.width() as usize,
            height: rgba.height() as usize,
            rgba: rgba.into_raw(),
        })
    }
}

/// Rasterize an SVG into a `size`-pixel square, straight (not premultiplied) RGBA.
pub fn render_svg(data: &[u8], size: u32) -> Option<IconImage> {
    {
        let tree = resvg::usvg::Tree::from_data(data, &resvg::usvg::Options::default()).ok()?;
        let ts = tree.size();
        let scale = size as f32 / ts.width().max(ts.height());
        let mut pm = resvg::tiny_skia::Pixmap::new(size, size)?;
        let dx = (size as f32 - ts.width() * scale) / 2.0;
        let dy = (size as f32 - ts.height() * scale) / 2.0;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, dx, dy),
            &mut pm.as_mut(),
        );
        // tiny-skia is premultiplied; egui wants straight alpha here.
        let mut rgba = pm.take();
        for px in rgba.chunks_exact_mut(4) {
            let a = px[3] as u32;
            if a > 0 && a < 255 {
                for c in &mut px[..3] {
                    *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        Some(IconImage {
            width: size as usize,
            height: size as usize,
            rgba,
        })
    }
}

/// Theme icon names for a folder, special ones first.
fn folder_icon_names(path: &Path) -> Vec<String> {
    let mut v = Vec::new();
    if path == Path::new("/") {
        v.push("drive-harddisk".into());
    } else if is_removable_mount(path) {
        v.extend(["drive-removable-media".into(), "media-removable".into(), "drive-harddisk".into()]);
    } else if path == home() {
        v.push("user-home".into());
    } else if path == trash_files_dir() {
        v.push("user-trash".into());
    } else {
        for (key, p) in user_dirs() {
            if p == path {
                let n = match key.as_str() {
                    "DESKTOP" => "user-desktop",
                    "DOCUMENTS" => "folder-documents",
                    "DOWNLOAD" => "folder-download",
                    "MUSIC" => "folder-music",
                    "PICTURES" => "folder-pictures",
                    "VIDEOS" => "folder-videos",
                    "TEMPLATES" => "folder-templates",
                    "PUBLICSHARE" => "folder-publicshare",
                    _ => continue,
                };
                v.push(n.into());
            }
        }
    }
    v.push("folder".into());
    v
}

/// Whether a folder has its own icon (home, Downloads, drives...).
pub fn folder_is_special(path: &Path) -> bool {
    folder_icon_names(path).len() > 1
}

/// Icon theme names for a file or folder, most specific first.
fn icon_names(path: &Path, is_dir: bool, generic: bool) -> Vec<String> {
    if is_dir {
        return if generic { vec!["folder".to_owned()] } else { folder_icon_names(path) };
    }
    let mut names: Vec<String> = Vec::new();
    if !generic && path.extension().is_some_and(|e| e == "desktop") {
        if let Some(i) = read_desktop(path).and_then(|a| a.icon) {
            names.push(i);
        }
    }
    let mime = mime_of(path, false);
    let db = mime_db();
    if let Some(i) = db.icon.get(&mime) {
        names.push(i.clone());
    }
    names.push(mime.replace('/', "-"));
    if let Some(g) = db.generic_icon.get(&mime) {
        names.push(g.clone());
    }
    let major = mime.split('/').next().unwrap_or("application");
    names.push(format!("{major}-x-generic"));
    names.push("application-x-generic".into());
    names.push("text-x-generic".into());
    names
}

/// A file or folder's icon from the current icon theme.
pub fn icon(path: &Path, is_dir: bool, generic: bool) -> Option<IconImage> {
    icon_names(path, is_dir, generic).iter().find_map(|n| lookup_icon(n))
}

/// The best icon theme name for a path (for GNOME Shell, which draws it).
pub fn icon_name(path: &Path, is_dir: bool) -> String {
    let names = icon_names(path, is_dir, false);
    let idx = icon_index();
    names
        .iter()
        .find(|n| n.starts_with('/') || idx.files.contains_key(n.as_str()))
        .cloned()
        .unwrap_or_else(|| if is_dir { "folder".into() } else { "text-x-generic".into() })
}

// ----------------------------------------------------------------------
// Applications ("Open with")

#[derive(Clone, Debug)]
pub struct AppInfo {
    pub id: String,
    pub name: String,
    pub file: PathBuf,
    pub icon: Option<String>,
    mimes: Vec<String>,
    hidden: bool,
}

fn read_desktop(p: &Path) -> Option<AppInfo> {
    let text = fs::read_to_string(p).ok()?;
    let lang = std::env::var("LANG").unwrap_or_default();
    let lang = lang.split(['.', '@']).next().unwrap_or("").to_owned();
    let short = lang.split('_').next().unwrap_or("").to_owned();
    let mut in_main = false;
    let (mut name, mut name_l, mut name_s) = (None, None, None);
    let mut icon = None;
    let mut mimes = Vec::new();
    let mut hidden = false;
    let mut is_app = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "Name" => name = Some(v.to_owned()),
            "Icon" => icon = Some(v.to_owned()),
            "MimeType" => mimes = v.split(';').filter(|s| !s.is_empty()).map(str::to_owned).collect(),
            "NoDisplay" | "Hidden" => hidden |= v == "true",
            "Type" => is_app = v == "Application",
            _ if !lang.is_empty() && k == format!("Name[{lang}]") => name_l = Some(v.to_owned()),
            _ if !short.is_empty() && k == format!("Name[{short}]") => name_s = Some(v.to_owned()),
            _ => {}
        }
    }
    if !is_app {
        return None;
    }
    Some(AppInfo {
        id: p.file_name()?.to_string_lossy().into_owned(),
        name: name_l.or(name_s).or(name)?,
        file: p.to_path_buf(),
        icon,
        mimes,
        hidden,
    })
}

struct AppDb {
    apps: HashMap<String, AppInfo>,
    /// mime -> default desktop ids, from mimeapps.list files.
    defaults: HashMap<String, Vec<String>>,
    added: HashMap<String, Vec<String>>,
    removed: HashMap<String, Vec<String>>,
}

fn app_db() -> &'static Mutex<(Instant, std::sync::Arc<AppDb>)> {
    static DB: OnceLock<Mutex<(Instant, std::sync::Arc<AppDb>)>> = OnceLock::new();
    DB.get_or_init(|| Mutex::new((Instant::now(), std::sync::Arc::new(load_apps()))))
}

fn apps() -> std::sync::Arc<AppDb> {
    let mut g = app_db().lock().unwrap();
    // Pick up newly installed apps now and then.
    if g.0.elapsed() > Duration::from_secs(60) {
        *g = (Instant::now(), std::sync::Arc::new(load_apps()));
    }
    g.1.clone()
}

/// Read the apps and default-app lists again (after changing defaults).
fn reload_apps() {
    *app_db().lock().unwrap() = (Instant::now(), std::sync::Arc::new(load_apps()));
}

fn load_apps() -> AppDb {
    let mut apps = HashMap::new();
    for d in data_dirs() {
        scan_apps(&d.join("applications"), "", &mut apps);
    }
    let mut db = AppDb {
        apps,
        defaults: HashMap::new(),
        added: HashMap::new(),
        removed: HashMap::new(),
    };
    let desktops: Vec<String> = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect();
    // Highest priority first: user config, then system config, then data dirs.
    let mut lists = Vec::new();
    for base in std::iter::once(config_home()).chain(
        std::env::var("XDG_CONFIG_DIRS")
            .unwrap_or_else(|_| "/etc/xdg".into())
            .split(':')
            .map(PathBuf::from),
    ) {
        for de in &desktops {
            lists.push(base.join(format!("{de}-mimeapps.list")));
        }
        lists.push(base.join("mimeapps.list"));
    }
    for d in data_dirs() {
        for de in &desktops {
            lists.push(d.join(format!("applications/{de}-mimeapps.list")));
        }
        lists.push(d.join("applications/mimeapps.list"));
    }
    for l in lists {
        let mut section = String::new();
        for line in read_lines(&l) {
            let line = line.trim();
            if line.starts_with('[') {
                section = line.to_owned();
                continue;
            }
            let Some((mime, ids)) = line.split_once('=') else { continue };
            let ids: Vec<String> = ids.split(';').filter(|s| !s.is_empty()).map(str::to_owned).collect();
            let map = match section.as_str() {
                "[Default Applications]" => &mut db.defaults,
                "[Added Associations]" => &mut db.added,
                "[Removed Associations]" => &mut db.removed,
                _ => continue,
            };
            let v = map.entry(mime.trim().to_owned()).or_default();
            for id in ids {
                if !v.contains(&id) {
                    v.push(id);
                }
            }
        }
    }
    db
}

fn scan_apps(dir: &Path, prefix: &str, out: &mut HashMap<String, AppInfo>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let n = e.file_name().to_string_lossy().into_owned();
        if p.is_dir() {
            scan_apps(&p, &format!("{prefix}{n}-"), out);
        } else if n.ends_with(".desktop") {
            let id = format!("{prefix}{n}");
            if out.contains_key(&id) {
                continue; // an earlier (higher priority) dir already has it
            }
            if let Some(mut a) = read_desktop(&p) {
                a.id = id.clone();
                out.insert(id, a);
            }
        }
    }
}

/// Apps that can open these files, default first. Like GNOME, an app must
/// handle every selected file's type.
pub fn apps_for(paths: &[PathBuf]) -> Vec<AppInfo> {
    let db = apps();
    let mut result: Option<Vec<String>> = None;
    for p in paths {
        let mime = mime_of(p, p.is_dir());
        let chain = mime_chain(&mime);
        let mut ids: Vec<String> = Vec::new();
        let push = |ids: &mut Vec<String>, id: &String| {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        };
        for m in &chain {
            if let Some(d) = db.defaults.get(m) {
                d.iter().for_each(|id| push(&mut ids, id));
            }
            if let Some(d) = db.added.get(m) {
                d.iter().for_each(|id| push(&mut ids, id));
            }
            let mut found: Vec<&AppInfo> = db
                .apps
                .values()
                .filter(|a| !a.hidden && a.mimes.iter().any(|x| x == m))
                .collect();
            found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            found.iter().for_each(|a| push(&mut ids, &a.id));
        }
        ids.retain(|id| {
            db.apps.contains_key(id)
                && !chain.iter().any(|m| db.removed.get(m).is_some_and(|r| r.contains(id)))
        });
        result = Some(match result {
            None => ids,
            Some(prev) => prev.into_iter().filter(|id| ids.contains(id)).collect(),
        });
    }
    result
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| db.apps.get(&id).cloned())
        .collect()
}

/// Open files with a specific app, through GLib so field codes, D-Bus
/// activation and Flatpak apps all work as they do in GNOME Files.
pub fn launch(app: &AppInfo, paths: &[PathBuf]) -> Result<(), String> {
    Command::new("gio")
        .arg("launch")
        .arg(&app.file)
        .args(paths)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| trf!("Couldn't start {}: {e}", app.name))
}

/// Select the files in GNOME Files. Asks Nautilus itself rather than the
/// FileManager1 service, which may be CircleBack when it is the default.
pub fn show_in_file_manager(paths: &[PathBuf]) -> Result<(), String> {
    if has_cmd("nautilus") {
        if let Some(p) = paths.first() {
            return Command::new("nautilus")
                .arg("--select")
                .arg(p)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map(|_| ())
                .map_err(|e| e.to_string());
        }
    }
    let uris: Vec<String> = paths.iter().map(|p| format!("'{}'", file_uri(p).replace('\'', "%27"))).collect();
    Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.FileManager1",
            "--object-path",
            "/org/freedesktop/FileManager1",
            "--method",
            "org.freedesktop.FileManager1.ShowItems",
        ])
        .arg(format!("[{}]", uris.join(",")))
        .arg("")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Set an image as the GNOME desktop background (light and dark).
pub fn set_wallpaper(p: &Path) -> Result<(), String> {
    let uri = file_uri(p);
    for key in ["picture-uri", "picture-uri-dark"] {
        let ok = Command::new("gsettings")
            .args(["set", "org.gnome.desktop.background", key, &uri])
            .status()
            .map_err(|e| e.to_string())?
            .success();
        if !ok && key == "picture-uri" {
            return Err(tr!("gsettings refused the wallpaper").into());
        }
    }
    Ok(())
}

pub fn is_image(p: &Path) -> bool {
    mime_of(p, false).starts_with("image/")
}

// ----------------------------------------------------------------------
// GNOME file clipboard

pub fn file_uri(p: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::from("file://");
    for &b in p.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~!$&()*+,;=:@".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = uri.trim().strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let b = rest.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            if let Some(n) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|t| u8::from_str_radix(t, 16).ok()) {
                out.push(n);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

fn has_cmd(cmd: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
        .unwrap_or(false)
}

/// Put files on the clipboard the way GNOME Files does
/// (x-special/gnome-copied-files), so they paste in Files and other apps.
pub fn clip_write(paths: &[PathBuf], cut: bool) -> Result<(), String> {
    let mut payload = String::from(if cut { "cut" } else { "copy" });
    for p in paths {
        payload.push('\n');
        payload.push_str(&file_uri(p));
    }
    let mime = "x-special/gnome-copied-files";
    let mut cmd = if wayland() && has_cmd("wl-copy") {
        let mut c = Command::new("wl-copy");
        c.args(["--type", mime]);
        c
    } else if has_cmd("xclip") {
        let mut c = Command::new("xclip");
        c.args(["-selection", "clipboard", "-t", mime, "-i"]);
        c
    } else {
        // No helper installed: the app's own clipboard still works inside
        // CircleBack (the RPM pulls in wl-clipboard to share with Files).
        return Ok(());
    };
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(payload.as_bytes())
        .map_err(|e| e.to_string())?;
    // wl-copy / xclip fork into the background to serve the selection.
    let _ = child.wait();
    *CLIP_CACHE.lock().unwrap() = None;
    Ok(())
}

static CLIP_CACHE: Mutex<Option<(Instant, Option<(Vec<PathBuf>, bool)>)>> = Mutex::new(None);

/// Files on the clipboard (copied in GNOME Files or here). Cached briefly:
/// menus ask every frame, and each read starts a helper process.
pub fn clip_read() -> Option<(Vec<PathBuf>, bool)> {
    let mut g = CLIP_CACHE.lock().unwrap();
    if let Some((at, v)) = g.as_ref() {
        if at.elapsed() < Duration::from_millis(1500) {
            return v.clone();
        }
    }
    let v = clip_read_now();
    *g = Some((Instant::now(), v.clone()));
    v
}

fn clip_read_now() -> Option<(Vec<PathBuf>, bool)> {
    let (list, get): (Vec<&str>, Box<dyn Fn(&str) -> Vec<String>>) = if wayland() && has_cmd("wl-paste") {
        (
            vec!["wl-paste", "--list-types"],
            Box::new(|t: &str| vec!["wl-paste".into(), "--no-newline".into(), "--type".into(), t.into()]),
        )
    } else if has_cmd("xclip") {
        (
            vec!["xclip", "-selection", "clipboard", "-t", "TARGETS", "-o"],
            Box::new(|t: &str| {
                vec!["xclip".into(), "-selection".into(), "clipboard".into(), "-t".into(), t.into(), "-o".into()]
            }),
        )
    } else {
        return None;
    };
    let run = |args: &[String]| -> Option<String> {
        let out = Command::new(&args[0])
            .args(&args[1..])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let types = run(&list.iter().map(|s| s.to_string()).collect::<Vec<_>>())?;
    let has = |t: &str| types.lines().any(|l| l.trim() == t);
    let (text, cut) = if has("x-special/gnome-copied-files") {
        let t = run(&get("x-special/gnome-copied-files"))?;
        let mut lines = t.lines();
        let cut = lines.next().map(str::trim) == Some("cut");
        (lines.collect::<Vec<_>>().join("\n"), cut)
    } else if has("text/uri-list") {
        (run(&get("text/uri-list"))?, false)
    } else {
        return None;
    };
    let paths: Vec<PathBuf> = text
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(uri_to_path)
        .collect();
    (!paths.is_empty()).then_some((paths, cut))
}

pub fn clip_clear() {
    if wayland() && has_cmd("wl-copy") {
        let _ = Command::new("wl-copy").arg("--clear").status();
    }
    *CLIP_CACHE.lock().unwrap() = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_roundtrip() {
        let p = PathBuf::from("/home/tom/My Files/ünï%.txt");
        assert_eq!(uri_to_path(&file_uri(&p)).unwrap(), p);
    }

    #[test]
    fn the_deepest_mount_holds_a_path() {
        let info = "22 1 0:35 /root / rw shared:1 - btrfs /dev/mapper/luks-1 rw\n\
                    40 22 0:35 /home /home rw shared:2 - btrfs /dev/mapper/luks-1 rw\n\
                    90 22 8:17 / /run/media/tom/My\\040Disk rw - exfat /dev/sdb1 rw\n";
        let at = |p: &str| mount_source(info, Path::new(p));
        assert_eq!(at("/run/media/tom/My Disk/a").as_deref(), Some("/dev/sdb1"));
        assert_eq!(at("/run/media/tom/My Disk").as_deref(), Some("/dev/sdb1"));
        assert_eq!(at("/usr").as_deref(), Some("/dev/mapper/luks-1"));
        assert_eq!(mount_source("", Path::new("/")), None);
    }

    #[test]
    fn mountinfo_unescape() {
        assert_eq!(unescape_mount("/run/media/tom/My\\040Disk"), "/run/media/tom/My Disk");
    }
}

#[cfg(test)]
mod system_tests {
    use super::*;

    #[test]
    fn theme_icons_render() {
        // A minimal theme in XDG_DATA_HOME, so this passes on systems whose
        // icon theme has no full-color icons (e.g. Ubuntu's Adwaita).
        let dir = std::env::temp_dir().join(format!("circleback-icons-{}", std::process::id()));
        let places = dir.join("icons/hicolor/scalable/places");
        let mimes = dir.join("icons/hicolor/scalable/mimetypes");
        fs::create_dir_all(&places).unwrap();
        fs::create_dir_all(&mimes).unwrap();
        let svg = include_bytes!("../assets/icon/circleback.svg");
        fs::write(places.join("folder.svg"), svg).unwrap();
        fs::write(mimes.join("image-x-generic.svg"), svg).unwrap();
        // SAFETY: set before any thread reads the environment in this test.
        unsafe { std::env::set_var("XDG_DATA_HOME", &dir) };

        let img = icon(Path::new("/tmp"), true, true).expect("folder icon");
        assert_eq!(img.width, ICON_PX as usize);
        assert!(img.rgba.chunks(4).any(|p| p[3] > 0));
        assert!(icon(Path::new("x.png"), false, true).is_some());
        assert_eq!(mime_of(Path::new("a.tar.gz"), false), "application/x-compressed-tar");
        assert!(mime_chain("text/x-csrc").contains(&"text/plain".to_owned()));
        println!("mounts: {:?}", mounts());
        println!("apps for txt: {:?}", apps_for(&[PathBuf::from("/etc/hostname.txt")]).iter().map(|a| &a.name).collect::<Vec<_>>());
    }
}

// ----------------------------------------------------------------------
// Default file manager

pub const DESKTOP_ID: &str = "io.github.nannolo45.CircleBack.desktop";
const FM1: &str = "org.freedesktop.FileManager1";

fn user_desktop_file() -> PathBuf {
    data_home().join("applications").join(DESKTOP_ID)
}

/// The hidden "Extract with CircleBack" entry: the default app for archives
/// while CircleBack is the default file manager, as GNOME Files is.
pub const EXTRACT_DESKTOP_ID: &str = "io.github.nannolo45.CircleBack.Extract.desktop";
const EXTRACT_DESKTOP: &str = include_str!("../packaging/linux/io.github.nannolo45.CircleBack.Extract.desktop");

fn archive_mimes() -> Vec<&'static str> {
    EXTRACT_DESKTOP
        .lines()
        .find_map(|l| l.strip_prefix("MimeType="))
        .unwrap_or_default()
        .split(';')
        .filter(|m| !m.is_empty())
        .collect()
}

/// True when opening this archive should extract it (CircleBack's Extract
/// entry is its default app).
pub fn extracts_by_default(path: &Path) -> bool {
    apps_for(&[path.to_path_buf()])
        .first()
        .is_some_and(|a| a.id == EXTRACT_DESKTOP_ID)
}

/// Make CircleBack's Extract entry the default for archives.
fn set_archive_defaults() -> Result<(), String> {
    set_defaults_for(&archive_mimes())
}

fn set_defaults_for(mimes: &[&str]) -> Result<(), String> {
    let ok = Command::new("xdg-mime")
        .arg("default")
        .arg(EXTRACT_DESKTOP_ID)
        .args(mimes)
        .status()
        .map_err(|e| format!("xdg-mime: {e}"))?
        .success();
    if ok { Ok(()) } else { Err("xdg-mime could not set the default for archives".into()) }
}

/// Users who made CircleBack the default file manager before it could
/// extract get archives too, once per kind of archive: the marker lists the
/// types already taken (empty: those before RAR), so a later choice of
/// theirs is kept and new types (RAR) are still added.
pub fn adopt_archives_once() {
    let marker = data_home().join("io.github.nannolo45.circleback/archives-adopted");
    if !is_default() {
        return;
    }
    let all = archive_mimes();
    let new: Vec<&str> = match fs::read_to_string(&marker) {
        Ok(done) if done.trim().is_empty() => all.iter().copied().filter(|m| m.contains("rar")).collect(),
        Ok(done) => all.iter().copied().filter(|m| !done.lines().any(|l| l == *m)).collect(),
        Err(_) => all.clone(),
    };
    if new.is_empty() {
        return;
    }
    let Ok(exe) = exe() else { return };
    if ensure_desktop_file(&exe).is_ok() && set_defaults_for(&new).is_ok() {
        let _ = fs::create_dir_all(marker.parent().unwrap());
        let _ = fs::write(&marker, all.join("\n") + "\n");
        reload_apps();
    }
}

fn fm1_service_file() -> PathBuf {
    data_home().join(format!("dbus-1/services/{FM1}.service"))
}

fn fm1_service_text(exe: &Path) -> String {
    format!("[D-BUS Service]\nName={FM1}\nExec=\"{}\" --file-manager-service\n", exe.display())
}

fn exe() -> Result<PathBuf, String> {
    std::env::current_exe().map(undeleted).map_err(|e| e.to_string())
}

/// After an update replaces the binary, a process that is still running
/// (the resident service) sees its own path as "/usr/bin/circleback
/// (deleted)". The new binary is at the path without that suffix.
fn undeleted(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(s) => PathBuf::from(s),
        None => p,
    }
}

/// The desktop entry GNOME needs to know CircleBack can open folders. The
/// RPM installs one system-wide; a tarball or bare binary gets one in
/// ~/.local, pointing at wherever this copy lives.
fn ensure_desktop_file(exe: &Path) -> Result<(), String> {
    let installed = |id: &str| {
        data_dirs()
            .into_iter()
            .skip(1)
            .any(|d| d.join("applications").join(id).is_file())
    };
    let user = user_desktop_file();
    let user_extract = user.with_file_name(EXTRACT_DESKTOP_ID);
    let write_main = !installed(DESKTOP_ID) || user.exists();
    let write_extract = !installed(EXTRACT_DESKTOP_ID) || user_extract.exists();
    if !write_main && !write_extract {
        return Ok(());
    }
    let exec = format!("Exec=\"{}\"", exe.display());
    fs::create_dir_all(user.parent().unwrap()).map_err(|e| e.to_string())?;
    if write_main {
        let icon_dir = data_home().join("icons/hicolor/scalable/apps");
        fs::create_dir_all(&icon_dir).map_err(|e| e.to_string())?;
        let _ = fs::write(
            icon_dir.join("io.github.nannolo45.CircleBack.svg"),
            include_bytes!("../assets/icon/circleback.svg"),
        );
        let text = include_str!("../packaging/linux/io.github.nannolo45.CircleBack.desktop")
            .replace("Exec=circleback", &exec);
        fs::write(&user, text).map_err(|e| e.to_string())?;
    }
    if write_extract {
        fs::write(&user_extract, EXTRACT_DESKTOP.replace("Exec=circleback", &exec)).map_err(|e| e.to_string())?;
    }
    let _ = Command::new("update-desktop-database")
        .arg(user.parent().unwrap())
        .stderr(Stdio::null())
        .status();
    Ok(())
}

fn reload_dbus() {
    let _ = Command::new("gdbus")
        .args([
            "call", "--session", "--dest", "org.freedesktop.DBus", "--object-path",
            "/org/freedesktop/DBus", "--method", "org.freedesktop.DBus.ReloadConfig",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn is_default() -> bool {
    Command::new("xdg-mime")
        .args(["query", "default", "inode/directory"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == DESKTOP_ID)
        .unwrap_or(false)
}

pub fn is_registered() -> bool {
    fm1_service_file().is_file()
}

pub fn enable() -> Result<(), String> {
    enable_for(&exe()?.display().to_string())
}

/// Folders opened anywhere (Activities, other apps, xdg-open) open in
/// CircleBack, and so do "Show in folder" requests from browsers and other
/// apps (the org.freedesktop.FileManager1 D-Bus service). Only the user's
/// own config is touched.
pub fn enable_for(exe: &str) -> Result<(), String> {
    let exe = PathBuf::from(exe);
    ensure_desktop_file(&exe)?;
    let ok = Command::new("xdg-mime")
        .args(["default", DESKTOP_ID, "inode/directory"])
        .status()
        .map_err(|e| format!("xdg-mime: {e}"))?
        .success();
    if !ok {
        return Err("xdg-mime could not set the default".into());
    }
    set_archive_defaults()?;
    reload_apps();
    let svc = fm1_service_file();
    fs::create_dir_all(svc.parent().unwrap()).map_err(|e| e.to_string())?;
    fs::write(&svc, fm1_service_text(&exe)).map_err(|e| e.to_string())?;
    reload_dbus();
    enable_resident(&exe)?;
    Ok(())
}

/// Give folders back to GNOME Files (or whatever the system default is).
pub fn disable() -> Result<(), String> {
    let list = config_home().join("mimeapps.list");
    if let Ok(text) = fs::read_to_string(&list) {
        let out: Vec<String> = text
            .lines()
            .filter_map(|l| {
                let Some((mime, rest)) = l.split_once('=').filter(|(m, _)| {
                    *m == "inode/directory" || archive_mimes().contains(m)
                }) else {
                    return Some(l.to_owned());
                };
                let ids: Vec<&str> = rest
                    .split(';')
                    .filter(|i| !i.is_empty() && *i != DESKTOP_ID && *i != EXTRACT_DESKTOP_ID)
                    .collect();
                (!ids.is_empty()).then(|| format!("{mime}={};", ids.join(";")))
            })
            .collect();
        fs::write(&list, out.join("\n") + "\n").map_err(|e| e.to_string())?;
    }
    reload_apps();
    let _ = fs::remove_file(fm1_service_file());
    let _ = fs::remove_file(autostart_file());
    stop_resident();
    reload_dbus();
    Ok(())
}

/// `circleback --file-manager-service`: started by D-Bus when an app asks
/// the file manager to show a folder or file. Each request opens a CircleBack
/// window; the service exits after a minute without requests.
/// With `resident` (started at login while CircleBack is the default) it
/// stays up for the whole session, so it holds the name before GNOME Files
/// can, and takes it over from Files when Files lets go.
pub fn serve_file_manager1(resident: bool) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
    fn open(target: &str, startup_id: &str) {
        let Some(path) = uri_to_path(target).or_else(|| target.starts_with('/').then(|| PathBuf::from(target))) else {
            return;
        };
        let Ok(me) = exe() else { return };
        let mut c = Command::new(me);
        c.arg(path);
        if !startup_id.is_empty() {
            // Lets GNOME give the new window focus (Wayland and X11).
            c.env("XDG_ACTIVATION_TOKEN", startup_id).env("DESKTOP_STARTUP_ID", startup_id);
        }
        if let Ok(mut child) = c.spawn() {
            // Reap it when the window closes, so no zombie is left behind.
            std::thread::spawn(move || child.wait());
        }
        LAST.store(now(), Ordering::Relaxed);
    }

    struct Fm;
    #[zbus::interface(name = "org.freedesktop.FileManager1")]
    impl Fm {
        fn show_folders(&self, uris: Vec<String>, startup_id: String) {
            uris.iter().for_each(|u| open(u, &startup_id));
        }
        fn show_items(&self, uris: Vec<String>, startup_id: String) {
            // One window per folder, with the (first) item selected.
            let mut seen = std::collections::HashSet::new();
            for u in &uris {
                let parent = uri_to_path(u).and_then(|p| p.parent().map(Path::to_path_buf));
                if seen.insert(parent) {
                    open(u, &startup_id);
                }
            }
        }
        fn show_item_properties(&self, uris: Vec<String>, startup_id: String) {
            self.show_items(uris, startup_id);
        }
    }

    LAST.store(now(), Ordering::Relaxed);
    let conn = zbus::blocking::connection::Builder::session()
        .and_then(|b| b.serve_at("/org/freedesktop/FileManager1", Fm))
        .and_then(|b| b.build());
    let Ok(conn) = conn else { return };
    // Ask to replace the current owner (GNOME Files, if it allows it);
    // otherwise wait in the queue and get the name when Files exits.
    use zbus::fdo::RequestNameFlags;
    if conn.request_name_with_flags(FM1, RequestNameFlags::ReplaceExisting.into()).is_err() {
        return;
    }
    while resident || now().saturating_sub(LAST.load(Ordering::Relaxed)) < 60 {
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn autostart_file() -> PathBuf {
    config_home().join("autostart/io.github.nannolo45.CircleBack-FileManager1.desktop")
}

/// The login entry for the resident service. No X-GNOME-Autostart-Phase:
/// systemd's autostart generator, which starts login apps on GNOME today,
/// skips entries that have one (0.15.4 to 0.17.9 set it, so the service
/// never started at login and GNOME Files kept the "show in folder" name).
fn autostart_text(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=CircleBack folder service\n\
         Comment=Opens CircleBack when apps ask to show a file in its folder\n\
         Exec=\"{}\" --file-manager-service --resident\nNoDisplay=true\n\
         X-GNOME-Autostart-enabled=true\n",
        exe.display()
    )
}

/// Start the resident "show in folder" service now and at every login.
fn enable_resident(exe: &Path) -> Result<(), String> {
    let f = autostart_file();
    fs::create_dir_all(f.parent().unwrap()).map_err(|e| e.to_string())?;
    fs::write(&f, autostart_text(exe)).map_err(|e| e.to_string())?;
    stop_resident();
    start_resident(exe);
    Ok(())
}

fn start_resident(exe: &Path) {
    if let Ok(mut c) = Command::new(exe)
        .args(["--file-manager-service", "--resident"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || c.wait());
    }
}

/// The resident services of this user that run the current binary. One
/// still running a binary an update replaced is stopped (it can't open
/// windows of the new version reliably), so it counts as not running.
fn resident_running() -> bool {
    let me = unsafe { libc::getuid() };
    let mut found = false;
    let Ok(dir) = fs::read_dir("/proc") else { return false };
    for e in dir.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        let Ok(cmd) = fs::read(e.path().join("cmdline")) else { continue };
        let args: Vec<&[u8]> = cmd.split(|b| *b == 0).collect();
        if !args.iter().any(|a| *a == b"--file-manager-service") || !args.iter().any(|a| *a == b"--resident") {
            continue;
        }
        use std::os::unix::fs::MetadataExt;
        if fs::metadata(e.path()).map(|m| m.uid()).ok() != Some(me) {
            continue;
        }
        let stale = fs::read_link(e.path().join("exe"))
            .map(|p| p.to_string_lossy().ends_with(" (deleted)"))
            .unwrap_or(false);
        if stale {
            unsafe { libc::kill(pid, libc::SIGTERM) };
        } else {
            found = true;
        }
    }
    found
}

/// Run in the background at every start of the CircleBack window while it
/// is the default file manager: brings the login entry up to date and
/// starts the resident service when it isn't running, so "Show in folder"
/// in Firefox and other apps reaches CircleBack and not GNOME Files.
pub fn keep_file_manager_service() {
    if !is_registered() || !is_default() {
        return;
    }
    let Ok(exe) = exe() else { return };
    let f = autostart_file();
    let want = autostart_text(&exe);
    if fs::read_to_string(&f).ok().as_deref() != Some(want.as_str()) {
        let _ = fs::create_dir_all(f.parent().unwrap());
        let _ = fs::write(&f, want);
    }
    // The D-Bus activation file too, in case this copy moved.
    let svc = fm1_service_text(&exe);
    if fs::read_to_string(fm1_service_file()).ok().as_deref() != Some(svc.as_str()) {
        let _ = fs::write(fm1_service_file(), svc);
        reload_dbus();
    }
    if !resident_running() {
        start_resident(&exe);
    }
}

fn stop_resident() {
    let _ = Command::new("pkill")
        .args(["-f", "--", "--file-manager-service --resident"])
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod default_fm_tests {
    /// Needs a session bus and a throwaway HOME:
    /// HOME=$(mktemp -d) dbus-run-session -- cargo test -- --ignored default_fm
    #[test]
    #[ignore]
    fn default_fm_roundtrip() {
        let exe = std::env::var("CB_EXE").unwrap_or_else(|_| "/usr/bin/circleback".into());
        super::enable_for(&exe).unwrap();
        assert!(super::is_default());
        assert!(super::is_registered());
        let zip = std::path::Path::new("/tmp/some.zip");
        assert!(super::extracts_by_default(zip));
        if std::env::var_os("CB_KEEP").is_none() {
            super::disable().unwrap();
            assert!(!super::is_default());
            super::reload_apps();
            assert!(!super::extracts_by_default(zip));
            assert!(!super::is_registered());
        }
    }
}

/// The readable name of a MIME type ("PDF document"), from shared-mime-info.
pub fn mime_comment(mime: &str) -> Option<String> {
    let mime = mime_chain(mime).into_iter().next().unwrap_or_else(|| mime.to_owned());
    for d in data_dirs() {
        let Ok(xml) = fs::read_to_string(d.join("mime").join(format!("{mime}.xml"))) else {
            continue;
        };
        // The untranslated comment is the one without xml:lang.
        let start = xml.find("<comment>")? + "<comment>".len();
        let end = start + xml[start..].find("</comment>")?;
        let text = xml[start..end]
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&apos;", "'")
            .replace("&quot;", "\"");
        let mut c = text.chars();
        return c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str());
    }
    None
}
