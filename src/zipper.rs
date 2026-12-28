//! Writes ZIP files with several threads: small files side by side, large ones
//! cut into parts. The result is an ordinary ZIP (Deflate) that every unzip
//! program opens.
//!
//! Workers read and pack, the calling thread writes the results in their order.
//! Each part starts from the last 32 KB of the one before, so the cuts cost
//! next to nothing. A file is read front to back by one worker at a time: a
//! part must begin from the very bytes that the part before it has packed, also
//! when another program writes to the file meanwhile.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard};

use flate2::{Compress, Compression, Crc, FlushCompress, Status};

/// How much is packed at once.
const PART: usize = 1 << 20;
/// How far back Deflate can look.
const WINDOW: usize = 32 << 10;
/// From this size on, sizes in a ZIP need 64 bits.
const FULL: u64 = u32::MAX as u64;

/// One thing to put in a zip: its path on disk and its name inside the zip.
pub struct Item {
    pub path: PathBuf,
    pub name: String,
    pub meta: std::fs::Metadata,
}

/// What a worker has made of one part of an item.
struct Packed {
    data: Vec<u8>,
    crc: Crc,
    /// Bytes before packing.
    size: u64,
    deflated: bool,
    last: bool,
    /// Counted in `State::held`.
    held: usize,
}

/// A file that has more parts to read.
struct Reader {
    file: File,
    part: u64,
    /// The last bytes read, up to `WINDOW`.
    tail: Vec<u8>,
}

struct State {
    /// The first item that nobody has begun.
    next: usize,
    readers: BTreeMap<usize, Reader>,
    /// Workers that read now, and may bring a reader back.
    reading: usize,
    done: BTreeMap<(usize, u64), io::Result<Packed>>,
    /// The item and part that is to be written next.
    want: (usize, u64),
    /// Memory for parts that are being packed or wait to be written.
    held: usize,
    /// Why everything stops.
    broken: Option<io::Error>,
    stop: bool,
}

struct Shared<'a> {
    items: &'a [Item],
    state: Mutex<State>,
    moved: Condvar,
    most: usize,
}

