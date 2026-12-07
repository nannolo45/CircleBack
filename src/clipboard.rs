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

    pub fn write(paths: &[PathBuf], cut: bool) -> Result<(), String> {
        let _clip = Clipboard::new_attempts(10).map_err(|e| e.to_string())?;
        raw::empty().map_err(|e| e.to_string())?;
        let strs: Vec<String> = paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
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

    pub fn read() -> Option<FileClip> {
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

    pub fn write(paths: &[PathBuf], cut: bool) -> Result<(), String> {
        crate::linux::clip_write(paths, cut)
    }
    pub fn read() -> Option<FileClip> {
        crate::linux::clip_read().map(|(paths, cut)| FileClip { paths, cut })
    }
    pub fn clear() {
        crate::linux::clip_clear()
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::FileClip;
    use std::path::PathBuf;

    pub fn write(_paths: &[PathBuf], _cut: bool) -> Result<(), String> {
        Ok(())
    }
    pub fn read() -> Option<FileClip> {
        None
    }
    pub fn clear() {}
}

/// Whether this platform has a system file clipboard.
pub const SYSTEM: bool = cfg!(any(windows, target_os = "linux"));

pub use imp::{clear, read, write};
