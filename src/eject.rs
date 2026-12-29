//! Safe removal of USB drives, memory cards and discs: everything is written
//! out, nothing on the drive is open any more, then the device lets go of it.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long to wait for programs (and ourselves) to close what they have open.
const PATIENCE: Duration = Duration::from_secs(5);

/// The drives that leave together with `root`, itself first: the others on the
/// same stick or in the same case. Empty when it can't be ejected. Looks at
/// the devices, so not for the UI thread.
pub fn together(root: &Path) -> Vec<PathBuf> {
    let mut all = imp::together(root);
    if let Some(k) = all.iter().position(|p| p == root) {
        all.swap(0, k);
        all
    } else {
        Vec::new()
    }
}

/// Eject drives that [`together`] named. `stop` is asked while waiting.
pub fn eject(roots: &[PathBuf], stop: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
    if roots.is_empty() {
        return Err(io::Error::from(io::ErrorKind::NotFound));
    }
    imp::eject(roots, stop)
}

/// Something has files open there; `who`, if the system told.
fn in_use(who: Option<&str>) -> io::Error {
    let text = match who {
        Some(who) => trf!("it is still in use by {who}. Close it there, then try again"),
        None => tr!("something on it is still open. Close the files and programs that use it, then try again").to_owned(),
    };
    io::Error::new(io::ErrorKind::ResourceBusy, text)
}

fn is_in_use(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::ResourceBusy
}

