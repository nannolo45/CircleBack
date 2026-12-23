//! Reading archives: zip, 7z, rar, tar (plain, .gz, .xz, .bz2, .zst) and
//! single compressed files (.gz, .xz, .bz2, .zst). The decoders are pure Rust
//! except RAR, which uses the UnRAR library (built in, on Windows and Linux).
//!
//! Extraction always writes below one destination folder. Entry names that
//! would leave it (`..`, absolute paths, paths through a link that the archive
//! made) are refused.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

/// How the bytes of a tar or a single file are compressed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec {
    None,
    Gz,
    Xz,
    Bz2,
    Zst,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Zip,
    SevenZ,
    Rar,
    Tar(Codec),
    /// One compressed file, such as `notes.txt.gz`.
    Single(Codec),
}

/// Name suffixes, longest first, with the kind each one means.
const SUFFIXES: &[(&str, Kind)] = &[
    (".tar.gz", Kind::Tar(Codec::Gz)),
    (".tar.xz", Kind::Tar(Codec::Xz)),
    (".tar.bz2", Kind::Tar(Codec::Bz2)),
    (".tar.zst", Kind::Tar(Codec::Zst)),
    (".tgz", Kind::Tar(Codec::Gz)),
    (".txz", Kind::Tar(Codec::Xz)),
    (".tbz2", Kind::Tar(Codec::Bz2)),
    (".tbz", Kind::Tar(Codec::Bz2)),
    (".tzst", Kind::Tar(Codec::Zst)),
    (".tar", Kind::Tar(Codec::None)),
    (".zip", Kind::Zip),
    (".cbz", Kind::Zip),
    (".7z", Kind::SevenZ),
    (".rar", Kind::Rar),
    (".cbr", Kind::Rar),
    (".gz", Kind::Single(Codec::Gz)),
    (".xz", Kind::Single(Codec::Xz)),
    (".bz2", Kind::Single(Codec::Bz2)),
    (".zst", Kind::Single(Codec::Zst)),
];

/// The archive's own name: for a part of a split archive, the name of the
/// whole (`x.7z` for `x.7z.002`, `x.zip` for `x.z01`).
fn logical_name(path: &Path) -> Option<String> {
    crate::volumes::joined_name(path).or_else(|| Some(path.file_name()?.to_string_lossy().into_owned()))
}

fn name_suffix(name: &str) -> Option<(usize, Kind)> {
    let name = name.to_lowercase();
    SUFFIXES
        .iter()
        .find(|(s, _)| name.len() > s.len() && name.ends_with(s))
        .map(|(s, k)| (s.len(), *k))
}

fn suffix(path: &Path) -> Option<(usize, Kind)> {
    name_suffix(&logical_name(path)?)
}

/// The kind of archive a file name says, ignoring splits.
pub fn named_kind(name: &str) -> Option<Kind> {
    name_suffix(name).map(|(_, k)| k)
}

/// The kind of archive this file is, judged by its name; for a numbered part
/// of a file with no archive name (`backup.001`), by the first part's bytes.
pub fn kind(path: &Path) -> Option<Kind> {
    if let Some((_, k)) = suffix(path) {
        return Some(k);
    }
    crate::volumes::joined_name(path)?;
    let set = crate::volumes::set_of(path).ok()??;
    let mut head = [0u8; 8];
    let n = File::open(set.parts.first()?).and_then(|mut f| f.read(&mut head)).ok()?;
    let head = &head[..n];
    if head.starts_with(b"Rar!\x1a\x07") {
        Some(Kind::Rar)
    } else if head.starts_with(&[b'7', b'z', 0xbc, 0xaf, 0x27, 0x1c]) {
        Some(Kind::SevenZ)
    } else if head.starts_with(b"PK\x03\x04") {
        Some(Kind::Zip)
    } else {
        None
    }
}

/// True for files CircleBack can extract.
pub fn is_archive(path: &Path) -> bool {
    kind(path).is_some()
}

/// The name without its archive suffix: `photos.tar.gz` gives `photos`.
pub fn stem(path: &Path) -> String {
    let name = logical_name(path).unwrap_or_default();
    match suffix(path) {
        Some((n, _)) => name[..name.len() - n].to_owned(),
        None => name,
    }
}

/// Reports progress: the entry being written and how many bytes of the
/// archive file have been read so far. An Err stops the extraction (cancel).
pub type Progress<'a> = dyn FnMut(&str, u64) -> io::Result<()> + 'a;

