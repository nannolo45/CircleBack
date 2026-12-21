//! "Install for this user" on Windows: a copy of the exe in
//! %LOCALAPPDATA%\Programs\CircleBack and a Start menu shortcut to it, like a
//! per-user installer does. The Start menu shortcut is what lets Windows pin
//! the app to the taskbar and Start, and a fixed local folder keeps the pin,
//! the default-file-manager setting and Win+E working when the downloaded
//! copy is moved or deleted. No administrator rights are needed.

use std::path::PathBuf;

pub fn install_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Programs").join("CircleBack"))
}

pub fn shortcut_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join(r"Microsoft\Windows\Start Menu\Programs\CircleBack.lnk"))
}

fn same(a: &std::path::Path, b: &std::path::Path) -> bool {
    let n = |p: &std::path::Path| p.to_string_lossy().trim_start_matches(r"\\?\").trim_end_matches('\\').to_lowercase();
    n(a) == n(b)
}

/// Running from the installed copy.
pub fn is_installed_copy() -> bool {
    let (Ok(me), Some(dir)) = (std::env::current_exe(), install_dir()) else { return false };
    me.parent().is_some_and(|p| same(p, &dir))
}

/// The uninstaller the Windows installer puts next to the exe.
pub const UNINSTALLER: &str = "Uninstall CircleBack.exe";

/// Installed by the CircleBack installer (Setup): the folder it went to,
/// which has the uninstaller beside the exe. Updates come from a newer
/// installer, and Windows Settings > Apps removes it.
pub fn installer_dir() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    let dir = me.parent()?;
    dir.join(UNINSTALLER).is_file().then(|| dir.to_path_buf())
}

pub fn has_shortcut() -> bool {
    shortcut_path().is_some_and(|p| p.exists())
}

/// Copy the running exe to the install folder (unless it is already there),
/// write the Start menu shortcut, and move the default-file-manager setting
/// over. Returns the installed exe.
pub fn install() -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = install_dir().ok_or("no LOCALAPPDATA folder")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let target = dir.join("CircleBack.exe");
    if !same(&me, &target) {
        std::fs::copy(&me, &target).map_err(|e| {
            format!("could not copy to {} ({e}); if CircleBack is already running from there, close it first", target.display())
        })?;
    }
    let lnk = shortcut_path().ok_or("no APPDATA folder")?;
    imp::shortcut(&target, &lnk)?;
    if crate::default_fm::is_registered() {
        crate::default_fm::enable_for(&target.display().to_string())?;
    }
    Ok(target)
}

/// Give CircleBack's shortcuts (Start menu, pinned to the taskbar) this
/// icon, so they follow the accent color. The .ico is saved under a name
/// made from its contents: a new name is what makes Explorer redraw.
#[cfg(windows)]
pub fn set_shortcut_icons(ico: &[u8]) {
    use std::hash::{Hash, Hasher};
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("CircleBack").join("icons")) else { return };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ico.hash(&mut h);
    let file = dir.join(format!("circleback-{:016x}.ico", h.finish()));
    if !file.exists() {
        if std::fs::create_dir_all(&dir).is_err() || std::fs::write(&file, ico).is_err() {
            return;
        }
    }
    let mut lnks: Vec<PathBuf> = shortcut_path().into_iter().collect();
    if let Some(app) = std::env::var_os("APPDATA") {
        let pinned = PathBuf::from(app).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
        if let Ok(rd) = std::fs::read_dir(pinned) {
            lnks.extend(rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))));
        }
    }
    let mut changed = false;
    for lnk in lnks.iter().filter(|p| p.exists()) {
        changed |= imp::set_icon(lnk, &file);
    }
    if changed {
        imp::refresh_icons();
    }
    // Old icons no shortcut uses any more.
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            if e.path() != file {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Take the Start menu shortcut away (the folder stays; delete it by hand).
pub fn remove_shortcut() -> Result<(), String> {
    match shortcut_path() {
        Some(p) if p.exists() => std::fs::remove_file(&p).map_err(|e| e.to_string()),
        _ => Ok(()),
    }
}

#[cfg(windows)]
mod imp {
    use std::path::Path;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface};

    pub fn shortcut(target: &Path, lnk: &Path) -> Result<(), String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
            link.SetPath(&HSTRING::from(target.as_os_str())).map_err(|e| e.to_string())?;
            if let Some(d) = target.parent() {
                let _ = link.SetWorkingDirectory(&HSTRING::from(d.as_os_str()));
            }
            let _ = link.SetDescription(&HSTRING::from("CircleBack file manager"));
            let _ = link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0);
            let file: IPersistFile = link.cast().map_err(|e| e.to_string())?;
            file.Save(&HSTRING::from(lnk.as_os_str()), true).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Set the icon of `lnk` when it starts CircleBack. True when changed.
    pub fn set_icon(lnk: &Path, ico: &Path) -> bool {
        use windows::Win32::System::Com::STGM_READWRITE;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else { return false };
            let Ok(file) = link.cast::<IPersistFile>() else { return false };
            if file.Load(&HSTRING::from(lnk.as_os_str()), STGM_READWRITE).is_err() {
                return false;
            }
            let mut buf = [0u16; 1024];
            if link.GetPath(&mut buf, std::ptr::null_mut(), 0).is_err() {
                return false;
            }
            let target = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]);
            if !target.to_lowercase().ends_with("circleback.exe") {
                return false;
            }
            let mut cur = [0u16; 1024];
            let mut idx = 0i32;
            let _ = link.GetIconLocation(&mut cur, &mut idx);
            let cur = String::from_utf16_lossy(&cur[..cur.iter().position(|&c| c == 0).unwrap_or(0)]);
            if cur.eq_ignore_ascii_case(&ico.to_string_lossy()) {
                return false;
            }
            if link.SetIconLocation(&HSTRING::from(ico.as_os_str()), 0).is_err() {
                return false;
            }
            file.Save(&HSTRING::from(lnk.as_os_str()), true).is_ok()
        }
    }

    /// Tell Explorer that icons changed (taskbar and Start redraw).
    pub fn refresh_icons() {
        use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::Path;
    pub fn shortcut(_target: &Path, _lnk: &Path) -> Result<(), String> {
        Err("only on Windows".into())
    }
}
