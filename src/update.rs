//! Updates from the GitHub Releases page of nannolo45/circleback.
//!
//! The check reads the latest release (drafts and pre-releases don't count)
//! and compares its tag with this build's version. On Windows the update is
//! the release's "CircleBack-Setup-<version>.exe": it runs with /S, which
//! closes CircleBack, replaces it in place and starts it again (see
//! packaging/windows/circleback.nsi). With background updates on, the Setup
//! is downloaded quietly and runs when CircleBack is closed instead. On
//! Fedora the update is the release's .rpm, installed with `pkexec dnf`.
//!
//! Downloads go through the system's curl (Windows 10 and later ship
//! curl.exe), which follows the system's certificates and proxy. The file is
//! checked against the SHA-256 digest GitHub lists for it.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{Receiver, Sender, unbounded};
use serde::Deserialize;

pub const RELEASES_URL: &str = "https://github.com/nannolo45/circleback/releases";
const LATEST_API: &str = "https://api.github.com/repos/nannolo45/circleback/releases/latest";
/// Automatic checks happen at most this often.
const CHECK_EVERY: Duration = Duration::from_secs(20 * 3600);

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    tag: String,
    pub page: String,
    /// What's new, newest version first: from CHANGELOG.md at the release's
    /// tag (every version since this one), else the release's own text.
    pub notes: Vec<Notes>,
    /// The installer for this system; `None` when the release has none
    /// (then only the release page is offered).
    pub asset: Option<Asset>,
}

/// One version's list of changes, in plain words.
#[derive(Clone, Debug, PartialEq)]
pub struct Notes {
    pub version: String,
    pub items: Vec<String>,
}

/// The changelog built into this copy, for "What's new" after an update.
pub const CHANGELOG: &str = include_str!("../CHANGELOG.md");

#[derive(Clone, Debug)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// Hex SHA-256 from GitHub, when it lists one.
    pub sha256: Option<String>,
}

#[derive(Clone, Debug)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading { rel: Release, got: u64, then_install: bool },
    /// Downloaded and checked; installs now or (background updates) when
    /// CircleBack closes.
    Ready { rel: Release, file: PathBuf },
    /// The installer is running.
    Installing(Release),
    /// Linux: the new version is installed; CircleBack restarts into it.
    Installed(Release),
    Failed(String),
}

enum Msg {
    Checked(Result<Option<Release>, String>, bool),
    Progress(u64),
    Downloaded(Result<PathBuf, String>),
    Installed(Result<(), String>),
}

pub struct Updater {
    pub state: State,
    /// Check when CircleBack starts (at most once in 20 hours).
    pub auto_check: bool,
    /// Download updates in the background and install them on close.
    pub background: bool,
    /// Unix time of the last finished check.
    pub last_check: i64,
    /// The release hidden with "Later" until the next start.
    dismissed: Option<String>,
    /// Show the "new version" window (set when an automatic check finds
    /// one, or when a background download is ready).
    pub prompt: bool,
    /// Start the new version when this window has closed.
    restart_on_exit: bool,
    /// The last check was automatic (it may open the window).
    auto: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    cancel: Arc<AtomicBool>,
    ctx: Option<egui::Context>,
}

impl Updater {
    pub fn new(auto_check: bool, background: bool, last_check: i64) -> Self {
        let (tx, rx) = unbounded();
        cleanup_old_downloads();
        Self {
            state: State::Idle,
            auto_check,
            background,
            last_check,
            dismissed: None,
            prompt: false,
            restart_on_exit: false,
            auto: false,
            tx,
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
            ctx: None,
        }
    }

