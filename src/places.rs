//! Cloud and sync folders (MEGA, OneDrive, Dropbox, Google Drive, ...) for
//! the sidebar, found the way Explorer finds them:
//! - sync roots registered with Windows (SyncRootManager), used by OneDrive,
//!   Dropbox and other cloud-files providers;
//! - folders a sync app pinned to Explorer's navigation pane (a NameSpace
//!   entry with a TargetFolderPath), which is how MEGA shows up there;
//! - well-known folder names in the home folder, as a fallback.

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub name: String,
    pub path: PathBuf,
}

pub fn cloud_places() -> Vec<Place> {
    let mut out: Vec<Place> = Vec::new();
    // Dedupe by the resolved path, so a symlink (e.g. ~/MEGA -> ~/MEGAsync)
    // and its target show up once.
    let mut seen: Vec<String> = Vec::new();
    let mut add = |name: String, path: PathBuf| {
        if !path.is_dir() {
            return;
        }
        let real = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let key = if cfg!(windows) {
            real.to_string_lossy().to_lowercase()
        } else {
            real.to_string_lossy().into_owned()
        };
        if !seen.contains(&key) {
            seen.push(key);
            out.push(Place { name, path });
        }
    };
    for (name, path) in imp::registered() {
        add(name, path);
    }
    if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from) {
        for (dir, name) in [
            ("MEGA", "MEGA"),
            ("MEGAsync", "MEGA"),
            ("MEGA Downloads", "MEGA Downloads"),
            ("OneDrive", "OneDrive"),
            ("Dropbox", "Dropbox"),
            ("Google Drive", "Google Drive"),
            ("iCloudDrive", "iCloud Drive"),
            ("pCloud Drive", "pCloud Drive"),
            ("Nextcloud", "Nextcloud"),
            ("Sync", "Sync.com"),
        ] {
            add(name.to_owned(), home.join(dir));
        }
    }
    disambiguate(&mut out);
    out
}