impl Shared<'_> {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait<'g>(&self, g: MutexGuard<'g, State>) -> MutexGuard<'g, State> {
        self.moved.wait(g).unwrap_or_else(|e| e.into_inner())
    }

    fn stop(&self, why: Option<io::Error>) {
        let mut s = self.lock();
        s.stop = true;
        if s.broken.is_none() {
            s.broken = why;
        }
        drop(s);
        self.moved.notify_all();
    }

    /// The next part to pack: the item, and its reader if it is begun already.
    /// None when there is nothing left.
    fn take(&self) -> Option<(usize, Option<Reader>)> {
        let mut s = self.lock();
        loop {
            if s.stop {
                return None;
            }
            let first = s.readers.first_key_value().map(|(&i, r)| (i, r.part));
            let task = first.or((s.next < self.items.len()).then_some((s.next, 0)));
            match task {
                // What the writer waits for goes ahead even with no memory
                // left, or nothing would ever be let go.
                Some((i, part)) if s.held < self.most || s.want == (i, part) => {
                    s.held += PART;
                    s.reading += 1;
                    let r = s.readers.remove(&i);
                    if r.is_none() {
                        s.next += 1;
                    }
                    return Some((i, r));
                }
                None if s.reading == 0 => return None,
                _ => s = self.wait(s),
            }
        }
    }

    fn work(&self, check: &(dyn Fn() -> io::Result<()> + Sync)) {
        // Even a panic must not leave the others waiting.
        struct Guard<'a, 'b>(&'a Shared<'b>);
        impl Drop for Guard<'_, '_> {
            fn drop(&mut self) {
                if std::thread::panicking() {
                    self.0.stop(Some(io::Error::other("zip worker failed")));
                }
            }
        }
        let _guard = Guard(self);
        while let Some((i, reader)) = self.take() {
            if let Err(e) = check() {
                return self.stop(Some(e));
            }
            let part = reader.as_ref().map_or(0, |r| r.part);
            let read = self.read(i, reader);
            let mut s = self.lock();
            s.reading -= 1;
            let read = read.map(|(input, more)| {
                let last = more.is_none();
                if let Some(r) = more {
                    s.readers.insert(i, r);
                }
                (input, last)
            });
            drop(s);
            self.moved.notify_all();
            let packed = read.map(|((dict, data), last)| pack(&dict, data, part == 0 && last, last));
            let mut s = self.lock();
            s.held -= PART;
            let packed = packed.map(|mut p| {
                // Something for the bookkeeping, for a great many tiny files.
                p.held = p.data.capacity() + 256;
                s.held += p.held;
                p
            });
            s.done.insert((i, part), packed);
            drop(s);
            self.moved.notify_all();
        }
    }

    /// The next part of an item with the bytes before it, and the reader if
    /// there can be more.
    #[allow(clippy::type_complexity)]
    fn read(&self, i: usize, reader: Option<Reader>) -> io::Result<((Vec<u8>, Vec<u8>), Option<Reader>)> {
        let it = &self.items[i];
        let kind = it.meta.file_type();
        if kind.is_dir() {
            return Ok(Default::default());
        }
        if kind.is_symlink() {
            let target = std::fs::read_link(&it.path)?;
            return Ok(((Vec::new(), target.to_string_lossy().into_owned().into_bytes()), None));
        }
        let mut r = match reader {
            Some(r) => r,
            None => Reader { file: File::open(&it.path)?, part: 0, tail: Vec::new() },
        };
        let expect = if r.part == 0 { (it.meta.len() as usize).min(PART - 1) + 1 } else { PART };
        let mut data = Vec::with_capacity(expect);
        (&mut r.file).take(PART as u64).read_to_end(&mut data)?;
        if data.len() < PART {
            return Ok(((r.tail, data), None));
        }
        let dict = std::mem::replace(&mut r.tail, data[PART - WINDOW..].to_vec());
        r.part += 1;
        Ok(((dict, data), Some(r)))
    }
}

fn deflate(level: u32, dict: &[u8], data: &[u8], last: bool) -> Vec<u8> {
    let mut c = Compress::new(Compression::new(level), false);
    if !dict.is_empty() {
        // Only fails when used at the wrong time.
        c.set_dictionary(dict).expect("deflate dictionary");
    }
    // A part that others follow ends on a whole byte, without an end mark.
    let flush = if last { FlushCompress::Finish } else { FlushCompress::Sync };
    let mut out = Vec::with_capacity(data.len() / 2 + 256);
    loop {
        let at = c.total_in() as usize;
        let status = c.compress_vec(&data[at..], &mut out, flush).expect("deflate");
        let room = out.len() < out.capacity();
        if if last { status == Status::StreamEnd } else { room && c.total_in() as usize == data.len() } {
            return out;
        }
        out.reserve(data.len() / 4 + 4096);
    }
}

/// Photos, videos, installers and other archives don't get smaller. A quick
/// look at three places tells.
fn is_dense(data: &[u8]) -> bool {
    const LOOK: usize = 16 << 10;
    data.len() >= 3 * LOOK
        && [0, (data.len() - LOOK) / 2, data.len() - LOOK]
            .iter()
            .all(|&at| deflate(1, &[], &data[at..at + LOOK], true).len() * 100 > LOOK * 98)
}

/// `whole`: this is all of the file, so it can also go in as it is.
fn pack(dict: &[u8], data: Vec<u8>, whole: bool, last: bool) -> Packed {
    let mut crc = Crc::new();
    crc.update(&data);
    let size = data.len() as u64;
    let done = |data, deflated| Packed { data, crc, size, deflated, last, held: 0 };
    let dense = is_dense(&data);
    if whole && (dense || data.is_empty()) {
        return done(data, false);
    }
    // Level 0 stores, inside of the same stream.
    let out = deflate(if dense { 0 } else { 6 }, dict, &data, last);
    if whole && out.len() >= data.len() { done(data, false) } else { done(out, true) }
}