/// Extract `archive` into the folder `dest`, which must exist and should be
/// empty. On error `dest` may hold part of the contents.
pub fn extract(archive: &Path, dest: &Path, progress: &mut Progress) -> io::Result<()> {
    let Some(kind) = kind(archive) else {
        return Err(io::Error::other(tr!("not an archive CircleBack can open")));
    };
    if kind == Kind::Rar {
        return rar::extract(archive, dest, progress);
    }
    let read = Rc::new(Cell::new(0u64));
    let src = Counting {
        inner: open_source(archive)?,
        pos: read.clone(),
    };
    match kind {
        Kind::Zip => extract_zip(src, dest, &read, progress),
        Kind::SevenZ => extract_7z(src, dest, &read, progress),
        Kind::Rar => unreachable!(),
        Kind::Tar(c) => {
            let r = decoder(BufReader::with_capacity(1 << 16, src), c)?;
            extract_tar(r, dest, &read, progress)
        }
        Kind::Single(c) => {
            let mut r = decoder(BufReader::with_capacity(1 << 16, src), c)?;
            let name = stem(archive);
            let out_path = dest.join(if name.is_empty() { "file" } else { &name });
            let mut out = File::create(&out_path)?;
            copy_with_progress(&mut r, &mut out, &name, &read, progress)?;
            if let Ok(m) = std::fs::metadata(archive).and_then(|m| m.modified()) {
                let _ = out.set_modified(m);
            }
            Ok(())
        }
    }
}

/// What an archive holds, for the Extract dialog.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    /// Path inside the archive, size, is a folder. At most `limit` entries.
    pub entries: Vec<(String, u64, bool)>,
    pub files: u64,
    pub size: u64,
    /// The names at the top level (so the dialog can tell whether the
    /// archive already holds a single folder).
    pub tops: Vec<String>,
    /// The contents can't be listed without extracting (a RAR cut into
    /// numbered pieces).
    pub unknown: bool,
}

/// Read the list of entries without extracting. Tar archives must be read
/// all the way through, so call this off the UI thread.
pub fn list(archive: &Path, limit: usize) -> io::Result<Listing> {
    let Some(kind) = kind(archive) else {
        return Err(io::Error::other(tr!("not an archive CircleBack can open")));
    };
    let mut l = Listing::default();
    let mut add = |name: &str, size: u64, dir: bool| {
        let name = name.trim_start_matches("./").trim_end_matches('/');
        if name.is_empty() {
            return;
        }
        if !dir {
            l.files += 1;
            l.size += size;
        }
        let top = name.split(['/', '\\']).next().unwrap_or(name).to_owned();
        if !l.tops.contains(&top) && l.tops.len() < 1000 {
            l.tops.push(top);
        }
        if l.entries.len() < limit {
            l.entries.push((name.to_owned(), size, dir));
        }
    };
    if kind == Kind::Rar {
        match rar::source(archive)? {
            rar::Source::Volumes(first) => {
                for (name, size, dir) in rar::entries(&first)? {
                    add(&name, size, dir);
                }
            }
            rar::Source::Pieces(_) => l.unknown = true,
        }
        return Ok(l);
    }
    let read = Rc::new(Cell::new(0u64));
    let src = Counting { inner: open_source(archive)?, pos: read };
    match kind {
        Kind::Zip => {
            let mut z = zip::ZipArchive::new(BufReader::new(src)).map_err(zip_err)?;
            for i in 0..z.len() {
                let f = z.by_index_raw(i).map_err(zip_err)?;
                let name = f.name().map(|n| n.into_owned()).unwrap_or_default();
                add(&name, f.size(), f.is_dir());
            }
        }
        Kind::SevenZ => {
            let r = sevenz_rust2::ArchiveReader::new(BufReader::new(src), sevenz_rust2::Password::empty())
                .map_err(|e| io::Error::other(e.to_string()))?;
            for f in &r.archive().files {
                add(f.name(), f.size(), f.is_directory());
            }
        }
        Kind::Tar(c) => {
            let r = decoder(BufReader::with_capacity(1 << 16, src), c)?;
            let mut ar = tar::Archive::new(r);
            for e in ar.entries()? {
                let e = e?;
                let name = e.path()?.to_string_lossy().into_owned();
                let dir = e.header().entry_type().is_dir();
                add(&name, e.size(), dir);
            }
        }
        Kind::Single(_) => {
            add(&stem(archive), source_len(archive), false);
        }
        Kind::Rar => unreachable!(),
    }
    Ok(l)
}

/// Detect the real compression from the first bytes, so a mislabeled
/// `.tar.gz` that is a plain tar (common with some downloads) still opens.
fn sniff(r: &mut BufReader<Counting>, named: Codec) -> io::Result<Codec> {
    use std::io::BufRead;
    let head = r.fill_buf()?;
    Ok(if head.starts_with(&[0x1f, 0x8b]) {
        Codec::Gz
    } else if head.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0]) {
        Codec::Xz
    } else if head.starts_with(b"BZh") {
        Codec::Bz2
    } else if head.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        Codec::Zst
    } else if named == Codec::None || head.len() > 262 && &head[257..262] == b"ustar" {
        Codec::None
    } else {
        named
    })
}

