//! How a disk is doing, by its own account (SMART): whether it expects to
//! fail, damaged spots, wear, temperature and age.
//!
//! Everything here only reads. On Windows the disk is asked directly; internal
//! disks usually answer without administrator rights, most external ones only
//! with them (see `Helper::disk_health`). On Linux the answers come from
//! udisks2, the service GNOME Disks uses, which needs no rights at all.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use crossbeam_channel::{Receiver, Sender, unbounded};
use serde::{Deserialize, Serialize};

/// What a disk says about itself. `None` where it says nothing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    /// The disk's own verdict: it expects to fail soon.
    pub failing: Option<bool>,
    /// The "critical warning" bits of an NVMe disk.
    pub warnings: u8,
    pub celsius: Option<i32>,
    pub hours: Option<u64>,
    pub starts: Option<u64>,
    pub written: Option<u64>,
    /// Percent of the rated life used up; can go past 100.
    pub life_used: Option<u32>,
    /// Damaged spots, replaced by spare ones or waiting for that.
    pub bad_sectors: Option<u64>,
    /// Times an NVMe disk could not give back what was stored.
    pub data_errors: Option<u64>,
}

/// NVMe critical warning bits.
const SPARE_LOW: u8 = 1;
const TOO_HOT: u8 = 2;
const UNRELIABLE: u8 = 4;
const READ_ONLY: u8 = 8;
const POWER_LOSS: u8 = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Hard,
    Ssd,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Disk {
    /// Windows' number for it.
    pub number: u32,
    pub model: String,
    pub kind: Kind,
    pub usb: bool,
    pub size: u64,
    pub reading: Option<Reading>,
    /// An administrator may get more out of it.
    pub ask_admin: bool,
}

/// Worst last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    Unknown,
    Good,
    Watch,
    Bad,
}

/// Why a verdict is not "Good".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Failing,
    Unreliable,
    ReadOnly,
    SpareLow,
    BadSectors(u64),
    DataErrors(u64),
    WornOut,
    PowerLoss,
    Hot,
}

impl Reason {
    fn verdict(self) -> Verdict {
        match self {
            Reason::Failing | Reason::Unreliable | Reason::ReadOnly | Reason::SpareLow => Verdict::Bad,
            _ => Verdict::Watch,
        }
    }
}

impl Reading {
    /// Whether there is anything in it at all.
    fn says_something(&self) -> bool {
        *self != Reading::default()
    }

    pub fn reasons(&self, kind: Kind) -> Vec<Reason> {
        let mut out = Vec::new();
        let bit = |b: u8| self.warnings & b != 0;
        // Hard disks suffer from heat much earlier.
        let hot = if kind == Kind::Hard { 55 } else { 70 };
        if self.failing == Some(true) {
            out.push(Reason::Failing);
        }
        if bit(UNRELIABLE) {
            out.push(Reason::Unreliable);
        }
        if bit(READ_ONLY) {
            out.push(Reason::ReadOnly);
        }
        if bit(SPARE_LOW) {
            out.push(Reason::SpareLow);
        }
        if let Some(n) = self.bad_sectors.filter(|n| *n > 0) {
            out.push(Reason::BadSectors(n));
        }
        if let Some(n) = self.data_errors.filter(|n| *n > 0) {
            out.push(Reason::DataErrors(n));
        }
        if self.life_used.is_some_and(|p| p >= 100) {
            out.push(Reason::WornOut);
        }
        if bit(POWER_LOSS) {
            out.push(Reason::PowerLoss);
        }
        if bit(TOO_HOT) || self.celsius.is_some_and(|c| c >= hot) {
            out.push(Reason::Hot);
        }
        out
    }
}

impl Disk {
    pub fn reasons(&self) -> Vec<Reason> {
        self.reading.as_ref().map(|r| r.reasons(self.kind)).unwrap_or_default()
    }

    pub fn verdict(&self) -> Verdict {
        match &self.reading {
            None => Verdict::Unknown,
            // A disk that gives some numbers but no verdict of its own, and
            // none that tell damage, has not said that it is fine.
            Some(r) => match r.reasons(self.kind).into_iter().map(Reason::verdict).max() {
                Some(v) => v,
                None if r.failing.is_some() || r.bad_sectors.is_some() || r.data_errors.is_some() => Verdict::Good,
                None => Verdict::Unknown,
            },
        }
    }
}

/// Why there is no disk to report on.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// A network drive, a virtual one, or a disk that can't be told.
    NoDisk,
    /// udisks2 doesn't run (Linux).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    NoService,
    /// The administrator helper failed.
    Helper(String),
}

/// The disks behind one drive: usually one, more for drives that span several.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub disks: Vec<Disk>,
    pub problem: Option<Problem>,
}

impl Report {
    pub fn verdict(&self) -> Verdict {
        self.disks.iter().map(Disk::verdict).max().unwrap_or(Verdict::Unknown)
    }

    pub fn ask_admin(&self) -> bool {
        self.disks.iter().any(|d| d.ask_admin)
    }
}

