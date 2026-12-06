//! File operations (copy, move, delete...) run on a background thread so the
//! UI stays responsive even for large copies.

use std::path::PathBuf;

use crossbeam_channel::{Receiver, Sender, unbounded};

use crate::fs;

pub enum Op {
    Copy {
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
    },
    Move {
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
    },
    Trash {
        paths: Vec<PathBuf>,
    },
    DeletePermanently {
        paths: Vec<PathBuf>,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    NewFolder {
        path: PathBuf,
    },
}

impl Op {
    fn describe(&self) -> String {
        match self {
            Op::Copy { sources, .. } => format!("Copying {} item(s)", sources.len()),
            Op::Move { sources, .. } => format!("Moving {} item(s)", sources.len()),
            Op::Trash { paths } => format!("Moving {} item(s) to the Recycle Bin", paths.len()),
            Op::DeletePermanently { paths } => format!("Deleting {} item(s)", paths.len()),
            Op::Rename { .. } => "Renaming".to_owned(),
            Op::NewFolder { .. } => "Creating folder".to_owned(),
        }
    }
}

pub struct OpResult {
    pub message: String,
    pub is_error: bool,
    /// Path to select after the operation (e.g. a renamed or new item).
    pub select: Option<PathBuf>,
}

pub struct Ops {
    tx: Sender<Op>,
    rx: Receiver<OpResult>,
    pub running: Option<String>,
    queued: usize,
}

impl Ops {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, op_rx) = unbounded::<Op>();
        let (res_tx, rx) = unbounded::<OpResult>();
        std::thread::Builder::new()
            .name("file-ops".into())
            .spawn(move || {
                for op in op_rx {
                    let res = run(op);
                    let _ = res_tx.send(res);
                    ctx.request_repaint();
                }
            })
            .expect("spawn ops thread");
        Self {
            tx,
            rx,
            running: None,
            queued: 0,
        }
    }

    pub fn submit(&mut self, op: Op) {
        self.running = Some(op.describe());
        self.queued += 1;
        let _ = self.tx.send(op);
    }

    pub fn poll(&mut self) -> Vec<OpResult> {
        let mut out = Vec::new();
        while let Ok(r) = self.rx.try_recv() {
            self.queued = self.queued.saturating_sub(1);
            out.push(r);
        }
        if self.queued == 0 {
            self.running = None;
        }
        out
    }
}

fn run(op: Op) -> OpResult {
    let mut errors = Vec::new();
    let mut select = None;
    let summary = op.describe();
    match op {
        Op::Copy { sources, dest_dir } => {
            for s in sources {
                let name = s
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let dst = fs::unique_dest(&dest_dir, &name);
                match fs::copy_recursive(&s, &dst) {
                    Ok(()) => select = Some(dst),
                    Err(e) => errors.push(format!("{name}: {e}")),
                }
            }
        }
        Op::Move { sources, dest_dir } => {
            for s in sources {
                let name = s
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if s.parent() == Some(dest_dir.as_path()) {
                    continue; // moving into the same folder is a no-op
                }
                let dst = fs::unique_dest(&dest_dir, &name);
                match fs::move_path(&s, &dst) {
                    Ok(()) => select = Some(dst),
                    Err(e) => errors.push(format!("{name}: {e}")),
                }
            }
        }
        Op::Trash { paths } => {
            if let Err(e) = trash::delete_all(&paths) {
                errors.push(e.to_string());
            }
        }
        Op::DeletePermanently { paths } => {
            for p in paths {
                let r = if p.is_dir() {
                    std::fs::remove_dir_all(&p)
                } else {
                    std::fs::remove_file(&p)
                };
                if let Err(e) = r {
                    errors.push(format!("{}: {e}", p.display()));
                }
            }
        }
        Op::Rename { from, to } => {
            if to.exists() && !same_ignoring_case(&from, &to) {
                errors.push(format!("{} already exists", to.display()));
            } else {
                match std::fs::rename(&from, &to) {
                    Ok(()) => select = Some(to),
                    Err(e) => errors.push(e.to_string()),
                }
            }
        }
        Op::NewFolder { path } => match std::fs::create_dir(&path) {
            Ok(()) => select = Some(path),
            Err(e) => errors.push(e.to_string()),
        },
    }
    if errors.is_empty() {
        OpResult {
            message: format!("{summary}: done"),
            is_error: false,
            select,
        }
    } else {
        OpResult {
            message: format!("{summary} failed: {}", errors.join("; ")),
            is_error: true,
            select,
        }
    }
}

fn same_ignoring_case(a: &std::path::Path, b: &std::path::Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}
