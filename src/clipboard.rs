//! File clipboard shared with Windows Explorer.
//!
//! On Windows, Copy/Cut put the files on the system clipboard as `CF_HDROP`
//! plus a "Preferred DropEffect" (copy or move), exactly like Explorer does,
//! so you can paste into Explorer (or any app that accepts files) and paste
//! files copied in Explorer into CircleBack. Elsewhere there is no standard
//! file clipboard, so the caller falls back to an in-app clipboard.

use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct FileClip {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

#[cfg(windows)]
mod imp {
    use super::FileClip;
    use clipboard_win::{Clipboard, formats, raw};
    use std::path::PathBuf;

    const DROPEFFECT_COPY: u32 = 1;
    const DROPEFFECT_MOVE: u32 = 2;

    fn drop_effect_format() -> Option<u32> {
        raw::register_format("Preferred DropEffect").map(|f| f.get())
    }

    /// Explorer does not take `\\?\` paths from the clipboard.
    fn plain(p: &std::path::Path) -> String {
        let s = p.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            rest.to_owned()
        } else {
            s.into_owned()
        }
    }

    pub fn write(paths: &[PathBuf], cut: bool, owner: Option<isize>) -> Result<(), String> {
        // Open with our window as the owner: EmptyClipboard with no owner
        // can make SetClipboardData fail.
        let owner = owner.unwrap_or(0) as clipboard_win::types::HWND;
        let _clip = Clipboard::new_attempts_for(owner, 20).map_err(|e| format!("clipboard busy ({e})"))?;
        raw::empty().map_err(|e| e.to_string())?;
        let strs: Vec<String> = paths.iter().map(|p| plain(p)).collect();
        raw::set_file_list(&strs).map_err(|e| e.to_string())?;
        if let Some(fmt) = drop_effect_format() {
            let effect = if cut {
                DROPEFFECT_MOVE
            } else {
                DROPEFFECT_COPY
            };
            raw::set_without_clear(fmt, &effect.to_le_bytes()).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Changes every time anything is put on the clipboard.
    pub fn seq() -> u32 {
        raw::seq_num().map_or(0, |n| n.get())
    }

    /// Cheap check that does not open the clipboard.
    pub fn has_files() -> bool {
        raw::is_format_avail(formats::CF_HDROP)
    }

    pub fn read() -> Option<FileClip> {
        if !has_files() {
            return None;
        }
        let _clip = Clipboard::new_attempts(10).ok()?;
        if !raw::is_format_avail(formats::CF_HDROP) {
            return None;
        }
        let mut paths = Vec::new();
        raw::get_file_list_path(&mut paths).ok()?;
        if paths.is_empty() {
            return None;
        }
        let mut cut = false;
        if let Some(fmt) = drop_effect_format() {
            if raw::is_format_avail(fmt) {
                let mut buf = Vec::new();
                if raw::get_vec(fmt, &mut buf).is_ok() && buf.len() >= 4 {
                    let effect = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
                    cut = effect & DROPEFFECT_MOVE != 0;
                }
            }
        }
        Some(FileClip { paths, cut })
    }

    /// After a cut+paste, Explorer clears the clipboard so the files can't be
    /// "moved" twice. Do the same.
    pub fn clear() {
        if let Ok(_clip) = Clipboard::new_attempts(10) {
            let _ = raw::empty();
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    //! GNOME Files' format (x-special/gnome-copied-files), via wl-clipboard
    //! on Wayland or xclip on X11.
    use super::FileClip;
    use std::path::PathBuf;

    pub fn write(paths: &[PathBuf], cut: bool, _owner: Option<isize>) -> Result<(), String> {
        crate::linux::clip_write(paths, cut)
    }
    pub fn read() -> Option<FileClip> {
        crate::linux::clip_read().map(|(paths, cut)| FileClip { paths, cut })
    }
    pub fn has_files() -> bool {
        crate::linux::clip_read().is_some()
    }
    /// There is no change counter here: a fingerprint of what's on the
    /// clipboard tells whether it changed since our own Copy/Cut.
    pub fn seq() -> u32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        crate::linux::clip_read().hash(&mut h);
        h.finish() as u32
    }
    pub fn clear() {
        crate::linux::clip_clear()
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::FileClip;
    use std::path::PathBuf;

    pub fn write(_paths: &[PathBuf], _cut: bool, _owner: Option<isize>) -> Result<(), String> {
        Ok(())
    }
    pub fn has_files() -> bool {
        false
    }
    pub fn seq() -> u32 {
        0
    }
    pub fn read() -> Option<FileClip> {
        None
    }
    pub fn clear() {}
}

/// Whether this platform has a system file clipboard.
pub const SYSTEM: bool = cfg!(any(windows, target_os = "linux"));

pub use imp::{clear, has_files, read, seq, write};
