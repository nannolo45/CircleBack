//! Reading archives: zip, 7z, tar (plain, .gz, .xz, .bz2, .zst) and single
//! compressed files (.gz, .xz, .bz2, .zst). All decoders are pure Rust, so the
//! same code runs on Windows and Linux.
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

fn suffix(path: &Path) -> Option<(usize, Kind)> {
    let name = logical_name(path)?.to_lowercase();
    SUFFIXES
        .iter()
        .find(|(s, _)| name.len() > s.len() && name.ends_with(s))
        .map(|(s, k)| (s.len(), *k))
}

/// The kind of archive this file is, judged by its name.
pub fn kind(path: &Path) -> Option<Kind> {
    suffix(path).map(|(_, k)| k)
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
        return Err(io::Error::other("not an archive CircleBack can open"));
    };
    let read = Rc::new(Cell::new(0u64));
    let src = Counting {
        inner: open_source(archive)?,
        pos: read.clone(),
    };
    match kind {
        Kind::Zip => extract_zip(src, dest, &read, progress),
        Kind::SevenZ => extract_7z(src, dest, &read, progress),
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
}

/// Read the list of entries without extracting. Tar archives must be read
/// all the way through, so call this off the UI thread.
pub fn list(archive: &Path, limit: usize) -> io::Result<Listing> {
    let Some(kind) = kind(archive) else {
        return Err(io::Error::other("not an archive CircleBack can open"));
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
            return Err(io::Error::other("this archive is protected with a password"));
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
            io::Error::other("this archive is protected with a password")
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
            io::Error::other("this archive is protected with a password")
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
                return Err(io::Error::other(format!(
                    "unsafe name in archive: {}",
                    rel.display()
                )))
            }
        }
        if std::fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(io::Error::other(format!(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(kind(Path::new("a.tar.gz")), Some(Kind::Tar(Codec::Gz)));
        assert_eq!(kind(Path::new("A.TGZ")), Some(Kind::Tar(Codec::Gz)));
        assert_eq!(kind(Path::new("a.7z")), Some(Kind::SevenZ));
        assert_eq!(kind(Path::new("notes.txt.xz")), Some(Kind::Single(Codec::Xz)));
        assert_eq!(kind(Path::new(".gz")), None);
        assert_eq!(kind(Path::new("a.rar")), None);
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
            let r = extract(&p, &out, &mut |_, _| Ok(()));
            println!("{}: {:?}", p.display(), r.as_ref().err());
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
}