/// What the headers of an entry say.
struct Entry<'a> {
    item: &'a Item,
    at: u64,
    crc: u32,
    packed: u64,
    size: u64,
    deflated: bool,
    /// The local header has 64-bit sizes.
    large: bool,
}

fn put(b: &mut Vec<u8>, short: &[u16]) {
    short.iter().for_each(|v| b.extend(v.to_le_bytes()));
}

fn put32(b: &mut Vec<u8>, long: &[u32]) {
    long.iter().for_each(|v| b.extend(v.to_le_bytes()));
}

fn put64(b: &mut Vec<u8>, longer: &[u64]) {
    longer.iter().for_each(|v| b.extend(v.to_le_bytes()));
}

impl Entry<'_> {
    fn name(&self) -> String {
        format!("{}{}", self.item.name, if self.item.meta.is_dir() { "/" } else { "" })
    }

    /// Flags, method, time, date and checksum, the same in both headers.
    fn common(&self, b: &mut Vec<u8>) {
        let t = self.item.meta.modified().ok().and_then(zip_time);
        let (time, date) = t.map_or((0, 0x21), |t| (t.timepart(), t.datepart()));
        let utf8 = if self.item.name.is_ascii() { 0 } else { 0x800 };
        put(b, &[utf8, if self.deflated { 8 } else { 0 }, time, date]);
        put32(b, &[self.crc]);
    }

    fn local(&self) -> Vec<u8> {
        let name = self.name();
        let mut b = b"PK\x03\x04".to_vec();
        put(&mut b, &[if self.large { 45 } else { 20 }]);
        self.common(&mut b);
        if self.large {
            put32(&mut b, &[u32::MAX; 2]);
        } else {
            put32(&mut b, &[self.packed as u32, self.size as u32]);
        }
        put(&mut b, &[name.len() as u16, if self.large { 20 } else { 0 }]);
        b.extend(name.as_bytes());
        if self.large {
            put(&mut b, &[1, 16]);
            put64(&mut b, &[self.size, self.packed]);
        }
        b
    }

    fn central(&self, b: &mut Vec<u8>) {
        let name = self.name();
        let mut extra = Vec::new();
        let mut fit = |v: u64| {
            if v >= FULL {
                put64(&mut extra, &[v]);
            }
            v.min(FULL) as u32
        };
        let (size, packed, at) = (fit(self.size), fit(self.packed), fit(self.at));
        let version = if self.large || !extra.is_empty() { 45 } else { 20 };
        #[cfg(unix)]
        let (system, attributes) = {
            use std::os::unix::fs::PermissionsExt;
            let folder = if self.item.meta.is_dir() { 0x10 } else { 0 };
            (3 << 8, (self.item.meta.permissions().mode() & 0xffff) << 16 | folder)
        };
        #[cfg(not(unix))]
        let (system, attributes) = (0u16, if self.item.meta.is_dir() { 0x10u32 } else { 0x20 });
        b.extend(b"PK\x01\x02");
        put(b, &[system | version, version]);
        self.common(b);
        put32(b, &[packed, size]);
        let extra_len = if extra.is_empty() { 0 } else { extra.len() as u16 + 4 };
        put(b, &[name.len() as u16, extra_len, 0, 0, 0]);
        put32(b, &[attributes, at]);
        b.extend(name.as_bytes());
        if !extra.is_empty() {
            put(b, &[1, extra.len() as u16]);
            b.extend(extra);
        }
    }
}

