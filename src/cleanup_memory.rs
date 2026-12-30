//! What Clean up remembers: what it read of each file, so that the next scan
//! reads only files that are new or changed, and the last lists, so that they
//! are there again after the app was closed.
//!
//! What is remembered only decides what is listed. Before a copy is removed,
//! `cleanup::still_true` reads both files anew.

use crate::cleanup::{Group, Hash, Item, Kept, Kind, Places, Print, Report, Step, Trace};
use crate::index::{os_bytes, os_string};
use crate::photos::Shot;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// During a scan it is saved this often, so that little is lost if the app or
/// the computer is turned off.
const SAVE_EVERY: Duration = Duration::from_secs(120);
/// Files no scan has come across for this many days are forgotten.
const FORGET_DAYS: u64 = 90;

// ----------------------------------------------------------------------
// Values as bytes

/// `None` from `get`: the bytes don't add up.
trait Pack: Sized {
    fn put(&self, o: &mut Vec<u8>);
    fn get(r: &mut &[u8]) -> Option<Self>;
}

fn cut<'a>(r: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, b) = r.split_at_checked(n)?;
    *r = b;
    Some(a)
}

macro_rules! numbers {
    ($($t:ty),*) => {$(
        impl Pack for $t {
            fn put(&self, o: &mut Vec<u8>) {
                o.extend(self.to_le_bytes());
            }
            fn get(r: &mut &[u8]) -> Option<Self> {
                Some(<$t>::from_le_bytes(cut(r, size_of::<$t>())?.try_into().ok()?))
            }
        }
    )*};
}
numbers!(u8, u32, u64, i128);

impl Pack for usize {
    fn put(&self, o: &mut Vec<u8>) {
        (*self as u64).put(o);
    }
    fn get(r: &mut &[u8]) -> Option<Self> {
        u64::get(r)?.try_into().ok()
    }
}

impl Pack for bool {
    fn put(&self, o: &mut Vec<u8>) {
        o.push(*self as u8);
    }
    fn get(r: &mut &[u8]) -> Option<Self> {
        Some(u8::get(r)? != 0)
    }
}

impl Pack for Hash {
    fn put(&self, o: &mut Vec<u8>) {
        o.extend(self);
    }
    fn get(r: &mut &[u8]) -> Option<Self> {
        cut(r, 32)?.try_into().ok()
    }
}

fn put_bytes(b: &[u8], o: &mut Vec<u8>) {
    b.len().put(o);
    o.extend(b);
}

fn get_bytes<'a>(r: &mut &'a [u8]) -> Option<&'a [u8]> {
    let n = usize::get(r)?;
    cut(r, n)
}

impl Pack for String {
    fn put(&self, o: &mut Vec<u8>) {
        put_bytes(self.as_bytes(), o);
    }
    fn get(r: &mut &[u8]) -> Option<Self> {
        String::from_utf8(get_bytes(r)?.to_vec()).ok()
    }
}

impl Pack for OsString {
    fn put(&self, o: &mut Vec<u8>) {
        put_bytes(&os_bytes(self), o);
    }
    fn get(r: &mut &[u8]) -> Option<Self> {
        Some(os_string(get_bytes(r)?))
    }
}

impl Pack for PathBuf {
    fn put(&self, o: &mut Vec<u8>) {
        put_bytes(&os_bytes(self.as_os_str()), o);
    }
    fn get(r: &mut &[u8]) -> Option<Self> {
        Some(os_string(get_bytes(r)?).into())
    }
}

impl Pack for Duration {
    fn put(&self, o: &mut Vec<u8>) {
        self.as_secs().put(o);
        self.subsec_nanos().put(o);
    }
    fn get(r: &mut &[u8]) -> Option<Self> {
        let (s, n) = (u64::get(r)?, u32::get(r)?);
        (n < 1_000_000_000).then(|| Duration::new(s, n))
    }
}

impl Pack for SystemTime {
    fn put(&self, o: &mut Vec<u8>) {
        let n = match self.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i128,
            Err(e) => -(e.duration().as_nanos() as i128),
        };
        n.put(o);
    }
    fn get(r: &mut &[u8]) -> Option<Self> {
        let n = i128::get(r)?;
        let far = n.unsigned_abs();
        let d = Duration::new((far / 1_000_000_000).try_into().ok()?, (far % 1_000_000_000) as u32);
        if n < 0 { UNIX_EPOCH.checked_sub(d) } else { UNIX_EPOCH.checked_add(d) }
    }
}

impl<T: Pack> Pack for Option<T> {
    fn put(&self, o: &mut Vec<u8>) {
        self.is_some().put(o);
        if let Some(x) = self {
            x.put(o);
        }
    }
    fn get(r: &mut &[u8]) -> Option<Self> {
        Some(if bool::get(r)? { Some(T::get(r)?) } else { None })
    }
}