    /// For screenshots: CIRCLEBACK_FAKE_UPDATE=<version> shows the update
    /// window for that version with the built-in notes, without asking GitHub.
    fn fake(&mut self) -> bool {
        // "<version>:installed" shows the state after dnf (Restart button).
        let Ok(v) = std::env::var("CIRCLEBACK_FAKE_UPDATE") else { return false };
        let (v, installed) = match v.strip_suffix(":installed") {
            Some(v) => (v.to_owned(), true),
            None => (v, false),
        };
        let notes = changelog_between(CHANGELOG, "0.17.26", env!("CARGO_PKG_VERSION"));
        let rel = Release {
            tag: format!("v{v}"),
            page: RELEASES_URL.to_owned(),
            notes,
            asset: Some(Asset { name: String::new(), url: String::new(), size: 0, sha256: None }),
            version: v,
        };
        if installed {
            self.state = State::Installed(rel);
        } else {
            self.state = State::Available(rel);
            self.prompt = true;
        }
        true
    }

    /// Called every frame: starts the automatic check and takes in results.
    pub fn poll(&mut self, ctx: &egui::Context) {
        if self.ctx.is_none() {
            self.ctx = Some(ctx.clone());
            if self.fake() {
            } else if self.auto_check && now() - self.last_check >= CHECK_EVERY.as_secs() as i64 {
                self.check(false);
            }
        }
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Checked(r, manual) => {
                    self.last_check = now();
                    self.auto = !manual;
                    match r {
                        Ok(Some(rel)) => {
                            if self.background && rel.asset.is_some() && cfg!(windows) {
                                // The window opens once the download is ready.
                                self.download(rel, false);
                            } else {
                                self.prompt = !manual;
                                self.state = State::Available(rel);
                            }
                        }
                        Ok(None) => self.state = State::UpToDate,
                        // Automatic checks fail quietly (offline, no release yet).
                        Err(e) if manual => self.state = State::Failed(e),
                        Err(_) => self.state = State::Idle,
                    }
                }
                Msg::Progress(n) => {
                    if let State::Downloading { got, .. } = &mut self.state {
                        *got = n;
                    }
                }
                Msg::Downloaded(r) => {
                    // "Update now" may have been pressed while it downloaded.
                    let State::Downloading { rel, then_install, .. } = &self.state else { continue };
                    let (rel, then_install) = (rel.clone(), *then_install);
                    match r {
                        Ok(file) => {
                            self.state = State::Ready { rel, file };
                            if then_install {
                                self.install_now();
                            } else if self.auto {
                                self.prompt = true;
                            }
                        }
                        Err(e) => self.state = State::Failed(e),
                    }
                }
                Msg::Installed(r) => {
                    let State::Installing(rel) = &self.state else { continue };
                    let rel = rel.clone();
                    self.state = match r {
                        // Windows: Setup closes this window and starts the new one.
                        Ok(()) if cfg!(windows) => State::Installing(rel),
                        Ok(()) => State::Installed(rel),
                        Err(e) => State::Failed(e),
                    };
                }
            }
        }
        if matches!(self.state, State::Checking | State::Downloading { .. } | State::Installing(_)) {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    pub fn busy(&self) -> bool {
        matches!(self.state, State::Checking | State::Downloading { .. } | State::Installing(_))
    }

    /// Looks for a newer release in the background.
    pub fn check(&mut self, manual: bool) {
        if self.busy() {
            return;
        }
        self.state = State::Checking;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let r = latest().map(|rel| {
                rel.filter(|r| is_newer(&r.version, env!("CARGO_PKG_VERSION"))).map(|mut r| {
                    if let Some(n) = fetch_changelog(&r.tag, &r.version) {
                        r.notes = n;
                    }
                    r
                })
            });
            let _ = tx.send(Msg::Checked(r, manual));
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    /// "Update now": downloads the installer (if not yet there) and runs it.
    pub fn update_now(&mut self) {
        match self.state.clone() {
            State::Available(rel) => {
                if rel.asset.is_some() {
                    self.download(rel, true);
                } else {
                    let _ = open::that_detached(&rel.page);
                }
            }
            State::Ready { .. } => self.install_now(),
            State::Downloading { rel, got, .. } => {
                self.state = State::Downloading { rel, got, then_install: true };
            }
            // Linux, after dnf: close (so tabs and settings are saved), then
            // on_exit starts the new version.
            State::Installed(_) => self.restart_on_exit = true,
            _ => {}
        }
    }

    /// The window should close now to restart into the new version.
    pub fn wants_restart(&self) -> bool {
        self.restart_on_exit
    }

    /// Hides the offer in the status bar until CircleBack starts again.
    pub fn dismiss(&mut self) {
        if let Some(r) = self.release() {
            self.dismissed = Some(r.version.clone());
        }
    }

    pub fn release(&self) -> Option<&Release> {
        match &self.state {
            State::Available(r)
            | State::Downloading { rel: r, .. }
            | State::Ready { rel: r, .. }
            | State::Installing(r)
            | State::Installed(r) => Some(r),
            _ => None,
        }
    }

    /// What the status bar shows, if anything: (text, clickable).
    pub fn badge(&self) -> Option<(String, bool)> {
        let r = self.release()?;
        if self.dismissed.as_deref() == Some(&r.version) && !matches!(self.state, State::Installing(_) | State::Installed(_)) {
            return None;
        }
        Some(match &self.state {
            State::Available(_) => (format!("Update to {}", r.version), true),
            State::Downloading { got, then_install, .. } => {
                let pct = r.asset.as_ref().filter(|a| a.size > 0).map(|a| got * 100 / a.size).unwrap_or(0);
                if *then_install {
                    (format!("Downloading CircleBack {} · {pct}%", r.version), false)
                } else {
                    (format!("Update to {}", r.version), true)
                }
            }
            State::Ready { .. } => (format!("Restart to update to {}", r.version), true),
            State::Installing(_) => (format!("Installing CircleBack {}…", r.version), false),
            State::Installed(_) => (format!("Restart into CircleBack {}", r.version), true),
            _ => return None,
        })
    }

    fn download(&mut self, rel: Release, then_install: bool) {
        let Some(asset) = rel.asset.clone() else { return };
        self.state = State::Downloading { rel, got: 0, then_install };
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let ctx2 = ctx.clone();
            let r = fetch_asset(&asset, &cancel, move |n| {
                let _ = tx2.send(Msg::Progress(n));
                if let Some(c) = &ctx2 {
                    c.request_repaint();
                }
            });
            let _ = tx.send(Msg::Downloaded(r));
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    /// Runs the downloaded installer. On Windows it closes and restarts
    /// CircleBack itself; on Linux CircleBack offers a restart afterwards.
    pub fn install_now(&mut self) {
        let State::Ready { rel, file } = self.state.clone() else {
            if let State::Installed(_) = self.state {
                self.restart_on_exit = true;
            }
            return;
        };
        self.state = State::Installing(rel);
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let r = run_installer(&file, false);
            let _ = tx.send(Msg::Installed(r));
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    /// CircleBack is closing: a downloaded Windows update installs now,
    /// quietly, without starting CircleBack again.
    pub fn on_exit(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if self.restart_on_exit {
            restart();
            return;
        }
        if !cfg!(windows) {
            return;
        }
        if let State::Ready { file, .. } = &self.state {
            let _ = run_installer(file, true);
        }
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Version numbers compared part by part ("0.17.10" > "0.17.9"); a leading
/// "v" and a "-preview"-style suffix are ignored.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    fn parts(v: &str) -> Vec<u64> {
        let v = v.trim().trim_start_matches(['v', 'V']);
        let v = v.split(['-', '+', ' ']).next().unwrap_or("");
        v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
    }
    let (mut a, mut b) = (parts(candidate), parts(current));
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    a > b
}

// ------------------------------------------------------------------ GitHub

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    state: String,
}

/// The latest published release, or `None` when there is none yet.
fn latest() -> Result<Option<Release>, String> {
    let dir = work_dir()?;
    let out = dir.join("latest.json");
    let code = curl_to_file(LATEST_API, &out, true, None)?;
    let body = std::fs::read(&out).unwrap_or_default();
    let _ = std::fs::remove_file(&out);
    match code {
        200 => {}
        404 => return Ok(None),
        403 | 429 => return Err("GitHub is limiting requests right now. Try again in an hour.".into()),
        c => return Err(format!("GitHub answered with error {c}.")),
    }
    let r: ApiRelease = serde_json::from_slice(&body).map_err(|e| format!("Unexpected answer from GitHub: {e}"))?;
    if r.draft || r.prerelease {
        return Ok(None);
    }
    Ok(Some(to_release(r)))
}

fn to_release(r: ApiRelease) -> Release {
    let version = r.tag_name.trim_start_matches(['v', 'V']).to_owned();
    let notes = body_notes(&version, r.body.as_deref().unwrap_or(""));
    let asset = r
        .assets
        .into_iter()
        .filter(|a| a.state.is_empty() || a.state == "uploaded")
        .find(|a| wanted_asset(&a.name))
        .map(|a| Asset {
            sha256: a
                .digest
                .as_deref()
                .and_then(|d| d.strip_prefix("sha256:"))
                .map(|d| d.to_ascii_lowercase()),
            name: a.name,
            url: a.browser_download_url,
            size: a.size,
        });
    Release {
        version,
        tag: r.tag_name,
        notes,
        page: if r.html_url.is_empty() { RELEASES_URL.to_owned() } else { r.html_url },
        asset,
    }
}

/// CHANGELOG.md as it is at the release's tag: the versions after this one.
fn fetch_changelog(tag: &str, version: &str) -> Option<Vec<Notes>> {
    let dir = work_dir().ok()?;
    let out = dir.join("changelog.md");
    let url = format!("https://raw.githubusercontent.com/nannolo45/circleback/{tag}/CHANGELOG.md");
    let code = curl_to_file(&url, &out, false, None).ok();
    let text = std::fs::read_to_string(&out).ok();
    let _ = std::fs::remove_file(&out);
    let notes = changelog_between(&text.filter(|_| code == Some(200))?, env!("CARGO_PKG_VERSION"), version);
    (!notes.is_empty()).then_some(notes)
}

/// The sections of a changelog ("## 1.2.3" headings, "- item" lines) for
/// the versions after `from`, up to and including `to`, newest first.
pub fn changelog_between(text: &str, from: &str, to: &str) -> Vec<Notes> {
    let mut out: Vec<Notes> = Vec::new();
    let mut keep = false;
    for line in text.lines() {
        let t = line.trim();
        if let Some(h) = t.strip_prefix("## ") {
            let v = h.trim().trim_start_matches(['v', 'V']);
            let v = v.split([' ', '(']).next().unwrap_or("").to_owned();
            keep = is_newer(&v, from) && !is_newer(&v, to);
            if keep {
                out.push(Notes { version: v, items: Vec::new() });
            }
        } else if keep {
            if let Some(item) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
                if let Some(n) = out.last_mut() {
                    n.items.push(item.trim().to_owned());
                }
            } else if !t.is_empty() {
                // A wrapped item continues on the next line.
                if let Some(last) = out.last_mut().and_then(|n| n.items.last_mut()) {
                    last.push(' ');
                    last.push_str(t);
                }
            }
        }
    }
    out.retain(|n| !n.items.is_empty());
    out.sort_by(|a, b| {
        if is_newer(&a.version, &b.version) {
            std::cmp::Ordering::Less
        } else if is_newer(&b.version, &a.version) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    out
}

/// The release's own text as a list: its "- " / "* " lines, without the
/// "by @someone in https://…" that GitHub's generated notes add.
fn body_notes(version: &str, body: &str) -> Vec<Notes> {
    let items: Vec<String> = body
        .lines()
        .filter_map(|l| l.trim().strip_prefix("- ").or_else(|| l.trim().strip_prefix("* ")))
        .filter(|l| !l.starts_with("Full Changelog") && !l.starts_with("@"))
        .map(|l| match l.find(" by @") {
            Some(i) => l[..i].trim().to_owned(),
            None => l.trim().to_owned(),
        })
        .filter(|l| !l.is_empty())
        .collect();
    if items.is_empty() { Vec::new() } else { vec![Notes { version: version.to_owned(), items }] }
}

/// The release file that updates this copy of CircleBack.
fn wanted_asset(name: &str) -> bool {
    if cfg!(windows) {
        name.starts_with("CircleBack-Setup-") && name.ends_with(".exe")
    } else if cfg!(target_os = "linux") {
        // Only a copy that the RPM installed updates itself; a copy from the
        // tarball gets the release page.
        installed_by_rpm() && name.ends_with(".x86_64.rpm") && !name.ends_with(".src.rpm")
    } else {
        false
    }
}

#[cfg(target_os = "linux")]
fn installed_by_rpm() -> bool {
    std::env::current_exe().is_ok_and(|p| p == Path::new("/usr/bin/circleback"))
        && Path::new("/usr/bin/dnf").exists()
        && Path::new("/usr/bin/pkexec").exists()
}

#[cfg(not(target_os = "linux"))]
fn installed_by_rpm() -> bool {
    false
}

/// %TEMP%\CircleBack-update (or /tmp/circleback-update-<uid>).
fn work_dir() -> Result<PathBuf, String> {
    #[cfg(unix)]
    let d = std::env::temp_dir().join(format!("circleback-update-{}", unsafe { libc::getuid() }));
    #[cfg(not(unix))]
    let d = std::env::temp_dir().join("CircleBack-update");
    std::fs::create_dir_all(&d).map_err(|e| format!("Could not create {}: {e}", d.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700));
    }
    Ok(d)
}

/// Removes installers of versions that are already installed.
fn cleanup_old_downloads() {
    std::thread::spawn(|| {
        let Ok(d) = work_dir() else { return };
        let Ok(rd) = std::fs::read_dir(&d) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let v = name
                .trim_start_matches("CircleBack-Setup-")
                .trim_start_matches("circleback-")
                .split(|c: char| !(c.is_ascii_digit() || c == '.'))
                .next()
                .unwrap_or("")
                .trim_end_matches('.')
                .to_owned();
            if name.ends_with(".part") || (!v.is_empty() && !is_newer(&v, env!("CARGO_PKG_VERSION"))) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    });
}

fn curl() -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let sys = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let exe = sys.join("System32").join("curl.exe");
        let mut c = Command::new(if exe.exists() { exe } else { PathBuf::from("curl.exe") });
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        c
    }
    #[cfg(not(windows))]
    {
        Command::new("curl")
    }
}