fn decoder(mut r: BufReader<Counting>, named: Codec) -> io::Result<Box<dyn Read>> {
    Ok(match sniff(&mut r, named)? {
        Codec::None => Box::new(r),
        Codec::Gz => Box::new(flate2::bufread::MultiGzDecoder::new(r)),
        Codec::Xz => Box::new(lzma_rust2::XzReader::new(r, true)),
        Codec::Bz2 => Box::new(bzip2::bufread::MultiBzDecoder::new(r)),
        Codec::Zst => Box::new(
            ruzstd::decoding::StreamingDecoder::new(r)
                .map_err(|e| io::Error::other(format!("zstd: {e}")))?,
        ),
    })
}

fn copy_with_progress(
    r: &mut dyn Read,
    w: &mut dyn io::Write,
    name: &str,
    read: &Rc<Cell<u64>>,
    progress: &mut Progress,
) -> io::Result<()> {
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        w.write_all(&buf[..n])?;
        progress(name, read.get())?;
    }
}

fn extract_tar(
    r: Box<dyn Read>,
    dest: &Path,
    read: &Rc<Cell<u64>>,
    progress: &mut Progress,
) -> io::Result<()> {
    let mut ar = tar::Archive::new(r);
    ar.set_preserve_mtime(true);
    ar.set_overwrite(true);
    #[cfg(unix)]
    ar.set_unpack_xattrs(false);
    for entry in ar.entries()? {
        let mut entry = entry?;
        let name = entry.path()?.to_string_lossy().into_owned();
        progress(&name, read.get())?;
        // `unpack_in` refuses names that leave `dest`, also through links.
        entry
            .unpack_in(dest)
            .map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
    }
    Ok(())
}

fn extract_zip(
    src: Counting,
    dest: &Path,
    read: &Rc<Cell<u64>>,
    progress: &mut Progress,
) -> io::Result<()> {
    let mut z = zip::ZipArchive::new(BufReader::new(src)).map_err(zip_err)?;
    let mut links = Vec::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(zip_err)?;
        let name = f.name().map(|n| n.into_owned()).unwrap_or_default();
        progress(&name, read.get())?;
        if f.encrypted() {
            return Err(io::Error::other(tr!("this archive is protected with a password")));
        }
        let Some(rel) = f.enclosed_name() else {
            continue;
        };
        let out = safe_join(dest, &rel)?;
        if f.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p)?;
        }
        if f.is_symlink() {
            let mut target = String::new();
            f.read_to_string(&mut target)?;
            // Made last, so no later entry can be written through a link.
            links.push((out, target));
            continue;
        }
        let mut w = File::create(&out)?;
        copy_with_progress(&mut f, &mut w, &name, read, progress)?;
        if let Some(t) = f.last_modified().and_then(zip_time) {
            let _ = w.set_modified(t);
        }
        #[cfg(unix)]
        if let Some(mode) = f.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = w.set_permissions(std::fs::Permissions::from_mode(mode & 0o777));
        }
    }
    for (out, target) in links {
        make_link(&out, &target)?;
    }
    Ok(())
}

#[cfg(unix)]
fn make_link(at: &Path, target: &str) -> io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

#[cfg(not(unix))]
fn make_link(at: &Path, target: &str) -> io::Result<()> {
    // Windows needs special rights for links: keep the target as text.
    std::fs::write(at, target)
}

fn zip_time(t: zip::DateTime) -> Option<std::time::SystemTime> {
    let d = jiff::civil::date(t.year() as i16, t.month() as i8, t.day() as i8);
    let dt = d.at(t.hour() as i8, t.minute() as i8, t.second() as i8, 0);
    let ts = jiff::tz::TimeZone::system().to_ambiguous_timestamp(dt).compatible().ok()?;
    let secs = u64::try_from(ts.as_second()).ok()?;
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
}

fn zip_err(e: zip::result::ZipError) -> io::Error {
    match e {
        zip::result::ZipError::Io(e) => e,
        zip::result::ZipError::UnsupportedArchive(m) if m.contains("assword") => {
            io::Error::other(tr!("this archive is protected with a password"))
        }
        e => io::Error::other(e.to_string()),
    }
}

fn extract_7z(
    src: Counting,
    dest: &Path,
    read: &Rc<Cell<u64>>,
    progress: &mut Progress,
) -> io::Result<()> {
    let mut failure: Option<io::Error> = None;
    let r = sevenz_rust2::decompress_with_extract_fn_and_limits(
        BufReader::new(src),
        dest,
        sevenz_rust2::ExtractLimits::new(),
        |entry, data, path| {
            if let Err(e) = progress(entry.name(), read.get()) {
                failure = Some(e);
                return Err(io::Error::other("cancelled").into());
            }
            sevenz_rust2::default_entry_extract_fn(entry, data, path)
        },
    );
    if let Some(e) = failure {
        return Err(e);
    }
    r.map_err(|e| {
        let m = e.to_string();
        if m.contains("assword") {
            io::Error::other(tr!("this archive is protected with a password"))
        } else {
            io::Error::other(m)
        }
    })
}

