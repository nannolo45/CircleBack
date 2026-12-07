//! Windows shell integration: real file icons, the Explorer right-click menu,
//! and dragging files out to other apps. On other platforms these are no-ops
//! and the app falls back to its own painted icons and menus.

use std::path::Path;

/// An icon as straight RGBA pixels.
pub struct IconImage {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

#[cfg(windows)]
mod imp {
    use super::IconImage;
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
        DeleteObject, GetDIBits, GetObjectW, HGDIOBJ, ScreenToClient,
    };
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
    };
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, IDataObject,
    };
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        CMF_EXPLORE, CMF_NORMAL, CMIC_MASK_PTINVOKE, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX,
        DefSubclassProc, IContextMenu, IContextMenu3, ILFindLastID, IShellFolder,
        RemoveWindowSubclass, SHBindToParent, SHDoDragDrop, SHFILEINFOW, SHGFI_ICON,
        SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, SHParseDisplayName,
        SetWindowSubclass,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos, GetIconInfo, HICON, ICONINFO,
        SW_SHOWNORMAL, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_DRAWITEM,
        WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR,
    };
    use windows::core::{Interface, PCSTR, PCWSTR};

    /// CMIC_MASK_UNICODE (same value as SEE_MASK_UNICODE; not exported by name).
    const CMIC_MASK_UNICODE: u32 = 0x4000;

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Call once on any thread that uses shell APIs.
    pub fn init_thread() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
    }

    /// Icon for a path. With `generic`, only the extension / folder-ness is
    /// used (fast, no disk access); otherwise the file itself is inspected
    /// (needed for .exe, .lnk, .ico and drives, which have their own icons).
    pub fn icon(path: &Path, is_dir: bool, generic: bool) -> Option<IconImage> {
        let w = wide(path.as_os_str());
        let mut info = SHFILEINFOW::default();
        let mut flags = SHGFI_ICON | SHGFI_LARGEICON;
        let attrs: FILE_FLAGS_AND_ATTRIBUTES = if is_dir {
            FILE_ATTRIBUTE_DIRECTORY
        } else {
            FILE_ATTRIBUTE_NORMAL
        };
        if generic {
            flags |= SHGFI_USEFILEATTRIBUTES;
        }
        unsafe {
            let ok = SHGetFileInfoW(
                PCWSTR(w.as_ptr()),
                attrs,
                Some(&mut info),
                std::mem::size_of::<SHFILEINFOW>() as u32,
                flags,
            );
            if ok == 0 || info.hIcon.is_invalid() {
                return None;
            }
            let img = hicon_to_rgba(info.hIcon);
            let _ = DestroyIcon(info.hIcon);
            img
        }
    }

    unsafe fn hicon_to_rgba(hicon: HICON) -> Option<IconImage> {
        unsafe {
            let mut ii = ICONINFO::default();
            GetIconInfo(hicon, &mut ii).ok()?;
            let color = ii.hbmColor;
            let mask = ii.hbmMask;
            let result = (|| {
                if color.is_invalid() {
                    return None;
                }
                let mut bm = BITMAP::default();
                if GetObjectW(
                    HGDIOBJ(color.0),
                    std::mem::size_of::<BITMAP>() as i32,
                    Some(&mut bm as *mut _ as *mut c_void),
                ) == 0
                {
                    return None;
                }
                let (w, h) = (bm.bmWidth as usize, bm.bmHeight as usize);
                let mut bi = BITMAPINFO::default();
                bi.bmiHeader = BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                };
                let mut buf = vec![0u8; w * h * 4];
                let dc = CreateCompatibleDC(None);
                let lines = GetDIBits(
                    dc,
                    color,
                    0,
                    h as u32,
                    Some(buf.as_mut_ptr() as *mut c_void),
                    &mut bi,
                    DIB_RGB_COLORS,
                );
                let _ = DeleteDC(dc);
                if lines == 0 {
                    return None;
                }
                let has_alpha = buf.chunks_exact(4).any(|p| p[3] != 0);
                for p in buf.chunks_exact_mut(4) {
                    p.swap(0, 2); // BGRA -> RGBA
                    if !has_alpha {
                        p[3] = 255; // old-style icon without an alpha channel
                    }
                }
                Some(IconImage {
                    width: w,
                    height: h,
                    rgba: buf,
                })
            })();
            if !color.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(color.0));
            }
            if !mask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(mask.0));
            }
            result
        }
    }

    /// The shell's own thumbnail (videos, Office files, RAW photos...), at
    /// most `px` pixels on its longer side. None when there is only an icon.
    pub fn thumbnail(path: &Path, px: u32) -> Option<IconImage> {
        use windows::Win32::Foundation::SIZE;
        use windows::Win32::UI::Shell::{
            IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY,
        };
        let w = wide(path.as_os_str());
        unsafe {
            let f: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
            let size = SIZE { cx: px as i32, cy: px as i32 };
            let hbm = f.GetImage(size, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK).ok()?;
            let img = bitmap_rgba(hbm);
            let _ = DeleteObject(HGDIOBJ(hbm.0));
            img
        }
    }

    unsafe fn bitmap_rgba(hbm: windows::Win32::Graphics::Gdi::HBITMAP) -> Option<IconImage> {
        unsafe {
            let mut bm = BITMAP::default();
            if GetObjectW(HGDIOBJ(hbm.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut c_void)) == 0 {
                return None;
            }
            let (w, h) = (bm.bmWidth as usize, bm.bmHeight.unsigned_abs() as usize);
            if w == 0 || h == 0 {
                return None;
            }
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut buf = vec![0u8; w * h * 4];
            let dc = CreateCompatibleDC(None);
            let lines = GetDIBits(dc, hbm, 0, h as u32, Some(buf.as_mut_ptr() as *mut c_void), &mut bi, DIB_RGB_COLORS);
            let _ = DeleteDC(dc);
            if lines == 0 {
                return None;
            }
            let has_alpha = buf.chunks_exact(4).any(|p| p[3] != 0);
            for p in buf.chunks_exact_mut(4) {
                p.swap(0, 2);
                if !has_alpha {
                    p[3] = 255;
                } else if p[3] != 0 && p[3] != 255 {
                    // Shell bitmaps are premultiplied.
                    let a = p[3] as u32;
                    for c in &mut p[..3] {
                        *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            Some(IconImage { width: w, height: h, rgba: buf })
        }
    }

    /// PIDLs for a set of items that share one parent folder.
    struct Items {
        pidls: Vec<*mut ITEMIDLIST>,
        folder: IShellFolder,
    }

    impl Items {
        fn new(paths: &[PathBuf]) -> Option<Self> {
            let mut pidls = Vec::new();
            for p in paths {
                let w = wide(p.as_os_str());
                let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
                unsafe {
                    if SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None).is_ok()
                        && !pidl.is_null()
                    {
                        pidls.push(pidl);
                    }
                }
            }
            if pidls.is_empty() {
                return None;
            }
            let folder: IShellFolder = unsafe { SHBindToParent(pidls[0], None).ok()? };
            Some(Self { pidls, folder })
        }

        fn children(&self) -> Vec<*const ITEMIDLIST> {
            self.pidls
                .iter()
                .map(|p| unsafe { ILFindLastID(*p) as *const ITEMIDLIST })
                .collect()
        }

        fn ui_object<T: Interface>(&self, hwnd: HWND) -> Option<T> {
            unsafe {
                self.folder
                    .GetUIObjectOf::<T>(hwnd, &self.children(), None)
                    .ok()
            }
        }
    }

    impl Drop for Items {
        fn drop(&mut self) {
            for p in &self.pidls {
                unsafe { CoTaskMemFree(Some(*p as *const c_void)) };
            }
        }
    }

    thread_local! {
        /// The menu being shown, so the window subclass can forward owner-draw
        /// and submenu messages (needed for "Send to", "Open with", ...).
        static ACTIVE_MENU: RefCell<Option<IContextMenu3>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        if matches!(
            msg,
            WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
        ) {
            let handled = ACTIVE_MENU.with(|m| {
                m.borrow().as_ref().and_then(|cm| {
                    let mut res = LRESULT(0);
                    unsafe { cm.HandleMenuMsg2(msg, wparam, lparam, Some(&mut res)) }
                        .ok()
                        .map(|_| res)
                })
            });
            if let Some(res) = handled {
                return res;
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    /// Shows the Explorer context menu for `paths` at the mouse cursor and runs
    /// the chosen command. Blocks until the menu closes.
    pub fn context_menu(hwnd: isize, paths: &[PathBuf]) -> Result<(), String> {
        let hwnd = HWND(hwnd as *mut c_void);
        let items = Items::new(paths).ok_or("could not resolve the selected items")?;
        let cm: IContextMenu = items
            .ui_object(hwnd)
            .ok_or("no context menu for these items")?;
        unsafe {
            let menu = CreatePopupMenu().map_err(|e| e.to_string())?;
            const FIRST: u32 = 1;
            cm.QueryContextMenu(menu, 0, FIRST, 0x7FFF, CMF_NORMAL | CMF_EXPLORE)
                .ok()
                .map_err(|e| e.to_string())?;
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);

            ACTIVE_MENU.with(|m| *m.borrow_mut() = cm.cast::<IContextMenu3>().ok());
            let _ = SetWindowSubclass(hwnd, Some(subclass_proc), 0xCB, 0);
            let cmd = TrackPopupMenuEx(
                menu,
                (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
                pt.x,
                pt.y,
                hwnd,
                None,
            );
            let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), 0xCB);
            ACTIVE_MENU.with(|m| *m.borrow_mut() = None);

            let cmd = cmd.0 as u32;
            let result = if cmd >= FIRST {
                let offset = (cmd - FIRST) as usize;
                let mut client = pt;
                let _ = ScreenToClient(hwnd, &mut client);
                let info = CMINVOKECOMMANDINFOEX {
                    cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                    fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE,
                    hwnd,
                    // MAKEINTRESOURCE(offset): a command id, not a string.
                    lpVerb: PCSTR(offset as *const u8),
                    lpVerbW: PCWSTR(offset as *const u16),
                    nShow: SW_SHOWNORMAL.0,
                    ptInvoke: client,
                    ..Default::default()
                };
                cm.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO)
                    .map_err(|e| e.to_string())
            } else {
                Ok(())
            };
            let _ = DestroyMenu(menu);
            result
        }
    }

    /// Starts a real OLE drag of `paths`, so they can be dropped into Explorer,
    /// the desktop, an email, or back into CircleBack. Blocks until dropped.
    pub fn drag_out(hwnd: isize, paths: &[PathBuf]) -> Result<(), String> {
        let hwnd = HWND(hwnd as *mut c_void);
        let items = Items::new(paths).ok_or("could not resolve the dragged items")?;
        let data: IDataObject = items.ui_object(hwnd).ok_or("items cannot be dragged")?;
        unsafe {
            SHDoDragDrop(
                Some(hwnd),
                &data,
                None,
                DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        }
    }

    /// Mouse position in window client coordinates (physical pixels).
    pub fn cursor_in_window(hwnd: isize) -> Option<(f32, f32)> {
        let hwnd = HWND(hwnd as *mut c_void);
        let mut pt = POINT::default();
        unsafe {
            GetCursorPos(&mut pt).ok()?;
            if !ScreenToClient(hwnd, &mut pt).as_bool() {
                return None;
            }
        }
        Some((pt.x as f32, pt.y as f32))
    }

    /// Windows' own "Open with" chooser.
    pub fn open_with(hwnd: isize, path: &Path) -> Result<(), String> {
        use windows::Win32::UI::Shell::{OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OPENASINFO, SHOpenWithDialog};
        let w = wide(path.as_os_str());
        let info = OPENASINFO {
            pcszFile: PCWSTR(w.as_ptr()),
            pcszClass: PCWSTR::null(),
            oaifInFlags: OAIF_EXEC | OAIF_ALLOW_REGISTRATION,
        };
        unsafe { SHOpenWithDialog(Some(HWND(hwnd as *mut c_void)), &info) }
            .map_err(|e| e.message().to_string())
    }

    /// The Explorer Properties dialog.
    pub fn properties(hwnd: isize, path: &Path) -> Result<(), String> {
        use windows::Win32::UI::Shell::{SHOP_FILEPATH, SHObjectProperties};
        let w = wide(path.as_os_str());
        let ok = unsafe {
            SHObjectProperties(
                Some(HWND(hwnd as *mut c_void)),
                SHOP_FILEPATH,
                PCWSTR(w.as_ptr()),
                PCWSTR::null(),
            )
        };
        if ok.as_bool() { Ok(()) } else { Err("could not open Properties".into()) }
    }

    /// Where Windows really keeps Desktop, Downloads and friends (they can be
    /// moved, e.g. into OneDrive).
    pub fn known_folder(kind: super::Special) -> Option<PathBuf> {
        use super::Special as S;
        use windows::Win32::UI::Shell::*;
        let id = match kind {
            S::Home => FOLDERID_Profile,
            S::Desktop => FOLDERID_Desktop,
            S::Documents => FOLDERID_Documents,
            S::Downloads => FOLDERID_Downloads,
            S::Pictures => FOLDERID_Pictures,
            S::Music => FOLDERID_Music,
            S::Videos => FOLDERID_Videos,
        };
        unsafe {
            let p = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const c_void));
            s.map(PathBuf::from)
        }
    }

    pub const APP_ID: &str = "CircleBack.FileManager";

    /// Give the process an explicit AppUserModelID, so its taskbar button
    /// can always be pinned. Call before the window exists.
    pub fn set_process_app_id() {
        let id = wide(std::ffi::OsStr::new(APP_ID));
        unsafe {
            let _ = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr()));
        }
    }

    /// Tell the taskbar how to start CircleBack again from a pinned button:
    /// the app id plus relaunch command, name and icon on the window.
    pub fn set_window_app_id(hwnd: isize) -> Result<(), String> {
        use windows::Win32::Storage::EnhancedStorage::{
            PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand, PKEY_AppUserModel_RelaunchDisplayNameResource,
            PKEY_AppUserModel_RelaunchIconResource,
        };
        use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
        use windows::Win32::System::Variant::VT_LPWSTR;
        use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
        use windows::core::PWSTR;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe = exe.to_string_lossy().trim_start_matches(r"\\?\").to_owned();
        let values = [
            (PKEY_AppUserModel_ID, APP_ID.to_owned()),
            (PKEY_AppUserModel_RelaunchCommand, format!("\"{exe}\"")),
            (PKEY_AppUserModel_RelaunchDisplayNameResource, "CircleBack".to_owned()),
            (PKEY_AppUserModel_RelaunchIconResource, format!("{exe},0")),
        ];
        unsafe {
            let store: IPropertyStore = SHGetPropertyStoreForWindow(HWND(hwnd as *mut c_void)).map_err(|e| e.to_string())?;
            // The id goes last: the taskbar reads the relaunch properties when it changes.
            for (key, text) in values.iter().skip(1).chain(values.iter().take(1)) {
                let mut buf = wide(std::ffi::OsStr::new(text));
                let pv = PROPVARIANT {
                    Anonymous: PROPVARIANT_0 {
                        Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                            vt: VT_LPWSTR,
                            wReserved1: 0,
                            wReserved2: 0,
                            wReserved3: 0,
                            Anonymous: PROPVARIANT_0_0_0 { pwszVal: PWSTR(buf.as_mut_ptr()) },
                        }),
                    },
                };
                store.SetValue(key, &pv).map_err(|e| e.to_string())?;
            }
            store.Commit().map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::IconImage;
    use std::path::{Path, PathBuf};

    pub fn init_thread() {}
    pub fn set_process_app_id() {}
    pub fn set_window_app_id(_hwnd: isize) -> Result<(), String> {
        Ok(())
    }
    pub fn icon(_path: &Path, _is_dir: bool, _generic: bool) -> Option<IconImage> {
        None
    }
    pub fn thumbnail(_path: &Path, _px: u32) -> Option<IconImage> {
        None
    }
    pub fn context_menu(_hwnd: isize, _paths: &[PathBuf]) -> Result<(), String> {
        Err("not available on this platform".into())
    }
    pub fn drag_out(_hwnd: isize, _paths: &[PathBuf]) -> Result<(), String> {
        Err("not available on this platform".into())
    }
    pub fn cursor_in_window(_hwnd: isize) -> Option<(f32, f32)> {
        None
    }
    pub fn open_with(_hwnd: isize, _path: &Path) -> Result<(), String> {
        Err("not available on this platform".into())
    }
    pub fn properties(_hwnd: isize, _path: &Path) -> Result<(), String> {
        Err("not available on this platform".into())
    }

    /// XDG user directories (~/.config/user-dirs.dirs), else ~/Name.
    pub fn known_folder(kind: super::Special) -> Option<PathBuf> {
        use super::Special as S;
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let (key, fallback) = match kind {
            S::Home => return Some(home),
            S::Desktop => ("XDG_DESKTOP_DIR", "Desktop"),
            S::Documents => ("XDG_DOCUMENTS_DIR", "Documents"),
            S::Downloads => ("XDG_DOWNLOAD_DIR", "Downloads"),
            S::Pictures => ("XDG_PICTURES_DIR", "Pictures"),
            S::Music => ("XDG_MUSIC_DIR", "Music"),
            S::Videos => ("XDG_VIDEOS_DIR", "Videos"),
        };
        let conf = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join("user-dirs.dirs");
        let from_conf = std::fs::read_to_string(conf).ok().and_then(|text| {
            text.lines().find_map(|l| {
                let v = l.trim().strip_prefix(key)?.trim_start().strip_prefix('=')?;
                let v = v.trim().trim_matches('"');
                let v = v.replace("$HOME", &home.to_string_lossy());
                Some(PathBuf::from(v))
            })
        });
        from_conf.or_else(|| Some(home.join(fallback)))
    }
}