/// Fetches `url` into `out` and returns the HTTP status. `progress` gets the
/// bytes written so far while it runs; `cancel` stops it.
fn curl_to_file(url: &str, out: &Path, api: bool, cancel: Option<&AtomicBool>) -> Result<u16, String> {
    let mut c = curl();
    c.args(["-sS", "-L", "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "20", "--retry", "2"]);
    c.args(["-A", concat!("CircleBack/", env!("CARGO_PKG_VERSION"))]);
    if api {
        c.args(["-H", "Accept: application/vnd.github+json", "-H", "X-GitHub-Api-Version: 2022-11-28", "--max-time", "30"]);
    }
    c.arg("-o").arg(out).args(["-w", "%{http_code}"]).arg(url);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("Could not run curl to reach GitHub: {e}"))?;
    if let Some(cancel) = cancel {
        loop {
            if let Some(_) = child.try_wait().map_err(|e| e.to_string())? {
                break;
            }
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Cancelled".into());
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    let o = child.wait_with_output().map_err(|e| e.to_string())?;
    let code: u16 = String::from_utf8_lossy(&o.stdout).trim().parse().unwrap_or(0);
    if code == 0 {
        let err = String::from_utf8_lossy(&o.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            "Could not reach GitHub.".into()
        } else {
            format!("Could not reach GitHub ({}).", err.trim_start_matches("curl: "))
        });
    }
    Ok(code)
}

/// Downloads the installer into the work folder and checks it.
fn fetch_asset(a: &Asset, cancel: &AtomicBool, progress: impl Fn(u64) + Send + 'static) -> Result<PathBuf, String> {
    let dir = work_dir()?;
    // Names come from GitHub: keep only the file name part.
    let name: String = a
        .name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' })
        .collect();
    let dest = dir.join(&name);
    if dest.exists() && verify(&dest, a).is_ok() {
        progress(a.size);
        return Ok(dest);
    }
    let part = dir.join(format!("{name}.part"));
    let _ = std::fs::remove_file(&part);
    let watch = part.clone();
    let done = Arc::new(AtomicBool::new(false));
    let done2 = done.clone();
    let watcher = std::thread::spawn(move || {
        while !done2.load(Ordering::Relaxed) {
            if let Ok(m) = std::fs::metadata(&watch) {
                progress(m.len());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    let r = curl_to_file(&a.url, &part, false, Some(cancel));
    done.store(true, Ordering::Relaxed);
    let _ = watcher.join();
    let code = r.inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })?;
    if code != 200 {
        let _ = std::fs::remove_file(&part);
        return Err(format!("Download failed: GitHub answered with error {code}."));
    }
    if let Err(e) = verify(&part, a) {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    let _ = std::fs::remove_file(&dest);
    std::fs::rename(&part, &dest).map_err(|e| format!("Could not save the update: {e}"))?;
    Ok(dest)
}

fn verify(file: &Path, a: &Asset) -> Result<(), String> {
    let len = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
    if a.size > 0 && len != a.size {
        return Err(format!("The download is incomplete ({len} of {} bytes). Try again.", a.size));
    }
    if let Some(want) = &a.sha256 {
        let got = sha256_file(file).map_err(|e| format!("Could not read the download: {e}"))?;
        if &got != want {
            return Err("The download doesn't match the checksum GitHub lists for it. Try again.".into());
        }
    }
    Ok(())
}

pub fn sha256_file(p: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

// ------------------------------------------------------------- installing

/// Windows: starts CircleBack Setup /S and returns (Setup closes this
/// CircleBack and starts the new one). `on_close`: CircleBack is closing.
/// Linux: installs the RPM with pkexec dnf and waits for it.
fn run_installer(file: &Path, on_close: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        let _ = on_close;
        Command::new(file)
            .arg("/S")
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not start CircleBack Setup: {e}"))
    }
    #[cfg(not(windows))]
    {
        if on_close {
            return Ok(());
        }
        let o = Command::new("pkexec")
            .args(["dnf", "install", "-y"])
            .arg(file)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("Could not start pkexec: {e}"))?;
        match o.status.code() {
            Some(0) => Ok(()),
            // pkexec: the password prompt was dismissed or refused.
            Some(126) | Some(127) => Err("Update cancelled: administrator approval was not given.".into()),
            _ => {
                let err = String::from_utf8_lossy(&o.stderr);
                let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("dnf failed");
                Err(format!("Could not install the update: {}", last.trim()))
            }
        }
    }
}

/// Starts the (now updated) CircleBack; this one is closing.
fn restart() {
    let Ok(exe) = std::env::current_exe() else { return };
    let _ = Command::new(restart_path(&exe)).stdin(Stdio::null()).spawn();
}

/// On Linux the running file was replaced, so its path reads
/// "/usr/bin/circleback (deleted)": start the path itself again.
fn restart_path(exe: &Path) -> PathBuf {
    let s = exe.to_string_lossy();
    PathBuf::from(s.strip_suffix(" (deleted)").unwrap_or(&s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("0.17.23", "0.17.22"));
        assert!(is_newer("v0.17.10", "0.17.9"));
        assert!(is_newer("0.18", "0.17.99"));
        assert!(is_newer("1.0.0", "0.99.0"));
        assert!(!is_newer("0.17.22", "0.17.22"));
        assert!(!is_newer("v0.17.21", "0.17.22"));
        assert!(!is_newer("0.17.0-preview", "0.17.0"));
    }

    #[test]
    fn release_json() {
        let j = String::from(
            r#"{"tag_name":"v9.1.0","html_url":"https://github.com/nannolo45/circleback/releases/tag/v9.1.0","body":"notes",
            "draft":false,"prerelease":false,"assets":[
              {"name":"circleback.exe","browser_download_url":"https://x/a","size":1,"state":"uploaded"},
              {"name":"CircleBack-Setup-9.1.0.exe","browser_download_url":"https://x/setup","size":42,
                "digest":"sha256:ABCDEF","state":"uploaded"},
              {"name":"circleback-9.1.0-1.x86_64.rpm","browser_download_url":"https://x/rpm","size":7,"state":"uploaded"}]}"#
        );
        let r = to_release(serde_json::from_str(&j).unwrap());
        assert_eq!(r.version, "9.1.0");
        assert_eq!(r.notes, vec![]);
        if cfg!(windows) {
            let a = r.asset.unwrap();
            assert_eq!(a.url, "https://x/setup");
            assert_eq!(a.size, 42);
            assert_eq!(a.sha256.as_deref(), Some("abcdef"));
        }
    }

    #[test]
    fn changelog() {
        let text = "# Changes\n\n## 0.17.30\n- Newest thing\n\n## 0.17.29 (2026-12-21)\n- A window shows what's new\n  when an update is out\n* Second\n\n## 0.17.28\n- Old\n";
        let n = changelog_between(text, "0.17.28", "0.17.30");
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].version, "0.17.30");
        assert_eq!(n[1].items, vec!["A window shows what's new when an update is out".to_owned(), "Second".to_owned()]);
        assert!(changelog_between(text, "0.17.30", "0.17.30").is_empty());
        // The built-in changelog parses and has this version.
        assert!(changelog_between(CHANGELOG, "0.17.0", env!("CARGO_PKG_VERSION")).iter().any(|n| n.version == env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn restart_after_replace() {
        assert_eq!(restart_path(Path::new("/usr/bin/circleback (deleted)")), PathBuf::from("/usr/bin/circleback"));
        assert_eq!(restart_path(Path::new("/usr/bin/circleback")), PathBuf::from("/usr/bin/circleback"));
        let mut u = Updater::new(false, false, 0);
        u.state = State::Installed(Release { version: "9.0.0".into(), tag: "v9.0.0".into(), page: String::new(), notes: vec![], asset: None });
        u.update_now();
        assert!(u.wants_restart());
    }

    #[test]
    fn generated_notes() {
        let b = "## What's Changed\n* 0.17.29: update window by @nannolo45 in https://github.com/x/pull/27\n\n**Full Changelog**: https://x";
        let n = body_notes("0.17.29", b);
        assert_eq!(n[0].items, vec!["0.17.29: update window".to_owned()]);
    }

    #[test]
    fn checksum() {
        let d = std::env::temp_dir().join(format!("cb-sha-{}", std::process::id()));
        std::fs::write(&d, b"abc").unwrap();
        assert_eq!(
            sha256_file(&d).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let a = Asset { name: "x".into(), url: String::new(), size: 3, sha256: Some("00".into()) };
        assert!(verify(&d, &a).is_err());
        let _ = std::fs::remove_file(&d);
    }
}

#[cfg(test)]
mod live {
    /// Reaches GitHub: `cargo test update::live -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn latest_release() {
        println!("{:?}", super::latest());
    }
}
