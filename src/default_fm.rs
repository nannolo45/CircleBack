//! "Make CircleBack the default file manager" on Windows.
//!
//! Everything is written under HKEY_CURRENT_USER, so no administrator rights
//! are needed, and turning it off deletes exactly what was added, which brings
//! back Explorer. What it sets:
//! - a "circleback" verb on folders and drives, made the default verb, so
//!   opening a folder (from the desktop, a shortcut, another program) opens CircleBack;
//! - the command behind Win+E and the taskbar's File Explorer "new window".

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegGetValueW, RegSetValueExW,
    };
    use windows::core::{HSTRING, PCWSTR};

    const VERB: &str = "circleback";
    const CLASSES: [&str; 2] = [r"Software\Classes\Directory\shell", r"Software\Classes\Drive\shell"];
    /// Win+E opens "This PC" through this object.
    const WIN_E: &str = r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
    /// Where the default verbs we replaced are kept, to put them back.
    const BACKUP: &str = r"Software\CircleBack\PreviousDefaultVerbs";

    fn w(s: &str) -> HSTRING {
        HSTRING::from(s)
    }

    fn create(path: &str) -> Result<HKEY, String> {
        let mut key = HKEY::default();
        let r = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &w(path),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                None,
                &mut key,
                None,
            )
        };
        if r == ERROR_SUCCESS { Ok(key) } else { Err(format!("{path}: error {}", r.0)) }
    }

    fn set(path: &str, name: Option<&str>, value: &str) -> Result<(), String> {
        let key = create(path)?;
        let mut data: Vec<u8> = value.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect();
        if data.is_empty() {
            data = vec![0, 0];
        }
        let name_h = name.map(w);
        let r = unsafe {
            RegSetValueExW(
                key,
                name_h.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())),
                None,
                REG_SZ,
                Some(&data),
            )
        };
        unsafe {
            let _ = RegCloseKey(key);
        }
        if r == ERROR_SUCCESS { Ok(()) } else { Err(format!("{path}: error {}", r.0)) }
    }

    fn get(path: &str, name: Option<&str>) -> Option<String> {
        let name_h = name.map(w);
        let pname = name_h.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
        let mut size = 0u32;
        let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, &w(path), pname, RRF_RT_REG_SZ, None, None, Some(&mut size)) };
        if r != ERROR_SUCCESS || size < 2 {
            return None;
        }
        let mut buf = vec![0u16; size as usize / 2 + 1];
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &w(path),
                pname,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if r != ERROR_SUCCESS {
            return None;
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]))
    }

    fn delete_tree(path: &str) {
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &w(path));
            // RegDeleteTreeW empties the key; remove the key itself too.
            let _ = windows::Win32::System::Registry::RegDeleteKeyW(HKEY_CURRENT_USER, &w(path));
        }
    }

    fn delete_value(path: &str, name: Option<&str>) {
        let Ok(key) = create(path) else { return };
        let name_h = name.map(w);
        unsafe {
            let _ = RegDeleteValueW(key, name_h.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())));
            let _ = RegCloseKey(key);
        }
    }

    fn exe() -> Result<String, String> {
        std::env::current_exe().map(|p| p.display().to_string()).map_err(|e| e.to_string())
    }

    pub fn is_default() -> bool {
        let Ok(me) = exe() else { return false };
        CLASSES.iter().all(|c| {
            get(c, None).as_deref() == Some(VERB)
                && get(&format!(r"{c}\{VERB}\command"), None).is_some_and(|cmd| cmd.to_lowercase().contains(&me.to_lowercase()))
        })
    }

    /// The CircleBack verb is there, whichever exe it points at.
    pub fn is_registered() -> bool {
        CLASSES.iter().all(|c| get(c, None).as_deref() == Some(VERB))
    }

    pub fn enable() -> Result<(), String> {
        enable_for(&exe()?)
    }

    pub fn enable_for(me: &str) -> Result<(), String> {
        let me = me.to_owned();
        for (k, c) in CLASSES.iter().enumerate() {
            // Remember a default verb that was there before (normally none).
            if let Some(prev) = get(c, None).filter(|v| v != VERB) {
                set(BACKUP, Some(&k.to_string()), &prev)?;
            }
            set(&format!(r"{c}\{VERB}"), None, "Open in CircleBack")?;
            set(&format!(r"{c}\{VERB}\command"), None, &format!("\"{me}\" \"%1\""))?;
            set(c, None, VERB)?;
        }
        // Win+E and the taskbar icon: open CircleBack on the home folder.
        set(&format!(r"{WIN_E}\shell\opennewwindow\command"), None, &format!("\"{me}\""))?;
        set(&format!(r"{WIN_E}\shell\opennewwindow\command"), Some("DelegateExecute"), "")?;
        notify();
        Ok(())
    }

    pub fn disable() -> Result<(), String> {
        for (k, c) in CLASSES.iter().enumerate() {
            delete_tree(&format!(r"{c}\{VERB}"));
            match get(BACKUP, Some(&k.to_string())) {
                Some(prev) => set(c, None, &prev)?,
                None => {
                    if get(c, None).as_deref() == Some(VERB) {
                        delete_value(c, None);
                    }
                }
            }
        }
        delete_tree(WIN_E);
        delete_tree(BACKUP);
        notify();
        Ok(())
    }

    /// Tell Explorer that file associations changed.
    fn notify() {
        use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    }
}

#[cfg(windows)]
pub use imp::{disable, enable, enable_for, is_default, is_registered};

/// Only Windows has this setting.
#[cfg(target_os = "linux")]
pub use crate::linux::{disable, enable, enable_for, is_default, is_registered};

#[cfg(not(any(windows, target_os = "linux")))]
pub fn is_registered() -> bool {
    false
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn enable_for(_exe: &str) -> Result<(), String> {
    Err(tr!("not on this platform").into())
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn is_default() -> bool {
    false
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn enable() -> Result<(), String> {
    Err(tr!("not on this platform").into())
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn disable() -> Result<(), String> {
    Err(tr!("not on this platform").into())
}