/// The reports so far. Disks are asked only when the user wants to know, and
/// off the UI thread: a sleeping disk takes seconds to answer.
pub struct Health {
    reports: HashMap<PathBuf, Report>,
    busy: HashSet<PathBuf>,
    tx: Sender<(PathBuf, Option<Report>)>,
    rx: Receiver<(PathBuf, Option<Report>)>,
    ctx: egui::Context,
}

impl Health {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = unbounded();
        Self { reports: HashMap::new(), busy: HashSet::new(), tx, rx, ctx }
    }

    pub fn poll(&mut self) {
        while let Ok((root, r)) = self.rx.try_recv() {
            self.busy.remove(&root);
            if let Some(r) = r {
                self.reports.insert(root, r);
            }
        }
    }

    pub fn get(&self, root: &Path) -> Option<&Report> {
        self.reports.get(root)
    }

    pub fn busy(&self, root: &Path) -> bool {
        self.busy.contains(root)
    }

    /// Ask the disks behind `root`; as administrator, those that need it.
    pub fn check(&mut self, root: &Path, admin: bool) {
        if !self.busy.insert(root.to_path_buf()) {
            return;
        }
        let (tx, ctx, path) = (self.tx.clone(), self.ctx.clone(), root.to_path_buf());
        let before = self.reports.get(root).cloned().filter(|_| admin);
        let started = std::thread::Builder::new().name("disk-health".into()).spawn(move || {
            let r = match before {
                Some(b) => ask_as_admin(b),
                None => Some(read(&path)),
            };
            let _ = tx.send((path, r));
            ctx.request_repaint();
        });
        if started.is_err() {
            self.busy.remove(root);
        }
    }
}

/// `None` when the user said No to the administrator prompt.
fn ask_as_admin(mut report: Report) -> Option<Report> {
    report.problem = None;
    let mut helper = match crate::elevate::Helper::start() {
        Ok(h) => h,
        Err(e) if crate::elevate::is_declined(&e) => return None,
        Err(e) => {
            report.problem = Some(Problem::Helper(e.to_string()));
            return Some(report);
        }
    };
    for d in report.disks.iter_mut().filter(|d| d.ask_admin) {
        match helper.disk_health(d.number) {
            Ok(new) => *d = Disk { ask_admin: false, ..new },
            Err(e) => report.problem = Some(Problem::Helper(e.to_string())),
        }
    }
    Some(report)
}

/// The disks behind the drive that holds `path`.
fn read(path: &Path) -> Report {
    if let Ok(v) = std::env::var("CIRCLEBACK_FAKE_HEALTH") {
        return fake(&v);
    }
    imp::read(path)
}

/// One disk, asked with administrator rights: the helper's side.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn read_as_admin(number: u32) -> io::Result<Disk> {
    imp::read_as_admin(number)
}

/// Made-up disks for screenshots: "good", "watch", "bad", "admin".
fn fake(which: &str) -> Report {
    let disk = Disk {
        model: "Samsung SSD 990 PRO 1TB".into(),
        kind: Kind::Ssd,
        size: 1_000_204_886_016,
        reading: Some(Reading {
            failing: Some(false),
            celsius: Some(41),
            hours: Some(5321),
            starts: Some(812),
            written: Some(23_400_000_000_000),
            life_used: Some(4),
            data_errors: Some(0),
            ..Reading::default()
        }),
        ..Disk::default()
    };
    let hard = |failing, bad| Disk {
        model: "WDC WD40EZRZ-00GXCB0".into(),
        kind: Kind::Hard,
        size: 4_000_787_030_016,
        reading: Some(Reading {
            failing: Some(failing),
            celsius: Some(38),
            hours: Some(41_207),
            starts: Some(2310),
            bad_sectors: Some(bad),
            ..Reading::default()
        }),
        ..Disk::default()
    };
    let disk = match which {
        "watch" => hard(false, 24),
        "bad" => hard(true, 1893),
        "admin" => Disk { model: "Seagate Expansion".into(), usb: true, reading: None, ask_admin: true, ..hard(false, 0) },
        _ => disk,
    };
    Report { disks: vec![disk], problem: None }
}

/// The SMART / health log page of an NVMe disk (512 bytes).
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_nvme(log: &[u8]) -> Option<Reading> {
    if log.len() < 512 {
        return None;
    }
    // 16-byte counters; the upper half is never used in practice.
    let big = |at: usize| u64::from_le_bytes(log[at..at + 8].try_into().expect("8 bytes"));
    let kelvin = i32::from(u16::from_le_bytes([log[1], log[2]]));
    // Every disk has a temperature. Without one this is an empty answer.
    if !(200..500).contains(&kelvin) {
        return None;
    }
    Some(Reading {
        failing: None,
        warnings: log[0],
        celsius: Some(kelvin - 273),
        hours: Some(big(128)),
        starts: Some(big(112)),
        // In thousands of 512-byte blocks.
        written: Some(big(48).saturating_mul(512_000)),
        life_used: Some(u32::from(log[5])),
        bad_sectors: None,
        data_errors: Some(big(160)),
    })
}

