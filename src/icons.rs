//! Cache of native file icons, loaded on a background thread and uploaded as
//! textures. Icons are keyed by type (extension, folder) so a folder with
//! 10,000 .jpg files needs one lookup; only files whose icon is their own
//! (.exe, .lnk, ...) and drives are looked up one by one.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crossbeam_channel::{Receiver, Sender, unbounded};

use crate::shell::{self, IconImage};

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Key {
    Folder,
    Ext(String),
    Path(PathBuf),
}

struct Request {
    key: Key,
    path: PathBuf,
    is_dir: bool,
}

pub struct Icons {
    textures: HashMap<Key, Option<egui::TextureHandle>>,
    pending: HashSet<Key>,
    tx: Option<Sender<Request>>,
    rx: Option<Receiver<(Key, Option<IconImage>)>>,
}

impl Icons {
    pub fn new(ctx: &egui::Context) -> Self {
        if !shell::NATIVE_ICONS {
            return Self {
                textures: HashMap::new(),
                pending: HashSet::new(),
                tx: None,
                rx: None,
            };
        }
        let (tx, req_rx) = unbounded::<Request>();
        let (res_tx, rx) = unbounded();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("icons".into())
            .spawn(move || {
                shell::init_thread();
                for r in req_rx {
                    let generic = !matches!(r.key, Key::Path(_));
                    let img = shell::icon(&r.path, r.is_dir, generic);
                    if res_tx.send((r.key, img)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .expect("spawn icon thread");
        Self {
            textures: HashMap::new(),
            pending: HashSet::new(),
            tx: Some(tx),
            rx: Some(rx),
        }
    }

    /// Upload finished icons. Call once per frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.rx else { return };
        while let Ok((key, img)) = rx.try_recv() {
            self.pending.remove(&key);
            let tex = img.map(|img| {
                let image =
                    egui::ColorImage::from_rgba_unmultiplied([img.width, img.height], &img.rgba);
                ctx.load_texture(format!("icon:{key:?}"), image, egui::TextureOptions::LINEAR)
            });
            self.textures.insert(key, tex);
        }
    }

    /// The icon texture for an entry, if it is loaded; otherwise queues it and
    /// returns None (the caller draws a fallback this frame).
    pub fn get(
        &mut self,
        path: &Path,
        name: &str,
        is_dir: bool,
        is_drive: bool,
    ) -> Option<egui::TextureId> {
        let tx = self.tx.as_ref()?;
        let key = if is_drive
            || (!is_dir && shell::icon_is_per_file(name))
            || (is_dir && shell::folder_icon_is_per_path(path))
        {
            Key::Path(path.to_path_buf())
        } else if is_dir {
            Key::Folder
        } else {
            let ext = Path::new(name)
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            Key::Ext(ext)
        };
        if let Some(t) = self.textures.get(&key) {
            return t.as_ref().map(|t| t.id());
        }
        if self.pending.insert(key.clone()) {
            // Generic lookups only need a name with the right extension.
            let lookup = match &key {
                Key::Path(p) => p.clone(),
                Key::Folder => PathBuf::from("folder"),
                Key::Ext(e) => PathBuf::from(format!("file.{e}")),
            };
            let _ = tx.send(Request {
                key,
                path: lookup,
                is_dir,
            });
        }
        None
    }
}