impl<A: Pack, B: Pack> Pack for (A, B) {
    fn put(&self, o: &mut Vec<u8>) {
        self.0.put(o);
        self.1.put(o);
    }
    fn get(r: &mut &[u8]) -> Option<Self> {
        Some((A::get(r)?, B::get(r)?))
    }
}

impl<T: Pack> Pack for Vec<T> {
    fn put(&self, o: &mut Vec<u8>) {
        self.len().put(o);
        self.iter().for_each(|x| x.put(o));
    }
    fn get(r: &mut &[u8]) -> Option<Self> {
        (0..usize::get(r)?).map(|_| T::get(r)).collect()
    }
}

impl<T: Pack> Pack for HashMap<PathBuf, T> {
    fn put(&self, o: &mut Vec<u8>) {
        self.len().put(o);
        for (k, x) in self {
            k.put(o);
            x.put(o);
        }
    }
    fn get(r: &mut &[u8]) -> Option<Self> {
        (0..usize::get(r)?).map(|_| Some((PathBuf::get(r)?, T::get(r)?))).collect()
    }
}

/// By name, so that the order can change.
macro_rules! by_name {
    ($t:ty, $all:expr) => {
        impl Pack for $t {
            fn put(&self, o: &mut Vec<u8>) {
                format!("{self:?}").put(o);
            }
            fn get(r: &mut &[u8]) -> Option<Self> {
                let name = String::get(r)?;
                $all.into_iter().find(|k| format!("{k:?}") == name)
            }
        }
    };
}
by_name!(Kind, Kind::ALL);
by_name!(Step, [Step::Listing, Step::Sampling, Step::Comparing]);

/// All fields one after the other. Their names are part of the file, so one from
/// a version with other fields is not read by mistake.
macro_rules! fields {
    ($all:ident: $($t:ident { $($f:ident),* })*) => {
        $(impl Pack for $t {
            fn put(&self, o: &mut Vec<u8>) {
                let $t { $($f),* } = self;
                $($f.put(o);)*
            }
            fn get(r: &mut &[u8]) -> Option<Self> {
                $(let $f = Pack::get(r)?;)*
                Some($t { $($f),* })
            }
        })*
        const $all: &str = concat!($(stringify!($t), " ", $(stringify!($f), " ",)*)*);
    };
}
// What was read of each file takes hours to read again: it is still good when
// only the lists have other fields.
fields! { FACTS:
    Shot { taken, fraction, model, software }
    Fact { size, modified, touched, id, ends, middle, shot, seen }
}
fields! { LISTS:
    Print { id, ends, middle, touched }
    Kept { path, raw, modified }
    Item { path, name, is_dir, bytes, modified, ticked, keep, managed, trash_id, clash, decided }
    Group { kind, items }
    Trace { started, step, took, pool, same_size, read, remembered, same_ends, same_file, same_file_paths, raws, jpgs, jpg_names, jpg_shots, sidecars, sidecars_same, edits, left_alone, prints }
    Report { groups, files, unread, stopped, trace }
    Last { report, roots, drives, network }
}

/// Raise this when a value is written another way under the same name.
const FORMAT: u32 = 1;

fn write(file: &Path, x: &impl Pack) -> io::Result<()> {
    let mut o = Vec::new();
    FORMAT.put(&mut o);
    format!("{FACTS}{LISTS}").put(&mut o);
    x.put(&mut o);
    // One at a time: the temporary file is shared.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    std::fs::create_dir_all(file.parent().unwrap_or(file))?;
    let tmp = file.with_extension(format!("tmp{}", std::process::id()));
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create(true).truncate(true);
    // Names of private files: for this user only.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let r = open.open(&tmp).and_then(|mut f| io::Write::write_all(&mut f, &o)).and_then(|_| std::fs::rename(&tmp, file));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// `fields`: those that have to be the same.
fn read<T: Pack>(file: &Path, fields: &str) -> Option<T> {
    let data = std::fs::read(file).ok()?;
    let mut r = data.as_slice();
    if u32::get(&mut r)? != FORMAT || !String::get(&mut r)?.contains(fields) {
        return None;
    }
    T::get(&mut r).filter(|_| r.is_empty())
}

/// Where both files are.
pub fn dir() -> Option<PathBuf> {
    Some(crate::index::default_dir()?.with_file_name(if cfg!(windows) { "cleanup" } else { "circleback-cleanup" }))
}

// ----------------------------------------------------------------------
// What was read of each file

/// What is known about a file, as long as its size and dates stay as they were.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fact {
    size: u64,
    modified: Option<SystemTime>,
    touched: Option<SystemTime>,
    pub id: Option<(u64, u64)>,
    pub ends: Option<Hash>,
    pub middle: Option<Hash>,
    /// What the camera noted; Some(None) when there is nothing.
    pub shot: Option<Option<Shot>>,
    /// The day a scan last came across it.
    seen: u64,
}