#[derive(Clone, Copy, Debug)]
struct Attr {
    id: u8,
    value: u8,
    raw: u64,
}

/// The attribute table of a SATA disk (SMART READ DATA, 512 bytes), if it is one.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_attrs(data: &[u8]) -> Option<Vec<Attr>> {
    let data = data.get(..512)?;
    // The bytes add up to 0, which an empty answer does as well.
    if data.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != 0 {
        return None;
    }
    let v: Vec<Attr> = data[2..362]
        .chunks_exact(12)
        .filter(|a| a[0] != 0)
        .map(|a| Attr { id: a[0], value: a[3], raw: a[5..11].iter().rev().fold(0, |n, b| n << 8 | u64::from(*b)) })
        .collect();
    (!v.is_empty()).then_some(v)
}

/// Whether an attribute that foretells failure is at its limit
/// (SMART READ THRESHOLDS, 512 bytes).
#[cfg_attr(not(windows), allow(dead_code))]
fn past_threshold(data: &[u8], limits: &[u8]) -> Option<bool> {
    let (data, limits) = (data.get(..512)?, limits.get(..512)?);
    if limits.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != 0 || limits[2..362].iter().all(|b| *b == 0) {
        return None;
    }
    Some(data[2..362].chunks_exact(12).filter(|a| a[0] != 0).any(|a| {
        let foretells = a[1] & 1 != 0;
        let limit = limits[2..362].chunks_exact(12).find(|l| l[0] == a[0]).map_or(0, |l| l[1]);
        foretells && limit != 0 && a[3] != 0 && a[3] <= limit
    }))
}

/// What the attributes mean. Their use differs between makers, so only the
/// ones that are read the same way everywhere are used, and wear by maker.
fn from_attrs(attrs: &[Attr], model: &str) -> Reading {
    let get = |id: u8| attrs.iter().find(|a| a.id == id);
    let raw = |id: u8| get(id).map(|a| a.raw);
    // 5: replaced, 197: waiting to be. Above the count itself, some disks
    // keep other numbers in the same field.
    let replaced = raw(5).map(|r| r & 0xffff);
    let waiting = raw(197).map(|r| r & 0xffff_ffff);
    let model = model.to_ascii_uppercase();
    let wear = [("SAMSUNG", 177), ("CT", 202), ("CRUCIAL", 202), ("MICRON", 202), ("KINGSTON", 231), ("INTEL", 233)]
        .iter()
        .find(|(m, _)| model.starts_with(m))
        .and_then(|(_, id)| get(*id))
        .filter(|a| (1..=100).contains(&a.value));
    Reading {
        // The lowest byte; the others hold the lowest and highest ever.
        celsius: raw(194).or(raw(190)).map(|r| (r & 0xff) as i32).filter(|c| (1..120).contains(c)),
        // Some disks count minutes or seconds: nothing ran for 40 years.
        hours: raw(9).map(|r| r & 0xff_ffff).filter(|h| *h < 350_000),
        starts: raw(12).map(|r| r & 0xffff_ffff),
        life_used: wear.map(|a| 100 - u32::from(a.value)),
        bad_sectors: match (replaced, waiting) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
        },
        ..Reading::default()
    }
}

#[cfg(target_os = "linux")]
pub(crate) use imp::disks_under;

