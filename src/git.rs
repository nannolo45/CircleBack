//! Git status for the icons: a small badge on changed, new and conflicted
//! files, and on folders that contain changes. `git status` runs in the
//! background (once per repository, refreshed every few seconds while shown);
//! without git installed nothing is shown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mark {
    Modified,
    Added,
    Untracked,
    Deleted,
    Conflict,
    /// A folder with changes inside.
    Dirty,
}

impl Mark {
    pub fn label(self) -> &'static str {
        match self {
            Mark::Modified => "modified",
            Mark::Added => "added",
            Mark::Untracked => tr!("new, not in git"),
            Mark::Deleted => "deleted",
            Mark::Conflict => "conflict",
            Mark::Dirty => tr!("has changes inside"),
        }
    }
}

type Marks = HashMap<PathBuf, Mark>;

struct Repo {
    marks: Option<Marks>,
    at: Instant,
    running: bool,
}

pub struct Git {
    /// Folder -> the repository it is in (None: not in one).
    roots: HashMap<PathBuf, Option<PathBuf>>,
    repos: HashMap<PathBuf, Repo>,
    tx: Sender<(PathBuf, Option<Marks>)>,
    rx: Receiver<(PathBuf, Option<Marks>)>,
    pub enabled: bool,
}

const FRESH: Duration = Duration::from_secs(4);

impl Git {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            roots: HashMap::new(),
            repos: HashMap::new(),
            tx,
            rx,
            enabled: true,
        }
    }

    pub fn poll(&mut self) {
        while let Ok((root, marks)) = self.rx.try_recv() {
            self.repos.insert(
                root,
                Repo {
                    marks,
                    at: Instant::now(),
                    running: false,
                },
            );
        }
    }

    fn root_of(&mut self, dir: &Path) -> Option<PathBuf> {
        if let Some(r) = self.roots.get(dir) {
            return r.clone();
        }
        let found = dir.ancestors().find(|a| a.join(".git").exists()).map(Path::to_path_buf);
        self.roots.insert(dir.to_path_buf(), found.clone());
        found
    }

    /// The badge for an item in `dir`, starting `git status` when needed.
    pub fn mark(&mut self, ctx: &egui::Context, dir: &Path, path: &Path) -> Option<Mark> {
        if !self.enabled || dir.as_os_str().is_empty() {
            return None;
        }
        let root = self.root_of(dir)?;
        let stale = self.repos.get(&root).is_none_or(|r| !r.running && r.at.elapsed() > FRESH);
        if stale {
            let r = self.repos.entry(root.clone()).or_insert(Repo {
                marks: None,
                at: Instant::now(),
                running: true,
            });
            r.running = true;
            let (tx, ctx, root2) = (self.tx.clone(), ctx.clone(), root.clone());
            std::thread::spawn(move || {
                let marks = status(&root2);
                let _ = tx.send((root2, marks));
                ctx.request_repaint();
            });
        }
        self.repos.get(&root)?.marks.as_ref()?.get(path).copied()
    }
}

/// Run `git status` in `root` and turn it into marks (None: git failed).
fn status(root: &Path) -> Option<Marks> {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C")
        .arg(root)
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=normal"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(parse(root, &out.stdout))
}

pub fn parse(root: &Path, out: &[u8]) -> Marks {
    let mut marks = Marks::new();
    let mut parts = out.split(|&b| b == 0).filter(|p| !p.is_empty());
    while let Some(rec) = parts.next() {
        if rec.len() < 4 {
            continue;
        }
        let (x, y) = (rec[0], rec[1]);
        let rel = String::from_utf8_lossy(&rec[3..]).into_owned();
        // A rename is followed by the old name: skip it.
        if x == b'R' || x == b'C' {
            parts.next();
        }
        let mark = match (x, y) {
            (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => Mark::Conflict,
            (b'?', b'?') => Mark::Untracked,
            (b'A', _) | (b'R', _) | (b'C', _) => Mark::Added,
            (b'D', _) | (_, b'D') => Mark::Deleted,
            _ => Mark::Modified,
        };
        let rel = rel.trim_end_matches('/');
        let path = rel.split('/').fold(root.to_path_buf(), |p, part| p.join(part));
        // Folders on the way show that something inside changed.
        for a in path.ancestors().skip(1) {
            if a == root || !a.starts_with(root) {
                break;
            }
            marks.entry(a.to_path_buf()).or_insert(Mark::Dirty);
        }
        marks.insert(path, mark);
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain() {
        let root = Path::new("/r");
        let out = b" M src/app.rs\0?? notes/new.txt\0R  b.txt\0a.txt\0UU c.txt\0";
        let m = parse(root, out);
        assert_eq!(m.get(Path::new("/r/src/app.rs")), Some(&Mark::Modified));
        assert_eq!(m.get(Path::new("/r/src")), Some(&Mark::Dirty));
        assert_eq!(m.get(Path::new("/r/notes/new.txt")), Some(&Mark::Untracked));
        assert_eq!(m.get(Path::new("/r/b.txt")), Some(&Mark::Added));
        assert_eq!(m.get(Path::new("/r/a.txt")), None);
        assert_eq!(m.get(Path::new("/r/c.txt")), Some(&Mark::Conflict));
    }
}