/// Again and again while the drive is in use, until patience runs out.
fn patiently(stop: &dyn Fn() -> io::Result<()>, mut act: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let start = Instant::now();
    loop {
        stop()?;
        match act() {
            Err(e) if is_in_use(&e) && start.elapsed() < PATIENCE => std::thread::sleep(Duration::from_millis(300)),
            r => return r,
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::health::imp::{Handle, control, disks_of, open, u32_at, words};
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::Devices::DeviceAndDriverInstallation::*;
    use windows::Win32::Devices::Properties::{DEVPKEY_Device_InstanceId, DEVPROPTYPE};
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::GUID_DEVINTERFACE_DISK;
    use windows::core::PCWSTR;

    const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
    const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
    const IOCTL_STORAGE_MEDIA_REMOVAL: u32 = 0x002D_4804;
    const IOCTL_STORAGE_EJECT_MEDIA: u32 = 0x002D_4808;

    const READ: u32 = 0x8000_0000;
    const READ_WRITE: u32 = 0xC000_0000;

    const REMOVABLE: u32 = 2;
    const FIXED: u32 = 3;
    const DISC: u32 = 5;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn kind(root: &Path) -> u32 {
        let w: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: the name ends in 0.
        unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) }
    }

    /// The drive Windows runs from.
    fn is_system(root: &Path) -> bool {
        std::env::var("SystemDrive").is_ok_and(|d| root.to_string_lossy().to_lowercase().starts_with(&d.to_lowercase()))
    }

    /// The disk is on a cable (USB, FireWire), not built in.
    fn is_external(disk: u32) -> bool {
        // STORAGE_DEVICE_DESCRIPTOR: the bus is at byte 28.
        let bus = open(&wide(&format!(r"\\.\PhysicalDrive{disk}")), 0)
            .ok()
            .and_then(|h| control(&h, IOCTL_STORAGE_QUERY_PROPERTY, &words(&[0, 0, 0]), 1024))
            .and_then(|b| u32_at(&b, 28));
        matches!(bus, Some(4 | 7))
    }

    /// Letters of sticks, cards and disks.
    fn letters() -> Vec<PathBuf> {
        crate::fs::drives_where(|k| k == REMOVABLE || k == FIXED)
    }

    pub fn together(root: &Path) -> Vec<PathBuf> {
        if is_system(root) {
            return Vec::new();
        }
        match kind(root) {
            DISC => vec![root.to_path_buf()],
            REMOVABLE => {
                let mine = disks_of(root).unwrap_or_default();
                let shared = |p: &PathBuf| disks_of(p).is_some_and(|d| d.iter().any(|n| mine.contains(n)));
                letters().into_iter().filter(|p| p == root || shared(p)).collect()
            }
            FIXED => {
                let Some(&[disk]) = disks_of(root).as_deref() else { return Vec::new() };
                if !is_external(disk) {
                    return Vec::new();
                }
                let v = device_of(disk).map(on_device).unwrap_or_default();
                // Windows must not go with it.
                if v.iter().any(|p| is_system(p)) { Vec::new() } else { v }
            }
            _ => Vec::new(),
        }
    }

    pub fn eject(roots: &[PathBuf], stop: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
        let root = &roots[0];
        if kind(root) == FIXED {
            let disk = disks_of(root).and_then(|d| d.first().copied());
            let device = disk.and_then(device_of).ok_or(io::ErrorKind::NotFound)?;
            return patiently(stop, || remove(device));
        }
        // Found out before the card is gone. A card reader holds more than
        // this card, and must stay.
        let device = disks_of(root).and_then(|d| device_of(*d.first()?)).filter(|d| {
            let on = on_device(*d);
            !on.is_empty() && on.iter().all(|p| roots.contains(p))
        });
        match (eject_media(roots, stop), device) {
            (Ok(()), _) => Ok(()),
            // Not every stick knows how to eject; it can be switched off.
            (Err(e), Some(d)) if !is_in_use(&e) && stop().is_ok() => patiently(stop, || remove(d)),
            (r, _) => r,
        }
    }

    fn tell(h: &Handle, code: u32, ask: &[u8]) -> io::Result<()> {
        let mut got = 0u32;
        // SAFETY: the buffer and its size match and outlive the call.
        unsafe { DeviceIoControl(h.0, code, (!ask.is_empty()).then_some(ask.as_ptr().cast()), ask.len() as u32, None, 0, Some(&mut got), None) }
            .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xffff))
    }

    /// As File Explorer does it: lock the volumes (nothing is open, everything
    /// is written), take them down, eject. The locks end with the handles.
    fn eject_media(roots: &[PathBuf], stop: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
        let mut locked = Vec::new();
        for r in roots {
            let letter = r.to_string_lossy();
            let name = wide(&format!(r"\\.\{}", letter.trim_end_matches('\\')));
            let h = open(&name, if kind(r) == DISC { READ } else { READ_WRITE })?;
            patiently(stop, || tell(&h, FSCTL_LOCK_VOLUME, &[]).map_err(|_| in_use(None)))?;
            locked.push(h);
        }
        for h in &locked {
            tell(h, FSCTL_DISMOUNT_VOLUME, &[])?;
        }
        let _ = tell(&locked[0], IOCTL_STORAGE_MEDIA_REMOVAL, &[0]);
        tell(&locked[0], IOCTL_STORAGE_EJECT_MEDIA, &[])
    }

    /// The drives that hang on this device.
    fn on_device(device: u32) -> Vec<PathBuf> {
        letters()
            .into_iter()
            .filter(|p| disks_of(p).is_some_and(|d| d.iter().any(|n| device_of(*n) == Some(device))))
            .collect()
    }

    /// What is plugged in and holds this disk: the stick, the case, the reader.
    fn device_of(disk: u32) -> Option<u32> {
        let id = instance_of(disk)?;
        let mut node = 0u32;
        // SAFETY: the name ends in 0; the numbers are written to locals.
        unsafe {
            if CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
                return None;
            }
            let mut nearest = None;
            for _ in 0..3 {
                let mut up = 0u32;
                if CM_Get_Parent(&mut up, node, 0) != CR_SUCCESS {
                    break;
                }
                node = up;
                nearest = nearest.or(Some(up));
                let (mut caps, mut len) = (0u32, 4u32);
                let r = CM_Get_DevNode_Registry_PropertyW(node, CM_DRP_CAPABILITIES, None, Some((&raw mut caps).cast()), &mut len, 0);
                if r == CR_SUCCESS && caps & CM_DEVCAP_REMOVABLE.0 != 0 {
                    return Some(node);
                }
            }
            nearest
        }
    }

    /// The name Windows has for the device of a disk, with a 0 at the end.
    fn instance_of(disk: u32) -> Option<Vec<u16>> {
        // SAFETY: the buffers and their sizes match, the names end in 0.
        unsafe {
            let mut len = 0u32;
            let present = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
            if CM_Get_Device_Interface_List_SizeW(&mut len, &GUID_DEVINTERFACE_DISK, PCWSTR::null(), present) != CR_SUCCESS {
                return None;
            }
            let mut list = vec![0u16; len as usize + 1];
            if CM_Get_Device_Interface_ListW(&GUID_DEVINTERFACE_DISK, PCWSTR::null(), &mut list, present) != CR_SUCCESS {
                return None;
            }
            for name in list.split_inclusive(|c| *c == 0).filter(|n| n.len() > 1 && n.ends_with(&[0])) {
                // STORAGE_DEVICE_NUMBER: the kind of device, its number, the partition.
                let number = open(name, 0).ok().and_then(|h| u32_at(&control(&h, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], 12)?, 4));
                if number != Some(disk) {
                    continue;
                }
                let mut id = vec![0u16; 512];
                let (mut kind, mut size) = (DEVPROPTYPE(0), 1022u32);
                let r = CM_Get_Device_Interface_PropertyW(
                    PCWSTR(name.as_ptr()),
                    &DEVPKEY_Device_InstanceId,
                    &mut kind,
                    Some(id.as_mut_ptr().cast()),
                    &mut size,
                    0,
                );
                return (r == CR_SUCCESS).then_some(id);
            }
        }
        None
    }

    /// "Safely remove": Windows asks everyone to let go, then switches it off.
    fn remove(device: u32) -> io::Result<()> {
        let mut why = PNP_VetoTypeUnknown;
        let mut who = [0u16; 260];
        // SAFETY: both are written to locals. As they are given, Windows
        // shows no message of its own.
        let r = unsafe { CM_Request_Device_EjectW(device, Some(&mut why), Some(&mut who), 0) };
        if r == CR_SUCCESS {
            return Ok(());
        }
        if r != CR_REMOVE_VETOED {
            return Err(io::Error::other(trf!("Windows refused (code {})", r.0)));
        }
        let end = who.iter().position(|c| *c == 0).unwrap_or(who.len());
        let who = String::from_utf16_lossy(&who[..end]);
        match why {
            PNP_VetoAlreadyRemoved => Ok(()),
            PNP_VetoInsufficientRights => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            PNP_VetoWindowsApp | PNP_VetoWindowsService if !who.trim().is_empty() => Err(in_use(Some(who.trim()))),
            _ => Err(in_use(None)),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// On whatever disk the tests run: its device is found, and Windows'
        /// own drive is never offered.
        #[test]
        fn the_system_drive_stays() {
            let c = Path::new(r"C:\");
            assert!(is_system(c) && together(c).is_empty());
            let disk = disks_of(c).unwrap()[0];
            let id = instance_of(disk).expect("the disk has a device");
            println!("{} {:?}", String::from_utf16_lossy(&id).trim_end_matches('\0'), device_of(disk));
            assert!(device_of(disk).is_some_and(|d| on_device(d).iter().any(|p| p == c)));
            for p in crate::fs::drives_where(|_| true) {
                println!("{}: {} {:?}", p.display(), kind(&p), super::super::together(&p));
            }
        }

        /// Drives made for this, see packaging/windows/test-eject.ps1.
        #[test]
        #[ignore = "CB_EJECT_DISK and CB_EJECT_DISC name drives that may be taken down"]
        fn an_open_file_keeps_it() {
            let go = || Ok(());
            let disk = [PathBuf::from(std::env::var("CB_EJECT_DISK").unwrap())];
            let open_file = std::fs::File::create(disk[0].join("open.txt")).unwrap();
            let e = eject_media(&disk, &go).unwrap_err();
            assert!(is_in_use(&e), "{e}");
            drop(open_file);
            // It can be locked now. It has no media to eject, which is fine.
            let r = eject_media(&disk, &go);
            println!("disk: {r:?}");
            assert!(!r.is_err_and(|e| is_in_use(&e)));

            let disc = PathBuf::from(std::env::var("CB_EJECT_DISC").unwrap());
            assert!(std::fs::read_dir(&disc).is_ok());
            let roots = super::super::together(&disc);
            assert_eq!(roots, [disc.clone()]);
            super::super::eject(&roots, &go).unwrap();
            assert!(std::fs::read_dir(&disc).is_err(), "the disc is gone");
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use crate::health::disks_under;
    use crate::linux::{device_of, is_removable_mount, mounts};
    use std::collections::HashMap;
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    const UDISKS: &str = "org.freedesktop.UDisks2";
    const BLOCK: &str = "org.freedesktop.UDisks2.Block";
    const DRIVE: &str = "org.freedesktop.UDisks2.Drive";

    fn sys() -> &'static Path {
        Path::new("/sys/class/block")
    }

    fn is_usb(disk: &str) -> bool {
        std::fs::canonicalize(sys().join(disk)).is_ok_and(|p| p.components().any(|c| c.as_os_str().to_string_lossy().starts_with("usb")))
    }

    pub fn together(root: &Path) -> Vec<PathBuf> {
        let disks = |p: &Path| device_of(p).map(|d| disks_under(sys(), &d)).unwrap_or_default();
        let mine = disks(root);
        // The disk Linux runs from stays.
        if mine.is_empty() || !(is_removable_mount(root) || mine.iter().any(|d| is_usb(d))) || disks(Path::new("/")).iter().any(|d| mine.contains(d)) {
            return Vec::new();
        }
        mounts().into_iter().map(|m| m.path).filter(|p| p != Path::new("/") && disks(p).iter().any(|d| mine.contains(d))).collect()
    }

    pub(super) fn block(name: &str) -> String {
        // As udisks2 names its objects: "dm-0" is "dm_2d0".
        let mut s = String::from("/org/freedesktop/UDisks2/block_devices/");
        for b in name.bytes() {
            if b.is_ascii_alphanumeric() { s.push(b as char) } else { s.push_str(&format!("_{b:02x}")) }
        }
        s
    }

    fn call(conn: &Connection, path: &str, interface: &str, method: &str) -> zbus::Result<()> {
        let none: HashMap<&str, Value> = HashMap::new();
        Proxy::new(conn, UDISKS, path, interface)?.call_method(method, &(none,)).map(|_| ())
    }

    fn get<T: TryFrom<OwnedValue>>(conn: &Connection, path: &str, interface: &str, name: &str) -> Option<T> {
        let p = Proxy::new(conn, UDISKS, path, "org.freedesktop.DBus.Properties").ok()?;
        let v: OwnedValue = p.call("Get", &(interface, name)).ok()?;
        T::try_from(v).ok()
    }

    /// The other object a block device names, if any.
    fn object(conn: &Connection, path: &str, name: &str) -> Option<String> {
        let p: OwnedObjectPath = get(conn, path, BLOCK, name)?;
        Some(p.as_str().to_owned()).filter(|p| p != "/")
    }

    fn explain(e: zbus::Error) -> io::Error {
        let zbus::Error::MethodError(name, text, _) = &e else { return io::Error::other(e.to_string()) };
        match name.as_str().rsplit('.').next().unwrap_or_default() {
            "DeviceBusy" => in_use(None),
            "ServiceUnknown" => io::Error::other(tr!("the system service for drives (udisks2) isn't running")),
            _ => io::Error::other(text.clone().unwrap_or_else(|| name.to_string())),
        }
    }

    fn already(e: &zbus::Error, what: &str) -> bool {
        matches!(e, zbus::Error::MethodError(n, ..) if n.as_str().ends_with(what))
    }

    pub fn eject(roots: &[PathBuf], stop: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
        let conn = Connection::system().map_err(|e| io::Error::other(e.to_string()))?;
        // Found out before they are gone.
        let on: Vec<(String, Vec<String>)> =
            roots.iter().filter_map(|r| device_of(r)).map(|d| (block(&d), disks_under(sys(), &d))).collect();
        if on.is_empty() {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        eject_blocks(&conn, &on, stop)
    }

    /// `on`: each volume with the disks it is on.
    pub(super) fn eject_blocks(conn: &Connection, on: &[(String, Vec<String>)], stop: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
        for (volume, _) in on {
            patiently(stop, || match call(conn, volume, "org.freedesktop.UDisks2.Filesystem", "Unmount") {
                Err(e) if !already(&e, ".NotMounted") => Err(explain(e)),
                _ => Ok(()),
            })?;
            // An encrypted one is locked again.
            if let Some(outer) = object(conn, volume, "CryptoBackingDevice") {
                call(conn, &outer, "org.freedesktop.UDisks2.Encrypted", "Lock").map_err(explain)?;
            }
        }
        let mut drives: Vec<String> = on.iter().flat_map(|o| &o.1).filter_map(|d| object(conn, &block(d), "Drive")).collect();
        drives.sort();
        drives.dedup();
        for d in drives {
            let is = |name: &str| get::<bool>(conn, &d, DRIVE, name).unwrap_or(false);
            // Switching a card reader off would take it away until it is
            // plugged in again, so only what has no exchangeable media.
            let how = if is("Ejectable") {
                "Eject"
            } else if is("CanPowerOff") && !is("MediaRemovable") {
                "PowerOff"
            } else {
                continue;
            };
            // Nothing is mounted any more, so it is safe even if the device
            // doesn't know how. Not so if another part of it is in use.
            if let Err(e) = call(conn, &d, DRIVE, how).map_err(explain)
                && is_in_use(&e)
            {
                return Err(e);
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn names_and_what_stays() {
            assert!(block("sdb1").ends_with("/block_devices/sdb1"));
            assert!(block("dm-0").ends_with("/dm_2d0"));
            assert!(super::super::together(Path::new("/")).is_empty());
            assert!(super::super::together(&std::env::temp_dir()).is_empty());
            assert!(super::super::eject(&[], &|| Ok(())).is_err());
        }

        /// Against a stand-in for udisks2: see the pull request that added this.
        #[test]
        #[ignore = "needs a udisks2 on the system bus; CB_EJECT is volume:disk,…"]
        fn asks_udisks() {
            let conn = Connection::system().unwrap();
            let on: Vec<(String, Vec<String>)> = std::env::var("CB_EJECT")
                .unwrap()
                .split(',')
                .map(|s| s.split_once(':').unwrap())
                .map(|(v, d)| (block(v), vec![d.to_owned()]))
                .collect();
            println!("result: {:?}", eject_blocks(&conn, &on, &|| Ok(())).map_err(|e| e.to_string()));
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::*;

    pub fn together(_root: &Path) -> Vec<PathBuf> {
        Vec::new()
    }

    pub fn eject(_roots: &[PathBuf], _stop: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_only_while_it_is_in_use() {
        let mut n = 0;
        let r = patiently(&|| Ok(()), || {
            n += 1;
            if n < 3 { Err(in_use(None)) } else { Ok(()) }
        });
        assert!(r.is_ok() && n == 3);
        let mut n = 0;
        let r = patiently(&|| Ok(()), || {
            n += 1;
            Err(io::Error::other("broken"))
        });
        assert!(r.is_err() && n == 1);
        // Cancelled: not even tried.
        assert!(patiently(&|| Err(io::Error::other("cancelled")), || panic!()).is_err());
    }
}