/// Also used for ejecting.
#[cfg(windows)]
pub(crate) mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
        GetVolumeNameForVolumeMountPointW, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::core::PCWSTR;

    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const IOCTL_STORAGE_PREDICT_FAILURE: u32 = 0x002D_1100;
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
    const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
    const IOCTL_SCSI_PASS_THROUGH: u32 = 0x0004_D004;

    const USB: u32 = 7;

    pub(crate) struct Handle(pub(crate) HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: opened by `open`, closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// Without `rights` this needs no administrator.
    pub(crate) fn open(name: &[u16], rights: u32) -> io::Result<Handle> {
        // SAFETY: every caller's name ends in 0.
        unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                rights,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }
        .map(Handle)
        .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xffff))
    }

    /// What comes back, at most `len` bytes.
    pub(crate) fn control(h: &Handle, code: u32, ask: &[u8], len: usize) -> Option<Vec<u8>> {
        let mut out = vec![0u8; len];
        let mut got = 0u32;
        // SAFETY: the buffers and their sizes match and outlive the call.
        unsafe {
            DeviceIoControl(
                h.0,
                code,
                (!ask.is_empty()).then_some(ask.as_ptr() as *const c_void),
                ask.len() as u32,
                Some(out.as_mut_ptr() as *mut c_void),
                len as u32,
                Some(&mut got),
                None,
            )
        }
        .ok()?;
        out.truncate(got as usize);
        Some(out)
    }

    pub(crate) fn u32_at(b: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
    }

    pub(crate) fn words(w: &[u32]) -> Vec<u8> {
        w.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    /// The numbers of the disks a drive is on.
    pub(crate) fn disks_of(root: &Path) -> Option<Vec<u32>> {
        let w: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: the name ends in 0. 2 is removable, 3 fixed.
        if !matches!(unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) }, 2 | 3) {
            return None;
        }
        let mut name = [0u16; 64];
        // SAFETY: as above.
        unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(w.as_ptr()), &mut name) }.ok()?;
        // Without the last \ it is the volume, not its root folder.
        let end = name.iter().position(|&c| c == 0).filter(|&n| n > 0)?;
        name[end - 1] = 0;
        // VOLUME_DISK_EXTENTS: a count, then 24 bytes each from byte 8 on.
        let d = control(&open(&name, 0).ok()?, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], 8 + 24 * 32)?;
        let mut v: Vec<u32> = (0..u32_at(&d, 0)? as usize).filter_map(|i| u32_at(&d, 8 + 24 * i)).collect();
        v.sort_unstable();
        v.dedup();
        (!v.is_empty()).then_some(v)
    }

    pub fn read(path: &Path) -> Report {
        let disks: Vec<Disk> =
            disks_of(path).unwrap_or_default().into_iter().filter_map(|n| ask(n, false).ok()).collect();
        Report { problem: disks.is_empty().then_some(Problem::NoDisk), disks }
    }

    pub fn read_as_admin(number: u32) -> io::Result<Disk> {
        ask(number, true)
    }

    fn ask(number: u32, admin: bool) -> io::Result<Disk> {
        let name: Vec<u16> = format!(r"\\.\PhysicalDrive{number}").encode_utf16().chain(Some(0)).collect();
        const READ_WRITE: u32 = 0xC000_0000;
        let h = open(&name, if admin { READ_WRITE } else { 0 })?;
        let mut d = Disk { number, ..Disk::default() };
        let mut bus = 0;
        // STORAGE_DEVICE_DESCRIPTOR: maker and model are texts further on in it.
        if let Some(b) = control(&h, IOCTL_STORAGE_QUERY_PROPERTY, &words(&[0, 0, 0]), 1024) {
            let text = |at: usize| -> String {
                let from = u32_at(&b, at).unwrap_or(0) as usize;
                let t = b.get(from..).filter(|_| from > 0).unwrap_or_default();
                let n = t.iter().position(|&c| c == 0).unwrap_or(t.len());
                String::from_utf8_lossy(&t[..n]).trim().to_owned()
            };
            // For SATA and NVMe the maker is empty, or just says that.
            let maker = Some(text(12)).filter(|m| !matches!(m.as_str(), "" | "ATA" | "NVMe"));
            d.model = maker.into_iter().chain(Some(text(16))).collect::<Vec<_>>().join(" ").trim().to_owned();
            bus = u32_at(&b, 28).unwrap_or(0);
            d.usb = bus == USB;
        }
        // DEVICE_SEEK_PENALTY_DESCRIPTOR: a flag at byte 8.
        d.kind = match control(&h, IOCTL_STORAGE_QUERY_PROPERTY, &words(&[7, 0, 0]), 12).and_then(|b| b.get(8).copied()) {
            _ if bus == 17 => Kind::Ssd,
            Some(0) => Kind::Ssd,
            Some(_) => Kind::Hard,
            None => Kind::Unknown,
        };
        // DISK_GEOMETRY_EX: the size after 24 bytes of geometry.
        d.size = control(&h, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], 256)
            .and_then(|b| Some(u64::from_le_bytes(b.get(24..32)?.try_into().ok()?)))
            .unwrap_or(0);

        // Memory cards and virtual disks have nothing to say:
        // SD 12, MMC 13, virtual 14 and 15, storage pools 16.
        if (12..=16).contains(&bus) {
            return Ok(d);
        }
        d.reading = nvme(&h).or_else(|| sata(&h, &d.model, admin)).filter(Reading::says_something);
        // External disks answer only to commands that need an administrator.
        d.ask_admin = !admin && d.verdict() == Verdict::Unknown;
        Ok(d)
    }

    /// The health log, through Windows' own NVMe driver.
    fn nvme(h: &Handle) -> Option<Reading> {
        // STORAGE_PROPERTY_QUERY for the device's protocol data (50), with a
        // STORAGE_PROTOCOL_SPECIFIC_DATA: NVMe (3), log page (2), page 2.
        const DATA: usize = 40;
        let mut q = words(&[50, 0, 3, 2, 2, 0, DATA as u32, 512, 0, 0, 0, 0]);
        q.resize(8 + DATA + 512, 0);
        let b = control(h, IOCTL_STORAGE_QUERY_PROPERTY, &q, q.len())?;
        // The answer has the same layout, with version and size in front.
        let from = 8 + u32_at(&b, 8 + 16)? as usize;
        parse_nvme(b.get(from..from + 512)?)
    }

    fn sata(h: &Handle, model: &str, admin: bool) -> Option<Reading> {
        // STORAGE_PREDICT_FAILURE: the disk's verdict, then its SMART data.
        let told = control(h, IOCTL_STORAGE_PREDICT_FAILURE, &[], 516).filter(|b| b.len() >= 4);
        let verdict = told.as_ref().and_then(|b| u32_at(b, 0)).map(|v| v != 0);
        let attrs = told.as_ref().and_then(|b| parse_attrs(b.get(4..)?));
        if let Some(a) = attrs {
            return Some(Reading { failing: verdict, ..from_attrs(&a, model) });
        }
        if admin {
            if let Some(data) = smart(h, 0xD0) {
                if let Some(a) = parse_attrs(&data) {
                    let failing = smart(h, 0xD1).and_then(|limits| past_threshold(&data, &limits));
                    let failing = if verdict == Some(true) { verdict } else { failing };
                    return Some(Reading { failing, ..from_attrs(&a, model) });
                }
            }
        }
        // Some drivers say "no" for disks they know nothing about. Only a
        // "yes" counts without the numbers behind it.
        (verdict == Some(true)).then(|| Reading { failing: verdict, ..Reading::default() })
    }

    #[repr(C)]
    #[derive(Default)]
    struct ScsiPassThrough {
        length: u16,
        status: u8,
        path: u8,
        target: u8,
        lun: u8,
        cdb_length: u8,
        sense_length: u8,
        data_in: u8,
        data_length: u32,
        timeout: u32,
        data_offset: usize,
        sense_offset: u32,
        cdb: [u8; 16],
    }

    #[repr(C)]
    struct Smart {
        head: ScsiPassThrough,
        sense: [u8; 32],
        data: [u8; 512],
    }

    /// Read the SMART data (0xD0) or limits (0xD1) with a SATA command wrapped
    /// for USB ("ATA PASS-THROUGH (16)"), as most external cases take it.
    fn smart(h: &Handle, what: u8) -> Option<Vec<u8>> {
        let mut s = Smart {
            head: ScsiPassThrough {
                length: size_of::<ScsiPassThrough>() as u16,
                cdb_length: 16,
                sense_length: 32,
                data_in: 1,
                data_length: 512,
                timeout: 15,
                data_offset: std::mem::offset_of!(Smart, data),
                sense_offset: std::mem::offset_of!(Smart, sense) as u32,
                // Read one block; command B0 is SMART, with its key 4F C2.
                cdb: [0x85, 4 << 1, 0x0E, 0, what, 0, 1, 0, u8::from(what == 0xD1), 0, 0x4F, 0, 0xC2, 0, 0xB0, 0],
                ..ScsiPassThrough::default()
            },
            sense: [0; 32],
            data: [0; 512],
        };
        let size = size_of::<Smart>() as u32;
        let p = (&raw mut s).cast::<c_void>();
        let mut got = 0u32;
        // SAFETY: Windows reads and writes this one buffer of the size given.
        unsafe { DeviceIoControl(h.0, IOCTL_SCSI_PASS_THROUGH, Some(p), size, Some(p), size, Some(&mut got), None) }.ok()?;
        (s.head.status == 0 && s.data.iter().any(|b| *b != 0)).then(|| s.data.to_vec())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// On whatever disk the tests run: it is found, and asking is harmless.
        #[test]
        fn the_system_drive_is_on_a_disk() {
            assert_eq!(size_of::<ScsiPassThrough>(), if cfg!(target_pointer_width = "64") { 56 } else { 44 });
            let numbers = disks_of(Path::new(r"C:\")).expect("C: is on a disk");
            let r = read(Path::new(r"C:\"));
            println!("{r:#?}");
            assert_eq!(r.disks.len(), numbers.len());
            assert!(r.disks[0].size > 1 << 30, "size of the disk");
            assert!(!r.disks[0].model.is_empty());
            // The runner may or may not be an administrator.
            println!("{:#?}", read_as_admin(numbers[0]));
            assert_eq!(read(Path::new(r"\\nowhere\share\")).problem, Some(Problem::NoDisk));
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedObjectPath, OwnedValue};

    type Values = HashMap<String, OwnedValue>;

    const UDISKS: &str = "org.freedesktop.UDisks2";
    const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
    const ATA: &str = "org.freedesktop.UDisks2.Drive.Ata";
    const NVME: &str = "org.freedesktop.UDisks2.NVMe.Controller";

    pub fn read(path: &Path) -> Report {
        let names = crate::linux::device_of(path).map(|d| disks_under(Path::new("/sys/class/block"), &d)).unwrap_or_default();
        if names.is_empty() {
            return Report { problem: Some(Problem::NoDisk), ..Report::default() };
        }
        let conn = Connection::system().ok();
        let Some(conn) = conn.filter(|c| Proxy::new(c, UDISKS, "/org/freedesktop/UDisks2/Manager", "org.freedesktop.DBus.Peer")
            .and_then(|p| p.call_method("Ping", &()))
            .is_ok())
        else {
            return Report { problem: Some(Problem::NoService), ..Report::default() };
        };
        let disks: Vec<Disk> = names.iter().filter_map(|n| ask(&conn, n)).collect();
        Report { problem: disks.is_empty().then_some(Problem::NoDisk), disks }
    }

    #[allow(dead_code)]
    pub fn read_as_admin(_number: u32) -> io::Result<Disk> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    /// The whole disks a block device is on: through encryption and volume
    /// groups down to the partitions, and from those to their disk.
    pub(crate) fn disks_under(sys: &Path, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut todo = vec![name.to_owned()];
        while let Some(n) = todo.pop() {
            let Ok(mut dir) = std::fs::canonicalize(sys.join(&n)) else { continue };
            let below: Vec<String> = std::fs::read_dir(dir.join("slaves"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            if !below.is_empty() {
                todo.extend(below);
                continue;
            }
            if dir.join("partition").exists() {
                dir.pop();
            }
            let Some(disk) = dir.file_name().map(|d| d.to_string_lossy().into_owned()) else { continue };
            if !out.contains(&disk) {
                out.push(disk);
            }
        }
        out.sort();
        out
    }

    fn values(conn: &Connection, path: &str, interface: &str) -> Option<Values> {
        let p = Proxy::new(conn, UDISKS, path, "org.freedesktop.DBus.Properties").ok()?;
        p.call("GetAll", &(interface,)).ok()
    }

    fn take<T: TryFrom<OwnedValue>>(v: &mut Values, key: &str) -> Option<T> {
        T::try_from(v.remove(key)?).ok()
    }

    pub(super) fn ask(conn: &Connection, name: &str) -> Option<Disk> {
        let mut block = values(conn, &format!("/org/freedesktop/UDisks2/block_devices/{name}"), "org.freedesktop.UDisks2.Block")?;
        let at: OwnedObjectPath = take(&mut block, "Drive")?;
        // "/" stands for none, as for a disk image.
        if at.as_str() == "/" {
            return None;
        }
        let mut v = values(conn, at.as_str(), DRIVE)?;
        let text = |v: &mut Values, k: &str| take::<String>(v, k).unwrap_or_default();
        let (vendor, model) = (text(&mut v, "Vendor"), text(&mut v, "Model"));
        let mut d = Disk {
            model: format!("{vendor} {model}").trim().to_owned(),
            usb: text(&mut v, "ConnectionBus") == "usb",
            size: take(&mut v, "Size").unwrap_or(0),
            kind: match take::<i32>(&mut v, "RotationRate") {
                Some(0) => Kind::Ssd,
                Some(n) if n > 0 => Kind::Hard,
                _ => Kind::Unknown,
            },
            ..Disk::default()
        };
        d.reading = nvme(conn, at.as_str()).or_else(|| ata(conn, at.as_str(), &d.model)).filter(Reading::says_something);
        if name.starts_with("nvme") {
            d.kind = Kind::Ssd;
        }
        Some(d)
    }

    /// udisks looks every ten minutes; ask it to look now. If it may not,
    /// its last numbers do.
    fn update(conn: &Connection, path: &str, interface: &str) {
        if let Ok(p) = Proxy::new(conn, UDISKS, path, interface) {
            let _ = p.call_method("SmartUpdate", &(HashMap::<String, OwnedValue>::new(),));
        }
    }

    fn celsius(kelvin: f64) -> Option<i32> {
        (kelvin > 200.0).then(|| (kelvin - 273.15).round() as i32)
    }

    fn nvme(conn: &Connection, path: &str) -> Option<Reading> {
        values(conn, path, NVME).filter(|v| !v.is_empty())?;
        update(conn, path, NVME);
        let mut v = values(conn, path, NVME)?;
        if take::<u64>(&mut v, "SmartUpdated")? == 0 {
            return None;
        }
        let warnings = take::<Vec<String>>(&mut v, "SmartCriticalWarning").unwrap_or_default();
        let p = Proxy::new(conn, UDISKS, path, NVME).ok()?;
        let mut more: Values = p.call("SmartGetAttributes", &(HashMap::<String, OwnedValue>::new(),)).unwrap_or_default();
        Some(Reading {
            failing: Some(false).filter(|_| warnings.is_empty()),
            warnings: warnings.iter().fold(0, |b, w| {
                b | match w.as_str() {
                    "spare" => SPARE_LOW,
                    "temperature" => TOO_HOT,
                    "degraded" => UNRELIABLE,
                    "readonly" => READ_ONLY,
                    "volatile_mem" => POWER_LOSS,
                    _ => 0,
                }
            }),
            celsius: take::<u16>(&mut v, "SmartTemperature").and_then(|k| celsius(k.into())),
            hours: take::<u64>(&mut v, "SmartPowerOnHours").filter(|h| *h > 0),
            starts: take(&mut more, "power_cycles"),
            written: take(&mut more, "total_data_written"),
            life_used: take::<u8>(&mut more, "percent_used").map(u32::from),
            bad_sectors: None,
            data_errors: take(&mut more, "media_errors"),
        })
    }

    fn ata(conn: &Connection, path: &str, model: &str) -> Option<Reading> {
        let mut v = values(conn, path, ATA)?;
        if !take::<bool>(&mut v, "SmartSupported")? {
            return None;
        }
        update(conn, path, ATA);
        let mut v = values(conn, path, ATA)?;
        if take::<u64>(&mut v, "SmartUpdated")? == 0 {
            return None;
        }
        type Row = (u8, String, u16, i32, i32, i32, i64, i32, Values);
        let p = Proxy::new(conn, UDISKS, path, ATA).ok()?;
        let rows: Vec<Row> = p.call("SmartGetAttributes", &(HashMap::<String, OwnedValue>::new(),)).unwrap_or_default();
        // udisks has worked out the numbers already; only wear and starts
        // are taken from the table.
        let attrs: Vec<Attr> = rows
            .iter()
            .map(|r| Attr { id: r.0, value: r.3.clamp(0, 255) as u8, raw: r.6.max(0) as u64 })
            .collect();
        let table = from_attrs(&attrs, model);
        let at_limit = take::<i32>(&mut v, "SmartNumAttributesFailing").unwrap_or(0) > 0;
        Some(Reading {
            failing: Some(take::<bool>(&mut v, "SmartFailing").unwrap_or(false) || at_limit),
            celsius: take::<f64>(&mut v, "SmartTemperature").and_then(celsius),
            hours: take::<u64>(&mut v, "SmartPowerOnSeconds").map(|s| s / 3600).filter(|h| *h > 0),
            starts: table.starts,
            life_used: table.life_used,
            bad_sectors: take::<i64>(&mut v, "SmartNumBadSectors").and_then(|n| u64::try_from(n).ok()),
            ..Reading::default()
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn finds_the_disk_below_encryption_and_partitions() {
            let dir = std::env::temp_dir().join(format!("cb-health-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let (class, dev) = (dir.join("class"), dir.join("dev"));
            std::fs::create_dir_all(dev.join("nvme0n1/nvme0n1p3/slaves")).unwrap();
            std::fs::write(dev.join("nvme0n1/nvme0n1p3/partition"), "3").unwrap();
            std::fs::create_dir_all(dev.join("dm-0/slaves/nvme0n1p3")).unwrap();
            std::fs::create_dir_all(dev.join("sda")).unwrap();
            std::fs::create_dir_all(&class).unwrap();
            for (n, to) in [("dm-0", "dm-0"), ("nvme0n1p3", "nvme0n1/nvme0n1p3"), ("sda", "sda")] {
                std::os::unix::fs::symlink(dev.join(to), class.join(n)).unwrap();
            }
            assert_eq!(disks_under(&class, "dm-0"), ["nvme0n1"]);
            assert_eq!(disks_under(&class, "sda"), ["sda"]);
            assert!(disks_under(&class, "nothing").is_empty());
            std::fs::remove_dir_all(&dir).unwrap();
        }

        /// Against a stand-in for udisks2: see the pull request that added this.
        #[test]
        #[ignore = "needs a udisks2 on the system bus; CB_HEALTH_DISK names the disk"]
        fn asks_udisks() {
            let conn = Connection::system().unwrap();
            for name in std::env::var("CB_HEALTH_DISK").unwrap().split(',') {
                let d = ask(&conn, name);
                println!("{name}: {:?} {d:#?}", d.as_ref().map(Disk::verdict));
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::*;

    pub fn read(_path: &Path) -> Report {
        Report { problem: Some(Problem::NoDisk), ..Report::default() }
    }

    pub fn read_as_admin(_number: u32) -> io::Result<Disk> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checksum(b: &mut [u8]) {
        b[511] = 0;
        b[511] = b.iter().fold(0u8, |a, x| a.wrapping_add(*x)).wrapping_neg();
    }

    fn table(rows: &[(u8, u8, u8, u64)]) -> Vec<u8> {
        let mut b = vec![0u8; 512];
        b[0] = 16;
        for (i, (id, flags, value, raw)) in rows.iter().enumerate() {
            let at = 2 + 12 * i;
            b[at] = *id;
            b[at + 1] = *flags;
            b[at + 3] = *value;
            b[at + 4] = *value;
            b[at + 5..at + 11].copy_from_slice(&raw.to_le_bytes()[..6]);
        }
        checksum(&mut b);
        b
    }

    fn disk(kind: Kind, r: Reading) -> Disk {
        Disk { kind, reading: Some(r), ..Disk::default() }
    }

    #[test]
    fn nvme_log() {
        let mut log = vec![0u8; 512];
        log[1..3].copy_from_slice(&314u16.to_le_bytes());
        log[3] = 100;
        log[4] = 10;
        log[5] = 4;
        log[48..56].copy_from_slice(&45_703_125u64.to_le_bytes());
        log[112..120].copy_from_slice(&812u64.to_le_bytes());
        log[128..136].copy_from_slice(&5321u64.to_le_bytes());
        let r = parse_nvme(&log).unwrap();
        assert_eq!((r.celsius, r.hours, r.starts, r.life_used), (Some(41), Some(5321), Some(812), Some(4)));
        assert_eq!(r.written, Some(23_400_000_000_000));
        assert_eq!(disk(Kind::Ssd, r).verdict(), Verdict::Good);

        log[160] = 3;
        let d = disk(Kind::Ssd, parse_nvme(&log).unwrap());
        assert_eq!((d.verdict(), d.reasons()), (Verdict::Watch, vec![Reason::DataErrors(3)]));
        log[0] = SPARE_LOW | READ_ONLY;
        let d = disk(Kind::Ssd, parse_nvme(&log).unwrap());
        assert_eq!(d.verdict(), Verdict::Bad);
        assert_eq!(d.reasons(), [Reason::ReadOnly, Reason::SpareLow, Reason::DataErrors(3)]);
        // An empty answer is no health.
        assert_eq!(parse_nvme(&[0; 512]), None);
        assert_eq!(parse_nvme(&log[..100]), None);
    }

    #[test]
    fn sata_table() {
        // Raw values with extra numbers in the upper bytes, as disks have them.
        let b = table(&[
            (5, 0x33, 100, 0x0007_0000_0008),
            (9, 0x32, 53, 0x1200_a0f7),
            (12, 0x32, 98, 2310),
            (194, 0x22, 112, 0x0031_000f_0026),
            (197, 0x32, 200, 16),
        ]);
        let a = parse_attrs(&b).unwrap();
        let r = from_attrs(&a, "WDC WD40EZRZ");
        assert_eq!((r.celsius, r.hours, r.starts), (Some(38), Some(41_207), Some(2310)));
        assert_eq!((r.bad_sectors, r.life_used), (Some(24), None));
        assert_eq!(disk(Kind::Hard, r).verdict(), Verdict::Watch);
        // Not a table: a wrong sum, or nothing in it.
        let mut wrong = b.clone();
        wrong[20] ^= 1;
        assert!(parse_attrs(&wrong).is_none());
        assert!(parse_attrs(&[0; 512]).is_none());
        assert!(parse_attrs(&b[..500]).is_none());
    }

    #[test]
    fn a_disk_survives_the_helper_pipe() {
        let mut d = fake("watch").disks.remove(0);
        d.model = "odd\tname\n".into();
        let line = serde_json::to_string(&d).unwrap();
        assert!(!line.contains(['\t', '\n']));
        assert_eq!(serde_json::from_str::<Disk>(&line).unwrap(), d);
    }

    #[test]
    fn wear_goes_by_the_maker() {
        let a = parse_attrs(&table(&[(5, 0x33, 100, 0), (177, 0x13, 93, 120), (202, 0x30, 80, 0)])).unwrap();
        assert_eq!(from_attrs(&a, "Samsung SSD 870 EVO 1TB").life_used, Some(7));
        assert_eq!(from_attrs(&a, "CT1000MX500SSD1").life_used, Some(20));
        assert_eq!(from_attrs(&a, "ST2000DM008").life_used, None);
    }

    #[test]
    fn limits() {
        let data = table(&[(5, 0x33, 40, 1893), (194, 0x22, 10, 38)]);
        let limits = |five: u8| {
            let mut b = vec![0u8; 512];
            b[0] = 16;
            (b[2], b[3]) = (5, five);
            // Not one that foretells failure: being under it means nothing.
            (b[14], b[15]) = (194, 20);
            checksum(&mut b);
            b
        };
        assert_eq!(past_threshold(&data, &limits(50)), Some(true));
        assert_eq!(past_threshold(&data, &limits(36)), Some(false));
        assert_eq!(past_threshold(&data, &[0; 512]), None);
    }

    #[test]
    fn verdicts() {
        let r = |f: fn(&mut Reading)| {
            let mut r = Reading { failing: Some(false), ..Reading::default() };
            f(&mut r);
            r
        };
        assert_eq!(disk(Kind::Hard, r(|_| ())).verdict(), Verdict::Good);
        assert_eq!(disk(Kind::Hard, r(|r| r.failing = Some(true))).verdict(), Verdict::Bad);
        assert_eq!(disk(Kind::Hard, r(|r| r.celsius = Some(60))).verdict(), Verdict::Watch);
        assert_eq!(disk(Kind::Ssd, r(|r| r.celsius = Some(60))).verdict(), Verdict::Good);
        assert_eq!(disk(Kind::Ssd, r(|r| r.life_used = Some(104))).reasons(), [Reason::WornOut]);
        // A temperature alone doesn't make a disk healthy.
        let warm = Reading { celsius: Some(30), ..Reading::default() };
        assert_eq!(disk(Kind::Ssd, warm).verdict(), Verdict::Unknown);
        // A drive on two disks is as bad as the worse one.
        let two = Report { disks: vec![disk(Kind::Hard, r(|r| r.failing = Some(true))), disk(Kind::Ssd, r(|_| ()))], problem: None };
        assert_eq!(two.verdict(), Verdict::Bad);
        assert_eq!(Report::default().verdict(), Verdict::Unknown);
    }
}
