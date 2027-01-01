//! One large file copied by several threads, each taking pieces of its own.
//! Only between fast disks on Windows, and only where that has proven faster
//! than the system's copy (see `copy::Route`). Tests run it on every system.
//!
//! One thread reading ahead while another writes was tried too (2027-01): on
//! the Windows build machine it was no faster than the system's copy, which
//! does that itself.

use std::fs::File;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::sync_channel;

/// What is read and written in one go.
pub const PIECE: usize = 4 << 20;
/// Reading and writing past the system's memory works in whole sectors.
pub const SECTOR: usize = 4096;

/// Memory that starts at a sector.
pub struct Space {
    buf: Vec<u8>,
    at: usize,
    len: usize,
}

impl Space {
    pub fn new(len: usize) -> Self {
        let buf = vec![0u8; len + SECTOR];
        let at = (SECTOR - buf.as_ptr() as usize % SECTOR) % SECTOR;
        Self { buf, at, len }
    }
    pub fn all(&mut self) -> &mut [u8] {
        &mut self.buf[self.at..self.at + self.len]
    }
}

#[cfg(windows)]
fn read_at(f: &File, buf: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, at)
}
#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, at)
}
#[cfg(windows)]
fn write_at(f: &File, buf: &[u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_write(f, buf, at)
}
#[cfg(unix)]
fn write_at(f: &File, buf: &[u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(f, buf, at)
}

/// The piece at `at` of a file that is `len` long. Fails when it is shorter.
fn read_piece(f: &File, space: &mut Space, at: u64, len: u64) -> io::Result<usize> {
    let want = (len - at).min(PIECE as u64) as usize;
    let all = space.all();
    let mut n = 0;
    while n < want {
        match read_at(f, &mut all[n..], at + n as u64) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
        if n % SECTOR != 0 {
            break;
        }
    }
    if n < want { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(want) }
}

/// Written in whole sectors: the end of the file is cut to size afterwards.
fn write_piece(f: &File, space: &mut Space, at: u64, n: usize) -> io::Result<()> {
    let whole = n.next_multiple_of(SECTOR);
    let all = space.all();
    all[n..whole].fill(0);
    let mut done = 0;
    while done < whole {
        match write_at(f, &all[done..whole], at + done as u64) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(k) => done += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Copy `len` bytes with one thread for each pair of handles. `tick` is only
/// called from this thread.
pub fn pieces(pairs: &[(File, File)], len: u64, tick: &dyn Fn(u64) -> io::Result<()>) -> io::Result<()> {
    let next = AtomicU64::new(0);
    let stop = AtomicBool::new(false);
    // Waits when nobody listens, as during a pause.
    let (tell, told) = sync_channel::<io::Result<u64>>(1);
    std::thread::scope(|s| {
        let mut started = 0;
        for (from, to) in pairs {
            let tell = tell.clone();
            let (next, stop) = (&next, &stop);
            let r = std::thread::Builder::new().name("file-piece".into()).spawn_scoped(s, move || {
                let mut space = Space::new(PIECE);
                while !stop.load(Ordering::Relaxed) {
                    let at = next.fetch_add(PIECE as u64, Ordering::Relaxed);
                    if at >= len {
                        return;
                    }
                    let r = read_piece(from, &mut space, at, len).and_then(|n| write_piece(to, &mut space, at, n).map(|()| n as u64));
                    let failed = r.is_err();
                    if tell.send(r).is_err() || failed {
                        return;
                    }
                }
            });
            match r {
                Ok(_) => started += 1,
                Err(e) if started == 0 => return Err(e),
                Err(_) => break, // the others do it
            }
        }
        drop(tell);
        let (mut done, mut first) = (0, Ok(()));
        for r in told {
            if first.is_err() {
                continue; // let them end
            }
            first = r.and_then(|n| {
                done += n;
                tick(n)
            });
            if first.is_err() {
                stop.store(true, Ordering::Relaxed);
            }
        }
        first?;
        if done == len { Ok(()) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn every_way_copies_every_byte() {
        let dir = std::env::temp_dir().join(format!("cb-blocks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        let open = |p| File::options().read(true).write(true).open(p).unwrap();
        for len in [1, SECTOR, PIECE - 1, PIECE, PIECE + 1, 5 * PIECE + 777] {
            let data: Vec<u8> = (0..len).map(|i| (i * 31 + i / 4099) as u8).collect();
            std::fs::write(&a, &data).unwrap();
            for ways in [1, 3] {
                let go = |tick: &dyn Fn(u64) -> io::Result<()>, claimed: u64| {
                    File::create(&b).unwrap();
                    let r = pieces(&(0..ways).map(|_| (open(&a), open(&b))).collect::<Vec<_>>(), claimed, tick);
                    open(&b).set_len(claimed).unwrap();
                    r
                };
                let seen = Cell::new(0);
                go(&|n| { seen.set(seen.get() + n); Ok(()) }, len as u64).unwrap();
                assert_eq!(seen.get(), len as u64);
                assert!(std::fs::read(&b).unwrap() == data, "{ways} {len}");
                // Stopped at the first word of it, and a file that got shorter.
                assert!(go(&|_| Err(io::Error::other("stop")), len as u64).is_err());
                assert!(go(&|_| Ok(()), len as u64 + 1).is_err());
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