/// The zip timestamp (local time, 2-second steps) for a file time.
fn zip_time(t: std::time::SystemTime) -> Option<zip::DateTime> {
    let ts = jiff::Timestamp::try_from(t).ok()?;
    let dt = jiff::tz::TimeZone::system().to_datetime(ts);
    zip::DateTime::from_date_and_time(
        dt.year().try_into().ok()?,
        dt.month() as u8,
        dt.day() as u8,
        dt.hour() as u8,
        dt.minute() as u8,
        dt.second() as u8,
    )
    .ok()
}

/// One processor core stays free for the window.
pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get() - 1).clamp(1, 16)
}

/// Write `items` as a ZIP to `file`, which has to be empty. `check` is asked
/// before every part and can wait (pause) or fail (cancel). `progress` gets the
/// item's index and how much of it is written. Returns the items that could not
/// be read, which are left out.
pub fn write(
    file: &mut File,
    items: &[Item],
    threads: usize,
    check: &(dyn Fn() -> io::Result<()> + Sync),
    progress: &mut dyn FnMut(usize, u64),
) -> io::Result<Vec<(usize, io::Error)>> {
    let shared = Shared {
        items,
        state: Mutex::new(State {
            next: 0,
            readers: BTreeMap::new(),
            reading: 0,
            done: BTreeMap::new(),
            want: (0, 0),
            held: 0,
            broken: None,
            stop: false,
        }),
        moved: Condvar::new(),
        most: (threads + 2) * 4 * PART,
    };
    std::thread::scope(|s| {
        for _ in 0..threads.max(1) {
            s.spawn(|| shared.work(check));
        }
        let r = write_all(&shared, file, progress);
        // On an error the workers still have things to do.
        shared.stop(None);
        r
    })
}