/// A file as it is now.
#[derive(Clone, Copy)]
pub struct Now<'a> {
    pub path: &'a Path,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub touched: Option<SystemTime>,
}

impl Fact {
    fn fits(&self, n: Now) -> bool {
        n.modified.is_some() && (self.size, self.modified, self.touched) == (n.size, n.modified, n.touched)
    }
}

pub struct Memory {
    facts: Mutex<HashMap<PathBuf, Fact>>,
    file: Option<PathBuf>,
    today: u64,
    saved: Mutex<Instant>,
    changed: AtomicBool,
}

impl Default for Memory {
    /// Only for this scan.
    fn default() -> Self {
        Self { facts: Mutex::default(), file: None, today: 0, saved: Mutex::new(Instant::now()), changed: AtomicBool::new(false) }
    }
}

impl Memory {
    pub fn open(dir: Option<PathBuf>) -> Self {
        let file = dir.map(|d| d.join("read.bin"));
        let today = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86_400);
        let facts: HashMap<PathBuf, Fact> = file.as_deref().and_then(|f| read(f, FACTS)).unwrap_or_default();
        Self { facts: Mutex::new(facts), file, today, ..Self::default() }
    }

    /// Something that was read of this file before, if it still holds.
    pub fn of<T>(&self, n: Now, what: impl Fn(&Fact) -> Option<T>) -> Option<T> {
        let mut facts = self.facts.lock().unwrap();
        let f = facts.get_mut(n.path).filter(|f| f.fits(n))?;
        let x = what(f)?;
        if f.seen != self.today {
            f.seen = self.today;
            self.changed.store(true, Ordering::Relaxed);
        }
        Some(x)
    }

    pub fn note(&self, n: Now, set: impl FnOnce(&mut Fact)) {
        if n.modified.is_none() {
            return;
        }
        let mut facts = self.facts.lock().unwrap();
        let f = facts.entry(n.path.to_path_buf()).or_default();
        if !f.fits(n) {
            *f = Fact { size: n.size, modified: n.modified, touched: n.touched, ..Fact::default() };
        }
        f.seen = self.today;
        set(f);
        drop(facts);
        self.changed.store(true, Ordering::Relaxed);
        // Whoever comes first saves; the others go on.
        if let Ok(mut t) = self.saved.try_lock()
            && t.elapsed() > SAVE_EVERY
        {
            self.save();
            *t = Instant::now();
        }
    }

    pub fn save(&self) {
        let Some(file) = &self.file else { return };
        if !self.changed.swap(false, Ordering::Relaxed) {
            return;
        }
        let facts = {
            let mut f = self.facts.lock().unwrap();
            f.retain(|_, f| f.seen + FORGET_DAYS >= self.today);
            f.clone()
        };
        if let Err(e) = write(file, &facts) {
            crate::crash::log(&format!("could not save what Clean up read: {e}"));
        }
    }
}

// ----------------------------------------------------------------------
// The last lists

pub struct Last {
    pub report: Report,
    pub roots: Vec<PathBuf>,
    pub drives: Vec<PathBuf>,
    pub network: Vec<PathBuf>,
}

impl Last {
    pub fn new(mut report: Report, places: &Places) -> Self {
        // These change all the time, and are looked up anew.
        report.groups.retain(|g| !g.kind.safe());
        Self { report, roots: places.roots.clone(), drives: places.drives.clone(), network: places.network.clone() }
    }

    pub fn save(&self, dir: &Path) {
        if let Err(e) = write(&dir.join("last.bin"), self) {
            crate::crash::log(&format!("could not save the Clean up lists: {e}"));
        }
    }