/// `dest/rel`, refusing a path that leaves `dest` or passes through a link
/// that already exists below it.
fn safe_join(dest: &Path, rel: &Path) -> io::Result<PathBuf> {
    let mut cur = dest.to_path_buf();
    for c in rel.components() {
        match c {
            Component::Normal(n) => cur.push(n),
            Component::CurDir => {}
            _ => {
                return Err(io::Error::other(trf!(
                    "unsafe name in archive: {}",
                    rel.display()
                )))
            }
        }
        if std::fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(io::Error::other(trf!(
                "archive writes through a link: {}",
                rel.display()
            )));
        }
    }
    Ok(cur)
}

trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

/// The archive's bytes: the file, or all parts of a split archive joined.
fn open_source(archive: &Path) -> io::Result<Box<dyn ReadSeek>> {
    Ok(match crate::volumes::set_of(archive)? {
        Some(set) => Box::new(crate::volumes::Joined::open(&set)?),
        None => Box::new(File::open(archive)?),
    })
}

/// How many bytes extracting reads (all parts of a split archive).
pub fn source_len(archive: &Path) -> u64 {
    match crate::volumes::set_of(archive) {
        Ok(Some(set)) => set.parts.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum(),
        _ => std::fs::metadata(archive).map(|m| m.len()).unwrap_or(0),
    }
}

/// The archive's name, for a split archive the name of the whole.
pub fn whole_name(path: &Path) -> String {
    logical_name(path).unwrap_or_default()
}

/// One path per archive: the parts of a split archive count once.
pub fn one_per_set(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    paths
        .into_iter()
        .filter(|p| seen.insert(parts(p).into_iter().next().unwrap_or_else(|| p.clone())))
        .collect()
}

/// The files that make up this archive (more than one when it is split).
pub fn parts(archive: &Path) -> Vec<PathBuf> {
    match crate::volumes::set_of(archive) {
        Ok(Some(set)) => set.parts,
        _ => vec![archive.to_path_buf()],
    }
}

/// A file reader that remembers how far it has read, for progress.
struct Counting {
    inner: Box<dyn ReadSeek>,
    pos: Rc<Cell<u64>>,
}

impl Read for Counting {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.pos.set(self.pos.get() + n as u64);
        Ok(n)
    }
}

impl Seek for Counting {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let p = self.inner.seek(to)?;
        self.pos.set(p);
        Ok(p)
    }
}

/// RAR, through the UnRAR library (RAR 1.5 to 7, solid and multi-volume),
/// called directly: the callback in the `unrar` crate reads past the end of
/// the next volume's name.
mod rar {
    use super::{Progress, safe_join};
    use crate::volumes::{self, Mode};
    use std::io::{self, Read, Write};
    use std::os::raw::{c_int, c_uint};
    use std::path::{Path, PathBuf};
    use unrar_sys as ffi;

    pub enum Source {
        /// The archive or its first volume; UnRAR finds the other volumes.
        Volumes(PathBuf),
        /// A .rar cut into numbered or lettered pieces, joined first.
        Pieces(volumes::Set),
    }

    pub fn source(archive: &Path) -> io::Result<Source> {
        Ok(match volumes::set_of(archive)? {
            Some(set) if set.mode == Mode::Rar => Source::Volumes(set.parts[0].clone()),
            Some(set) => Source::Pieces(set),
            None => Source::Volumes(archive.to_path_buf()),
        })
    }