/// Whether the native shell features exist on this platform.
pub const NATIVE: bool = cfg!(windows);

pub use imp::{
    context_menu, cursor_in_window, drag_out, icon, init_thread, known_folder, open_with,
    properties, set_process_app_id, set_window_app_id, thumbnail,
};

/// Folders that get their own icon.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Special {
    Home,
    Desktop,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
}

impl Special {
    pub const ALL: [Special; 7] = [
        Special::Home,
        Special::Desktop,
        Special::Documents,
        Special::Downloads,
        Special::Pictures,
        Special::Music,
        Special::Videos,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Special::Home => "Home",
            Special::Desktop => "Desktop",
            Special::Documents => "Documents",
            Special::Downloads => "Downloads",
            Special::Pictures => "Pictures",
            Special::Music => "Music",
            Special::Videos => "Videos",
        }
    }
}

/// Open a terminal in `dir`: Windows Terminal (else PowerShell) on Windows;
/// on Linux the desktop's terminal (Ptyxis on Fedora, GNOME Console, ...).
pub fn open_terminal(dir: &Path) -> Result<(), String> {
    use std::process::Command;
    let tries: Vec<(&str, Vec<String>)> = if cfg!(windows) {
        vec![
            ("wt.exe", vec!["-d".into(), dir.display().to_string()]),
            ("powershell.exe", vec!["-NoExit".into()]),
        ]
    } else {
        let d = dir.display().to_string();
        vec![
            ("ptyxis", vec!["--new-window".into(), "--working-directory".into(), d.clone()]),
            ("kgx", vec![format!("--working-directory={d}")]),
            ("gnome-terminal", vec![format!("--working-directory={d}")]),
            ("konsole", vec!["--workdir".into(), d.clone()]),
            ("x-terminal-emulator", vec![]),
            ("xterm", vec![]),
        ]
    };
    for (prog, args) in tries {
        let mut c = Command::new(prog);
        c.args(&args).current_dir(dir);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NEW_CONSOLE, so PowerShell gets a window of its own.
            c.creation_flags(0x0000_0010);
        }
        if c.spawn().is_ok() {
            return Ok(());
        }
    }
    Err("no terminal found".into())
}

/// Extensions whose icon depends on the file itself, not just its type.
pub fn icon_is_per_file(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "exe" | "lnk" | "ico" | "url" | "msc" | "cpl" | "scr"
    )
}