    pub fn load(dir: &Path) -> Option<Self> {
        read(&dir.join("last.bin"), &format!("{FACTS}{LISTS}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there_and_back<T: Pack>(x: &T) -> Option<T> {
        let mut o = Vec::new();
        x.put(&mut o);
        // Cut short anywhere, it is refused.
        for n in 0..o.len() {
            assert!(T::get(&mut &o[..n]).is_none(), "{n}");
        }
        let mut r = o.as_slice();
        T::get(&mut r).filter(|_| r.is_empty())
    }

    #[test]
    fn times_and_names_come_back_the_same() {
        let old = UNIX_EPOCH - Duration::new(11_000_000_000, 100);
        for t in [None, Some(UNIX_EPOCH), Some(old), Some(UNIX_EPOCH + Duration::new(1_800_000_000, 123_456_700))] {
            assert_eq!(there_and_back(&t), Some(t));
        }
        assert_eq!(there_and_back(&Kind::RawJpg), Some(Kind::RawJpg));
        let p = PathBuf::from("Z:\\Foto\\Città\\фото.jpg");
        assert_eq!(there_and_back(&p), Some(p));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let p = PathBuf::from(OsString::from_vec(vec![b'/', 0xff, b'a']));
            assert_eq!(there_and_back(&p), Some(p));
        }
    }

    #[test]
    fn the_lists_come_back() {
        let d = std::env::temp_dir().join(format!("cb-cleanup-last-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let item = |k: Option<Kept>| Item {
            path: d.join("a.jpg"),
            name: "a.jpg".into(),
            is_dir: false,
            bytes: 7,
            modified: Some(SystemTime::now()),
            ticked: true,
            keep: k,
            managed: false,
            trash_id: None,
            clash: true,
            decided: false,
        };
        let copy = item(Some(Kept { path: d.join("b.jpg"), raw: Some(3), modified: None }));
        let mut r = Report { files: 12, stopped: true, ..Report::default() };
        r.set(Kind::Duplicates, vec![copy.clone()]);
        r.set(Kind::Trash, vec![item(None)]);
        r.trace.prints.insert(copy.path.clone(), Print::default());
        r.trace.took = vec![Duration::from_millis(1500)];
        let places = Places { roots: vec![d.clone()], network: vec![d.clone()], ..Places::default() };
        assert!(Last::load(&d).is_none());
        Last::new(r, &places).save(&d);
        let l = Last::load(&d).unwrap();
        assert_eq!((l.report.files, l.report.stopped, l.roots, l.network), (12, true, places.roots, places.network));
        assert_eq!(l.report.group(Kind::Duplicates).unwrap().items, [copy]);
        assert!(l.report.group(Kind::Trash).is_none());
        assert_eq!(l.report.trace.took, [Duration::from_millis(1500)]);

        // Damaged or from another version: as if there were none.
        let f = d.join("last.bin");
        let good = std::fs::read(&f).unwrap();
        std::fs::write(&f, &good[..good.len() - 5]).unwrap();
        assert!(Last::load(&d).is_none());
        std::fs::write(&f, String::from_utf8_lossy(&good).replacen("Shot taken", "Shot token", 1).as_bytes()).unwrap();
        assert!(Last::load(&d).is_none());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_changed_file_is_not_remembered() {
        let d = std::env::temp_dir().join(format!("cb-cleanup-memory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let t = SystemTime::now();
        let now = Now { path: Path::new("/x/a.raf"), size: 5, modified: Some(t), touched: Some(t) };
        let m = Memory::open(Some(d.clone()));
        m.note(now, |f| f.ends = Some([1; 32]));
        m.note(now, |f| f.shot = Some(None));
        m.save();
        let m = Memory::open(Some(d.clone()));
        assert_eq!(m.of(now, |f| f.ends), Some([1; 32]));
        assert_eq!(m.of(now, |f| f.shot.clone()), Some(None));
        assert_eq!(m.of(now, |f| f.middle), None);
        let later = Some(t + Duration::from_secs(1));
        for other in [Now { size: 6, ..now }, Now { modified: later, ..now }, Now { touched: later, ..now }, Now { modified: None, ..now }] {
            assert_eq!(m.of(other, |f| f.ends), None);
        }
        // What was known of the old contents goes when it is read again.
        m.note(Now { size: 6, ..now }, |f| f.middle = Some([2; 32]));
        assert_eq!(m.of(Now { size: 6, ..now }, |f| f.ends), None);
        // Files that are gone are forgotten after a while.
        let m = Memory { today: m.today + FORGET_DAYS + 1, file: Some(d.join("read.bin")), ..Memory::default() };
        m.facts.lock().unwrap().extend(Memory::open(Some(d.clone())).facts.into_inner().unwrap());
        m.changed.store(true, Ordering::Relaxed);
        m.save();
        assert!(Memory::open(Some(d.clone())).facts.lock().unwrap().is_empty());
        // Lists with other fields don't make it read everything again.
        m.note(now, |f| f.ends = Some([1; 32]));
        m.save();
        let old = std::fs::read(d.join("read.bin")).unwrap();
        let at = old.windows(5).position(|w| w == b"clash").unwrap();
        let old = [&old[..at], b"other", &old[at + 5..]].concat();
        std::fs::write(d.join("read.bin"), old).unwrap();
        assert_eq!(Memory::open(Some(d.clone())).of(now, |f| f.ends), Some([1; 32]));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