fn write_all(shared: &Shared, file: &mut File, progress: &mut dyn FnMut(usize, u64)) -> io::Result<Vec<(usize, io::Error)>> {
    let mut w = io::BufWriter::with_capacity(PART, file);
    let mut skipped = Vec::new();
    let mut directory = Vec::new();
    let (mut at, mut count) = (0u64, 0u64);
    for (i, item) in shared.items.iter().enumerate() {
        let mut e = Entry {
            item,
            at,
            crc: 0,
            packed: 0,
            size: 0,
            deflated: false,
            // Some room for growing while it is read.
            large: item.meta.is_file() && item.meta.len() >= 0xf000_0000,
        };
        let mut crc = Crc::new();
        let mut head = 0;
        let mut part = 0;
        let mut error = (e.name().len() > 0xffff).then(|| io::Error::from(io::ErrorKind::InvalidFilename));
        loop {
            let mut s = shared.lock();
            s.want = (i, part);
            shared.moved.notify_all();
            let p = loop {
                if let Some(p) = s.done.remove(&(i, part)) {
                    if let Ok(p) = &p {
                        s.held -= p.held;
                    }
                    break p;
                }
                if s.stop {
                    return Err(s.broken.take().unwrap_or_else(|| io::Error::other("zip worker stopped")));
                }
                s = shared.wait(s);
            };
            drop(s);
            shared.moved.notify_all();
            let p = match p {
                Ok(p) => p,
                Err(why) => {
                    error.get_or_insert(why);
                    break;
                }
            };
            e.size += p.size;
            e.packed += p.data.len() as u64;
            crc.combine(&p.crc);
            if !e.large && e.size.max(e.packed) >= FULL {
                error.get_or_insert_with(|| io::Error::from(io::ErrorKind::FileTooLarge));
            }
            if error.is_none() {
                if part == 0 {
                    e.deflated = p.deflated;
                    e.crc = crc.sum();
                    let h = e.local();
                    head = h.len() as u64;
                    w.write_all(&h)?;
                }
                w.write_all(&p.data)?;
            }
            progress(i, e.size);
            part += 1;
            if p.last {
                break;
            }
        }
        if let Some(why) = error {
            // Whatever is there of it gets overwritten.
            if head > 0 {
                w.seek(SeekFrom::Start(at))?;
            }
            skipped.push((i, why));
            continue;
        }
        e.crc = crc.sum();
        if part > 1 {
            w.seek(SeekFrom::Start(at))?;
            w.write_all(&e.local())?;
            w.seek(SeekFrom::Start(at + head + e.packed))?;
        }
        at += head + e.packed;
        count += 1;
        e.central(&mut directory);
    }
    let size = directory.len() as u64;
    w.write_all(&directory)?;
    let mut end = Vec::new();
    if count >= 0xffff || size >= FULL || at >= FULL {
        end.extend(b"PK\x06\x06");
        put64(&mut end, &[44]);
        put(&mut end, &[45, 45]);
        put32(&mut end, &[0, 0]);
        put64(&mut end, &[count, count, size, at]);
        end.extend(b"PK\x06\x07");
        put32(&mut end, &[0]);
        put64(&mut end, &[at + size]);
        put32(&mut end, &[1]);
    }
    end.extend(b"PK\x05\x06");
    let few = count.min(0xffff) as u16;
    put(&mut end, &[0, 0, few, few]);
    put32(&mut end, &[size.min(FULL) as u32, at.min(FULL) as u32]);
    put(&mut end, &[0]);
    w.write_all(&end)?;
    w.flush()?;
    // A file that was given up may have reached further.
    w.get_mut().set_len(at + size + end.len() as u64)?;
    Ok(skipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cb-zipper-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn item(path: &Path) -> Item {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        Item { path: path.into(), name, meta: std::fs::symlink_metadata(path).unwrap() }
    }

    /// Text-like bytes, or noise that can't be packed.
    fn content(n: usize, noise: bool) -> Vec<u8> {
        let mut x = 0x9e37_79b9_7f4a_7c15u64 ^ n as u64;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                if noise { x as u8 } else { b'a' + (x % 7) as u8 }
            })
            .collect()
    }

    fn check(zip: &Path, want: &[(String, Vec<u8>)]) {
        let mut z = zip::ZipArchive::new(File::open(zip).unwrap()).unwrap();
        assert_eq!(z.len(), want.len());
        for (i, (name, data)) in want.iter().enumerate() {
            let mut f = z.by_index(i).unwrap();
            assert_eq!(&*f.name().unwrap(), name.as_str());
            let mut got = Vec::new();
            // Compares the checksum too.
            f.read_to_end(&mut got).unwrap();
            assert!(got == *data, "{name}");
        }
    }

    /// Sizes around the cuts, packed or not, with one and with many threads:
    /// everything comes back, and the zip is the same.
    #[test]
    fn parts_and_threads() {
        let dir = tmp("parts");
        let mut want = Vec::new();
        let mut items = Vec::new();
        for noise in [false, true] {
            for n in [0, 1, 100, 60_000, PART - 1, PART, PART + 1, 2 * PART, 3 * PART + 12345] {
                let name = format!("{n}-{noise} \u{e4}.bin");
                let data = content(n, noise);
                std::fs::write(dir.join(&name), &data).unwrap();
                items.push(item(&dir.join(&name)));
                want.push((name, data));
            }
        }
        let mut zips = Vec::new();
        for threads in [1, 2, 8] {
            let to = dir.join(format!("{threads}.zip"));
            let mut f = File::create(&to).unwrap();
            let skipped = write(&mut f, &items, threads, &|| Ok(()), &mut |_, _| {}).unwrap();
            assert!(skipped.is_empty());
            check(&to, &want);
            zips.push(std::fs::read(&to).unwrap());
        }
        assert!(zips[0] == zips[1] && zips[1] == zips[2]);
        let raw: usize = want.iter().map(|w| w.1.len()).sum();
        assert!(zips[0].len() < raw * 3 / 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Files that are gone are named, and the others are whole.
    #[test]
    fn leaves_out_what_it_cannot_read() {
        let dir = tmp("skip");
        let names = ["a", "gone", "c", "gone too"];
        for n in names {
            std::fs::write(dir.join(n), content(3 * PART / 2, false)).unwrap();
        }
        let items: Vec<Item> = names.iter().map(|n| item(&dir.join(n))).collect();
        std::fs::remove_file(dir.join("gone")).unwrap();
        std::fs::remove_file(dir.join("gone too")).unwrap();
        let to = dir.join("o.zip");
        let skipped = write(&mut File::create(&to).unwrap(), &items, 3, &|| Ok(()), &mut |_, _| {}).unwrap();
        assert_eq!(skipped.iter().map(|s| s.0).collect::<Vec<_>>(), [1, 3]);
        let data = content(3 * PART / 2, false);
        check(&to, &[("a".into(), data.clone()), ("c".into(), data)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Reading stops in the middle of a file that is partly written already
    /// (a folder that says it is a file opens on Linux, but can't be read), and
    /// a small file ends the zip: nothing of the first stays behind.
    #[test]
    fn a_file_that_fails_halfway_leaves_nothing() {
        let dir = tmp("half");
        let noise = content(4 * PART, true);
        std::fs::write(dir.join("big"), &noise).unwrap();
        std::fs::write(dir.join("small"), "small").unwrap();
        let items = [item(&dir.join("big")), item(&dir.join("small"))];
        let to = dir.join("o.zip");
        let mut file = File::create(&to).unwrap();
        let packed = |n: usize, last| pack(&[], noise[..n].to_vec(), false, last);
        let mut done = BTreeMap::new();
        done.insert((0, 0), Ok(packed(PART, false)));
        done.insert((0, 1), Ok(packed(PART, false)));
        done.insert((0, 2), Err(io::Error::other("bad sector")));
        done.insert((1, 0), Ok(pack(&[], b"small".to_vec(), true, true)));
        let state = State {
            next: 2,
            readers: BTreeMap::new(),
            reading: 0,
            done,
            want: (0, 0),
            held: 0,
            broken: None,
            stop: false,
        };
        let shared = Shared { items: &items, state: Mutex::new(state), moved: Condvar::new(), most: PART };
        let skipped = write_all(&shared, &mut file, &mut |_, _| {}).unwrap();
        assert_eq!((skipped.len(), skipped[0].0), (1, 0));
        check(&to, &[("small".into(), b"small".to_vec())]);
        assert!(std::fs::metadata(&to).unwrap().len() < 200);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file that another program keeps writing to still gives a zip whose
    /// checksums are right.
    #[test]
    fn file_that_changes_meanwhile() {
        let dir = tmp("live");
        let path = dir.join("live.log");
        std::fs::write(&path, content(12 * PART, false)).unwrap();
        let items = [item(&path)];
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut f = File::options().write(true).open(&path).unwrap();
                let mut n = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    n += 1;
                    f.seek(SeekFrom::Start(n * 7919 * 13 % (12 * PART as u64 - 5000))).unwrap();
                    f.write_all(&[b'0' + (n % 10) as u8; 5000]).unwrap();
                }
            });
            for _ in 0..3 {
                let to = dir.join("o.zip");
                write(&mut File::create(&to).unwrap(), &items, 4, &|| Ok(()), &mut |_, _| {}).unwrap();
                let mut z = zip::ZipArchive::new(File::open(&to).unwrap()).unwrap();
                let read = io::copy(&mut z.by_index(0).unwrap(), &mut io::sink());
                if read.is_err() {
                    stop.store(true, Ordering::Relaxed);
                }
                assert_eq!(read.unwrap(), 12 * PART as u64);
            }
            stop.store(true, Ordering::Relaxed);
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Cancelling ends all threads, at whatever part it comes.
    #[test]
    fn cancel_at_any_time() {
        let dir = tmp("cancel");
        for (n, size) in [("a", 5 * PART), ("b", 10), ("c", 2 * PART)] {
            std::fs::write(dir.join(n), content(size, true)).unwrap();
        }
        let items: Vec<Item> = ["a", "b", "c"].iter().map(|n| item(&dir.join(n))).collect();
        for after in 0..9 {
            let asked = AtomicUsize::new(0);
            let check = || match asked.fetch_add(1, Ordering::Relaxed) {
                n if n >= after => Err(io::Error::other("cancel")),
                _ => Ok(()),
            };
            let r = write(&mut File::create(dir.join("o.zip")).unwrap(), &items, 3, &check, &mut |_, _| {});
            assert_eq!(r.unwrap_err().to_string(), "cancel", "after {after}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// More entries than 16 bits can count.
    #[test]
    fn many_entries() {
        let dir = tmp("many");
        std::fs::write(dir.join("f"), "x").unwrap();
        let meta = std::fs::metadata(dir.join("f")).unwrap();
        let items: Vec<Item> =
            (0..66_000).map(|n| Item { path: dir.join("f"), name: format!("d/{n}"), meta: meta.clone() }).collect();
        let to = dir.join("o.zip");
        write(&mut File::create(&to).unwrap(), &items, 4, &|| Ok(()), &mut |_, _| {}).unwrap();
        let z = zip::ZipArchive::new(File::open(&to).unwrap()).unwrap();
        assert_eq!(z.len(), 66_000);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// More than 4 GB. Run by hand: `cargo test --release -- --ignored over_4_gb`.
    #[cfg(unix)]
    #[test]
    #[ignore]
    fn over_4_gb() {
        let dir = tmp("huge");
        let big = File::create(dir.join("sparse")).unwrap();
        big.set_len((4 << 30) + 12345).unwrap();
        std::fs::write(dir.join("noise"), content(64 * PART, true)).unwrap();
        std::fs::write(dir.join("end"), "the end").unwrap();
        // 64 x 67 MB that can't be packed, so the zip itself is over 4 GB too.
        let mut items = vec![item(&dir.join("sparse"))];
        for n in 0..65 {
            items.push(Item { name: format!("noise {n}"), ..item(&dir.join("noise")) });
        }
        items.push(item(&dir.join("end")));
        let to = std::env::var_os("CB_ZIP_OUT").map_or(dir.join("o.zip"), PathBuf::from);
        write(&mut File::create(&to).unwrap(), &items, threads(), &|| Ok(()), &mut |_, _| {}).unwrap();
        assert!(std::fs::metadata(&to).unwrap().len() > 4 << 30);
        let mut z = zip::ZipArchive::new(File::open(&to).unwrap()).unwrap();
        assert_eq!(io::copy(&mut z.by_index(0).unwrap(), &mut io::sink()).unwrap(), (4 << 30) + 12345);
        assert_eq!(io::read_to_string(z.by_index(items.len() - 1).unwrap()).unwrap(), "the end");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// How long a folder takes: `CB_ZIP_DIR=/some/folder cargo test --release -- --ignored --nocapture zip_speed`.
    #[test]
    #[ignore]
    fn zip_speed() {
        let Some(from) = std::env::var_os("CB_ZIP_DIR").map(PathBuf::from) else { return };
        let mut items = Vec::new();
        let mut stack = vec![from.clone()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let it = item(&e.path());
                if it.meta.is_dir() {
                    stack.push(e.path());
                } else if it.meta.is_file() {
                    items.push(Item { name: e.path().strip_prefix(&from).unwrap().to_string_lossy().into(), ..it });
                }
            }
        }
        let dir = tmp("speed");
        for n in [1, threads(), threads() + 1] {
            let mut f = File::create(dir.join("o.zip")).unwrap();
            let t = std::time::Instant::now();
            write(&mut f, &items, n, &|| Ok(()), &mut |_, _| {}).unwrap();
            println!("{n} threads: {} files, {} bytes, {:?}", items.len(), f.metadata().unwrap().len(), t.elapsed());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