    fn password() -> &'static str {
        tr!("this archive is protected with a password, which CircleBack can't open yet")
    }

    /// What the callback saw, for turning a bare error code into a message.
    struct Ctx<'a> {
        /// Called with the bytes unpacked since the last call.
        data: &'a mut dyn FnMut(u64) -> io::Result<()>,
        failed: Option<io::Error>,
        missing_volume: bool,
        password: bool,
    }

    extern "C" fn callback(msg: ffi::UINT, user: ffi::LPARAM, _p1: ffi::LPARAM, p2: ffi::LPARAM) -> c_int {
        if user == 0 {
            return 0;
        }
        // SAFETY: `user` is the Ctx the Archive owns, alive while UnRAR runs.
        let ctx = unsafe { &mut *(user as *mut Ctx) };
        match msg {
            ffi::UCM_CHANGEVOLUME | ffi::UCM_CHANGEVOLUMEW if p2 == ffi::RAR_VOL_ASK => {
                ctx.missing_volume = true;
                -1
            }
            ffi::UCM_PROCESSDATA => match (ctx.data)(p2 as u64) {
                Ok(()) => 0,
                Err(e) => {
                    ctx.failed = Some(e);
                    -1
                }
            },
            ffi::UCM_NEEDPASSWORD | ffi::UCM_NEEDPASSWORDW => {
                ctx.password = true;
                -1
            }
            _ => 0,
        }
    }

    struct Entry {
        name: String,
        size: u64,
        dir: bool,
        encrypted: bool,
    }

    struct Archive<'a> {
        handle: *const ffi::Handle,
        ctx: Box<Ctx<'a>>,
    }

    #[cfg(windows)]
    fn wide(p: &Path) -> Vec<ffi::WCHAR> {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str().encode_wide().chain([0]).collect()
    }

    /// Unix UnRAR takes byte paths (its wide paths go through the locale,
    /// which is "C" here).
    #[cfg(unix)]
    fn bytes(p: &Path) -> io::Result<std::ffi::CString> {
        use std::os::unix::ffi::OsStrExt;
        utf8_locale();
        std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(io::Error::other)
    }

    /// UnRAR turns names between bytes and wide characters with the C
    /// library, which treats them as ASCII until a locale is set. Use the
    /// user's locale when it is UTF-8 (it nearly always is), else C.UTF-8.
    #[cfg(unix)]
    fn utf8_locale() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| unsafe {
            let utf8 = |p: *const std::os::raw::c_char| {
                !p.is_null() && {
                    let s = std::ffi::CStr::from_ptr(p).to_string_lossy().to_lowercase();
                    s.contains("utf-8") || s.contains("utf8")
                }
            };
            if !utf8(libc::setlocale(libc::LC_CTYPE, c"".as_ptr())) {
                libc::setlocale(libc::LC_CTYPE, c"C.UTF-8".as_ptr());
            }
        });
    }

    fn from_wide(w: &[ffi::WCHAR]) -> String {
        let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
        #[cfg(windows)]
        let name = String::from_utf16_lossy(&w[..end]);
        #[cfg(not(windows))]
        let name: String = w[..end].iter().map(|&c| char::from_u32(c as u32).unwrap_or('\u{fffd}')).collect();
        unmap(name)
    }

    /// RAR made on Linux without a UTF-8 locale stores each byte of a name
    /// it couldn't read as U+E000 + byte, after a U+FFFE mark. Put the bytes
    /// back (they are nearly always UTF-8).
    fn unmap(name: String) -> String {
        if !name.contains('\u{fffe}') {
            return name;
        }
        let mut bytes = Vec::with_capacity(name.len());
        for c in name.chars() {
            match c as u32 {
                0xfffe => {}
                b @ 0xe080..=0xe0ff => bytes.push((b - 0xe000) as u8),
                _ => bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    impl<'a> Archive<'a> {
        fn open(path: &Path, mode: c_uint, data: &'a mut dyn FnMut(u64) -> io::Result<()>) -> io::Result<Archive<'a>> {
            let mut ctx = Box::new(Ctx { data, failed: None, missing_volume: false, password: false });
            let user = &mut *ctx as *mut Ctx as ffi::LPARAM;
            #[cfg(windows)]
            let name = wide(path);
            #[cfg(windows)]
            let mut od = ffi::OpenArchiveDataEx::new(name.as_ptr(), mode);
            #[cfg(unix)]
            let name = bytes(path)?;
            #[cfg(unix)]
            let mut od = ffi::OpenArchiveDataEx::new(name.as_ptr(), mode);
            od.callback = Some(callback);
            od.user_data = user;
            // SAFETY: od and the name it points at outlive the call.
            let handle = unsafe { ffi::RAROpenArchiveEx(&od) };
            let mut arc = Archive { handle, ctx };
            if handle.is_null() || od.open_result != 0 {
                let code = if od.open_result != 0 { od.open_result as c_int } else { ffi::ERAR_EOPEN };
                return Err(arc.error(code));
            }
            // SAFETY: a live handle; ctx stays put in its Box.
            unsafe { ffi::RARSetCallback(handle, Some(callback), user) };
            Ok(arc)
        }

        fn error(&mut self, code: c_int) -> io::Error {
            if let Some(e) = self.ctx.failed.take() {
                return e;
            }
            let msg = if self.ctx.password {
                password()
            } else if self.ctx.missing_volume {
                tr!("a later part of this split archive is missing")
            } else {
                match code {
                    ffi::ERAR_MISSING_PASSWORD | ffi::ERAR_BAD_PASSWORD => password(),
                    ffi::ERAR_BAD_DATA => tr!("the archive is damaged (a file failed its check)"),
                    ffi::ERAR_BAD_ARCHIVE | ffi::ERAR_UNKNOWN_FORMAT => tr!("the archive is damaged or not a RAR archive"),
                    ffi::ERAR_EOPEN => tr!("could not open the archive"),
                    ffi::ERAR_ECREATE => tr!("could not create a file in the destination"),
                    ffi::ERAR_EREAD => tr!("could not read the archive"),
                    ffi::ERAR_EWRITE => tr!("could not write a file (is the disk full?)"),
                    ffi::ERAR_NO_MEMORY => tr!("not enough memory to unpack this archive"),
                    ffi::ERAR_EREFERENCE => tr!("a file refers to another one that is missing"),
                    _ => return io::Error::other(format!("RAR error {code}")),
                }
            };
            io::Error::other(msg)
        }

        fn next(&mut self) -> io::Result<Option<Entry>> {
            let mut h = Box::<ffi::HeaderDataEx>::default();
            // SAFETY: a live handle and a header the size UnRAR expects.
            let code = unsafe { ffi::RARReadHeaderEx(self.handle, &mut *h) };
            match code {
                ffi::ERAR_SUCCESS => Ok(Some(Entry {
                    name: from_wide(&h.filename_w),
                    size: (h.unp_size as u64) | ((h.unp_size_high as u64) << 32),
                    dir: h.flags & ffi::RHDF_DIRECTORY != 0,
                    encrypted: h.flags & ffi::RHDF_ENCRYPTED != 0,
                })),
                ffi::ERAR_END_ARCHIVE => Ok(None),
                c => Err(self.error(c)),
            }
        }

        /// Skip the entry just read, or extract it to the file `to`.
        fn process(&mut self, to: Option<&Path>) -> io::Result<()> {
            let op = if to.is_some() { ffi::RAR_EXTRACT } else { ffi::RAR_SKIP };
            // SAFETY: a live handle; the name outlives the call.
            #[cfg(windows)]
            let code = {
                let name = to.map(wide);
                unsafe {
                    ffi::RARProcessFileW(self.handle, op, std::ptr::null(), name.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()))
                }
            };
            #[cfg(unix)]
            let code = {
                let name = to.map(bytes).transpose()?;
                unsafe {
                    ffi::RARProcessFile(self.handle, op, std::ptr::null(), name.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()))
                }
            };
            if code == ffi::ERAR_SUCCESS { Ok(()) } else { Err(self.error(code)) }
        }

        fn report(&mut self, n: u64) -> io::Result<()> {
            (self.ctx.data)(n)
        }
    }

    impl Drop for Archive<'_> {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: closed once, here.
                unsafe { ffi::RARCloseArchive(self.handle) };
            }
        }
    }

    /// Path, unpacked size and is-a-folder of every entry.
    pub fn entries(first: &Path) -> io::Result<Vec<(String, u64, bool)>> {
        let mut none = |_| Ok(());
        let mut arc = Archive::open(first, ffi::RAR_OM_LIST, &mut none)?;
        let mut v = Vec::new();
        while let Some(e) = arc.next()? {
            v.push((e.name.replace('\\', "/"), e.size, e.dir));
            arc.process(None)?;
        }
        // RAR lists a folder after what it holds.
        v.sort_by(|a, b| a.0.split('/').cmp(b.0.split('/')));
        Ok(v)
    }

    /// Removes the joined copy of the pieces when extraction ends.
    struct Temp(PathBuf);

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    pub fn extract(archive: &Path, dest: &Path, progress: &mut Progress) -> io::Result<()> {
        let total = super::source_len(archive).max(1);
        // Progress runs to `total`: all of it for extracting, or half for
        // joining the pieces and half for extracting.
        let (first, _temp, from) = match source(archive)? {
            Source::Volumes(f) => (f, None, 0),
            Source::Pieces(set) => {
                let dir_name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let path = dest.with_file_name(format!("{dir_name}-joined.rar"));
                let temp = Temp(path.clone());
                let mut src = volumes::Joined::open(&set)?;
                let mut out = std::fs::File::create(&path)?;
                let mut buf = vec![0u8; 1 << 20];
                let mut copied = 0u64;
                loop {
                    let n = src.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    out.write_all(&buf[..n])?;
                    copied += n as u64;
                    progress(tr!("Joining the parts"), copied / 2)?;
                }
                drop(out);
                (path, Some(temp), total / 2)
            }
        };
        let unpacked: u64 = entries(&first)?.iter().filter(|e| !e.2).map(|e| e.1).sum::<u64>().max(1);
        let name = std::cell::RefCell::new(String::new());
        let mut done = 0u64;
        let mut on_data = |n: u64| {
            done += n;
            let at = from + ((done.min(unpacked) as u128 * (total - from) as u128) / unpacked as u128) as u64;
            progress(&name.borrow(), at)
        };
        let mut arc = Archive::open(&first, ffi::RAR_OM_EXTRACT, &mut on_data)?;
        while let Some(e) = arc.next()? {
            *name.borrow_mut() = e.name.clone();
            arc.report(0)?;
            if e.encrypted {
                return Err(io::Error::other(password()));
            }
            let out = safe_join(dest, Path::new(&e.name))?;
            if e.dir {
                std::fs::create_dir_all(&out)?;
                arc.process(None)?;
            } else {
                if let Some(p) = out.parent() {
                    std::fs::create_dir_all(p)?;
                }
                arc.process(Some(&out))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(kind(Path::new("a.tar.gz")), Some(Kind::Tar(Codec::Gz)));
        assert_eq!(kind(Path::new("A.TGZ")), Some(Kind::Tar(Codec::Gz)));
        assert_eq!(kind(Path::new("a.7z")), Some(Kind::SevenZ));
        assert_eq!(kind(Path::new("notes.txt.xz")), Some(Kind::Single(Codec::Xz)));
        assert_eq!(kind(Path::new("a.rar")), Some(Kind::Rar));
        assert_eq!(kind(Path::new("a.r07")), Some(Kind::Rar));
        assert_eq!(kind(Path::new("a.doc")), None);
        assert_eq!(kind(Path::new(".gz")), None);
        assert_eq!(stem(Path::new("/x/photos.tar.gz")), "photos");
        assert_eq!(stem(Path::new("/x/My.Files.zip")), "My.Files");
        assert_eq!(stem(Path::new("/x/notes.txt.gz")), "notes.txt");
    }

    #[test]
    fn refuses_escape() {
        let d = Path::new("/tmp/x");
        assert!(safe_join(d, Path::new("../etc/passwd")).is_err());
        assert!(safe_join(d, Path::new("/etc/passwd")).is_err());
        assert_eq!(safe_join(d, Path::new("a/./b")).unwrap(), d.join("a/b"));
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cb-arch-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn make_tar(dir: &Path) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        let data = b"hello tar";
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, "top/inner/a.txt", &data[..]).unwrap();
        let _ = dir;
        b.into_inner().unwrap()
    }

    #[test]
    fn tar_gz_and_single() {
        use std::io::Write;
        let d = tmp("tgz");
        let raw = make_tar(&d);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&raw).unwrap();
        let arch = d.join("t.tar.gz");
        std::fs::write(&arch, gz.finish().unwrap()).unwrap();
        let out = d.join("out");
        std::fs::create_dir(&out).unwrap();
        let mut seen = 0;
        extract(&arch, &out, &mut |_, _| {
            seen += 1;
            Ok(())
        })
        .unwrap();
        assert!(seen > 0);
        assert_eq!(std::fs::read(out.join("top/inner/a.txt")).unwrap(), b"hello tar");

        // A plain tar named .tar.gz still opens.
        let arch2 = d.join("plain.tar.gz");
        std::fs::write(&arch2, &raw).unwrap();
        let out2 = d.join("out2");
        std::fs::create_dir(&out2).unwrap();
        extract(&arch2, &out2, &mut |_, _| Ok(())).unwrap();
        assert!(out2.join("top/inner/a.txt").exists());

        // Single file .gz
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(b"just text").unwrap();
        let single = d.join("notes.txt.gz");
        std::fs::write(&single, gz.finish().unwrap()).unwrap();
        let out3 = d.join("out3");
        std::fs::create_dir(&out3).unwrap();
        extract(&single, &out3, &mut |_, _| Ok(())).unwrap();
        assert_eq!(std::fs::read(out3.join("notes.txt")).unwrap(), b"just text");

        // Cancel stops it.
        let out4 = d.join("out4");
        std::fs::create_dir(&out4).unwrap();
        let r = extract(&arch, &out4, &mut |_, _| Err(io::Error::other("cancelled")));
        assert!(r.is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Extract every archive in a folder made by other tools:
    /// CB_ARCHIVES=/tmp/samples cargo test -- --ignored samples
    #[test]
    #[ignore]
    fn samples() {
        let dir = PathBuf::from(std::env::var("CB_ARCHIVES").unwrap());
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if !is_archive(&p) {
                continue;
            }
            let out = dir.join(format!("out-{}", p.file_name().unwrap().to_string_lossy()));
            let _ = std::fs::remove_dir_all(&out);
            std::fs::create_dir(&out).unwrap();
            let mut last = 0;
            let r = extract(&p, &out, &mut |_, d| {
                last = d;
                Ok(())
            });
            let l = list(&p, 5).map(|l| (l.files, l.size, l.unknown));
            println!("{}: {:?} progress {last}/{} list {:?}", p.display(), r.as_ref().err(), source_len(&p), l);
        }
    }

    #[test]
    fn listing() {
        let d = tmp("list");
        let arch = d.join("t.tar");
        std::fs::write(&arch, make_tar(&d)).unwrap();
        let l = list(&arch, 10).unwrap();
        assert_eq!(l.files, 1);
        assert_eq!(l.size, 9);
        assert_eq!(l.tops, vec!["top".to_owned()]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn seven_z_roundtrip() {
        let d = tmp("7z");
        std::fs::create_dir_all(d.join("src/sub")).unwrap();
        std::fs::write(d.join("src/sub/b.txt"), b"seven").unwrap();
        let arch = d.join("s.7z");
        sevenz_rust2::compress_to_path(d.join("src"), &arch).unwrap();
        let out = d.join("out");
        std::fs::create_dir(&out).unwrap();
        extract(&arch, &out, &mut |_, _| Ok(())).unwrap();
        assert_eq!(std::fs::read(out.join("sub/b.txt")).unwrap(), b"seven");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// RAR test files (made with RAR 7.12 and, for RAR 4 old-style volumes,
    /// RAR 6.24), copied into a fresh folder.
    fn rar_files(tag: &str) -> PathBuf {
        let d = tmp(tag);
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/rar");
        for e in std::fs::read_dir(src).unwrap() {
            let e = e.unwrap();
            std::fs::copy(e.path(), d.join(e.file_name())).unwrap();
        }
        d
    }

    #[test]
    fn rar_volumes() {
        for (open, whole, last) in [
            ("vols.part2.rar", "vols.rar", "vols.part3.rar"),
            ("old4.r01", "old4.rar", "old4.r01"),
        ] {
            let d = rar_files(&format!("rar-{whole}"));
            let p = d.join(open);
            assert!(is_archive(&p));
            assert_eq!(kind(&p), Some(Kind::Rar));
            assert_eq!(whole_name(&p), whole);
            assert_eq!(stem(&p), whole.trim_end_matches(".rar"));
            assert_eq!(parts(&p).len(), 3);
            let l = list(&p, 10).unwrap();
            assert_eq!((l.files, l.size, l.unknown), (2, 40004, false));
            let names: Vec<&str> = l.entries.iter().map(|e| e.0.as_str()).collect();
            assert_eq!(names, ["dir", "dir/data.bin", "dir/è ❤.txt"]);
            let out = d.join("out");
            std::fs::create_dir(&out).unwrap();
            let mut seen = 0;
            extract(&p, &out, &mut |_, n| {
                seen = n;
                Ok(())
            })
            .unwrap();
            assert_eq!(seen, source_len(&p));
            assert_eq!(std::fs::read(out.join("dir/è ❤.txt")).unwrap(), b"ciao");
            assert_eq!(std::fs::metadata(out.join("dir/data.bin")).unwrap().len(), 40000);
            // Stopping from the progress callback stops inside a file.
            let out = d.join("stop");
            std::fs::create_dir(&out).unwrap();
            let r = extract(&p, &out, &mut |_, n| if n > 0 { Err(io::Error::other("cancelled")) } else { Ok(()) });
            assert_eq!(r.unwrap_err().to_string(), "cancelled");
            // A missing last part.
            std::fs::remove_file(d.join(last)).unwrap();
            let out = d.join("short");
            std::fs::create_dir(&out).unwrap();
            let e = extract(&d.join(whole.replace(".rar", if whole == "vols.rar" { ".part1.rar" } else { ".rar" })), &out, &mut |_, _| Ok(()));
            assert!(e.unwrap_err().to_string().contains("missing"));
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn rar_pieces_and_password() {
        let d = rar_files("rar-pieces");
        let data = std::fs::read(d.join("small.rar")).unwrap();
        for (k, chunk) in data.chunks(40).enumerate() {
            std::fs::write(d.join(format!("cut.rar.{:03}", k + 1)), chunk).unwrap();
            std::fs::write(d.join(format!("abc.rar.a{}", (b'a' + k as u8) as char)), chunk).unwrap();
        }
        for name in ["cut.rar.002", "abc.rar.ab"] {
            let p = d.join(name);
            assert_eq!(kind(&p), Some(Kind::Rar), "{name}");
            assert!(list(&p, 5).unwrap().unknown);
            let out = d.join(format!("out-{name}"));
            std::fs::create_dir(&out).unwrap();
            extract(&p, &out, &mut |_, _| Ok(())).unwrap();
            assert_eq!(std::fs::read(out.join("dir/è ❤.txt")).unwrap(), b"ciao");
            // The joined copy is gone.
            assert_eq!(std::fs::read_dir(&d).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains("joined")).count(), 0);
        }
        let out = d.join("locked");
        std::fs::create_dir(&out).unwrap();
        let e = extract(&d.join("locked.rar"), &out, &mut |_, _| Ok(())).unwrap_err();
        assert!(e.to_string().contains("password"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

}
