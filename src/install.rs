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
}

#[cfg(not(windows))]
mod imp {
    use std::path::Path;
    pub fn shortcut(_target: &Path, _lnk: &Path) -> Result<(), String> {
        Err("only on Windows".into())
    }
}