/// Two different folders with the same label (say ~/MEGA and ~/MEGAsync,
/// both "MEGA") get their folder name, or failing that their parent, added.
fn disambiguate(places: &mut [Place]) {
    let file = |p: &Place| p.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let names: Vec<String> = places.iter().map(|p| p.name.to_lowercase()).collect();
    let files: Vec<String> = places.iter().map(|p| file(p).to_lowercase()).collect();
    for (i, p) in places.iter_mut().enumerate() {
        let twins: Vec<usize> = (0..names.len()).filter(|&j| j != i && names[j] == names[i]).collect();
        if twins.is_empty() {
            continue;
        }
        // A folder whose name differs from its label shows its name; one that
        // matches keeps the plain label unless a twin also matches it, in
        // which case the parent folder tells them apart.
        let hint = if files[i] != names[i] {
            file(p)
        } else if twins.iter().any(|&j| files[j] == files[i]) {
            p.path
                .parent()
                .and_then(|d| d.file_name())
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            String::new()
        };
        if !hint.is_empty() {
            p.name = format!("{} ({hint})", p.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_names_get_told_apart() {
        let mut v = vec![
            Place { name: "MEGA".into(), path: PathBuf::from("/home/t/MEGA") },
            Place { name: "MEGA".into(), path: PathBuf::from("/home/t/MEGAsync") },
            Place { name: "Dropbox".into(), path: PathBuf::from("/home/t/Dropbox") },
        ];
        disambiguate(&mut v);
        assert_eq!(v[0].name, "MEGA");
        assert_eq!(v[1].name, "MEGA (MEGAsync)");
        assert_eq!(v[2].name, "Dropbox");
    }
}

#[cfg(windows)]
mod imp {
    use std::path::PathBuf;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey,
        RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW,
    };
    use windows::core::{HSTRING, PCWSTR, PWSTR};

    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }

    fn open(root: HKEY, path: &str) -> Option<Key> {
        let mut k = HKEY::default();
        let r = unsafe { RegOpenKeyExW(root, &HSTRING::from(path), None, KEY_READ, &mut k) };
        (r == ERROR_SUCCESS).then_some(Key(k))
    }

    fn subkeys(k: &Key) -> Vec<String> {
        let mut v = Vec::new();
        for i in 0.. {
            let mut buf = [0u16; 512];
            let mut n = buf.len() as u32;
            let r = unsafe { RegEnumKeyExW(k.0, i, Some(PWSTR(buf.as_mut_ptr())), &mut n, None, None, None, None) };
            if r != ERROR_SUCCESS {
                break;
            }
            v.push(String::from_utf16_lossy(&buf[..n as usize]));
        }
        v
    }

    /// (name, string data) of every value of a key.
    fn values(k: &Key) -> Vec<(String, String)> {
        let mut v = Vec::new();
        for i in 0.. {
            let mut name = [0u16; 512];
            let mut n = name.len() as u32;
            let mut data = vec![0u8; 4096];
            let mut cb = data.len() as u32;
            let mut ty = 0u32;
            let r = unsafe {
                RegEnumValueW(k.0, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, Some(&mut ty), Some(data.as_mut_ptr()), Some(&mut cb))
            };
            if r != ERROR_SUCCESS {
                break;
            }
            // REG_SZ (1) or REG_EXPAND_SZ (2).
            if ty == 1 || ty == 2 {
                let w: Vec<u16> = data[..cb as usize].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let s = String::from_utf16_lossy(&w).trim_end_matches('\0').to_owned();
                v.push((String::from_utf16_lossy(&name[..n as usize]), s));
            }
        }
        v
    }

    fn string(root: HKEY, path: &str, value: Option<&str>) -> Option<String> {
        let mut buf = vec![0u16; 2048];
        let mut cb = (buf.len() * 2) as u32;
        let v = value.map(HSTRING::from);
        let r = unsafe {
            RegGetValueW(
                root,
                &HSTRING::from(path),
                v.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut cb),
            )
        };
        if r != ERROR_SUCCESS {
            return None;
        }
        let n = (cb as usize / 2).saturating_sub(1);
        let s = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
        let s = s.trim_end_matches('\0').trim().to_owned();
        (!s.is_empty()).then(|| expand(&s))
    }

    fn expand(s: &str) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(a) = rest.find('%') {
            out.push_str(&rest[..a]);
            let after = &rest[a + 1..];
            match after.find('%') {
                Some(b) => {
                    let var = &after[..b];
                    out.push_str(&std::env::var(var).unwrap_or_else(|_| format!("%{var}%")));
                    rest = &after[b + 1..];
                }
                None => {
                    out.push_str(&rest[a..]);
                    rest = "";
                }
            }
        }
        out.push_str(rest);
        out
    }

    pub fn registered() -> Vec<(String, PathBuf)> {
        let mut out = Vec::new();
        // Navigation-pane folders (MEGA, Dropbox, OneDrive, Google Drive, ...).
        const NS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Desktop\NameSpace";
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            let Some(k) = open(root, NS) else { continue };
            for clsid in subkeys(&k) {
                let cls = format!(r"Software\Classes\CLSID\{clsid}");
                let Some(target) = string(HKEY_CURRENT_USER, &format!(r"{cls}\Instance\InitPropertyBag"), Some("TargetFolderPath"))
                    .or_else(|| string(HKEY_LOCAL_MACHINE, &format!(r"{cls}\Instance\InitPropertyBag"), Some("TargetFolderPath")))
                else {
                    continue;
                };
                let name = string(HKEY_CURRENT_USER, &cls, None)
                    .or_else(|| string(root, &format!(r"{NS}\{clsid}"), None))
                    .filter(|n| !n.starts_with('@'))
                    .unwrap_or_else(|| PathBuf::from(&target).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                out.push((name, PathBuf::from(target)));
            }
        }
        // Cloud-files sync roots: "Provider!SID!Account" keys.
        const SRM: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager";
        if let Some(k) = open(HKEY_LOCAL_MACHINE, SRM) {
            for id in subkeys(&k) {
                let provider = id.split('!').next().unwrap_or(&id).to_owned();
                let name = string(HKEY_LOCAL_MACHINE, &format!(r"{SRM}\{id}"), Some("DisplayNameResource"))
                    .filter(|n| !n.starts_with('@'))
                    .unwrap_or(provider);
                if let Some(u) = open(HKEY_LOCAL_MACHINE, &format!(r"{SRM}\{id}\UserSyncRoots")) {
                    for (_sid, path) in values(&u) {
                        out.push((name.clone(), PathBuf::from(path)));
                    }
                }
            }
        }
        out
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::PathBuf;
    pub fn registered() -> Vec<(String, PathBuf)> {
        Vec::new()
    }
}
