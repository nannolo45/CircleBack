//! Which photo a JPG and a raw file hold, and whether they show the same
//! picture. Raw files carry a JPG made by the camera: that is what a JPG is
//! compared with, so nothing has to be developed. Reads only the parts it needs.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// What a camera notes about a shot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shot {
    pub taken: String,
    /// Parts of the second. Not every camera notes them.
    pub fraction: String,
    pub model: String,
    /// The camera's own software, or the program that saved the file last.
    pub software: String,
}

impl Shot {
    /// The same press of the button, and no other program has saved one since.
    pub fn is(&self, raw: &Shot) -> bool {
        let agree = |a: &str, b: &str| a.is_empty() || b.is_empty() || a == b;
        !self.taken.is_empty()
            && self.taken == raw.taken
            && self.model == raw.model
            && agree(&self.fraction, &raw.fraction)
            && agree(&self.software, &raw.software)
    }
}

const WINDOW: usize = 64 * 1024;

/// A file that is read in pieces.
struct Pieces {
    f: File,
    at: u64,
    have: Vec<u8>,
}

impl Pieces {
    fn open(p: &Path) -> Option<Self> {
        Some(Self { f: File::open(p).ok()?, at: 0, have: Vec::new() })
    }

    fn get(&mut self, at: u64, len: usize) -> Option<&[u8]> {
        let end = at.checked_add(len as u64)?;
        if at < self.at || end > self.at + self.have.len() as u64 {
            self.f.seek(SeekFrom::Start(at)).ok()?;
            self.have.clear();
            (&mut self.f).take(len.max(WINDOW) as u64).read_to_end(&mut self.have).ok()?;
            self.at = at;
        }
        let from = (at - self.at) as usize;
        self.have.get(from..from.checked_add(len)?)
    }

    fn be32(&mut self, at: u64) -> Option<u64> {
        Some(u32::from_be_bytes(self.get(at, 4)?.try_into().ok()?).into())
    }
}

/// What the tables of a TIFF file say; most raw files are such files, and so
/// is the EXIF part of a JPG.
#[derive(Default)]
struct Tables {
    shot: Shot,
    /// Embedded JPGs: where and how long.
    pictures: Vec<(u64, u64)>,
}

fn tables(p: &mut Pieces, base: u64) -> Option<Tables> {
    let little = match p.get(base, 4)? {
        [b'I', b'I', 42, 0] => true,
        [b'M', b'M', 0, 42] => false,
        _ => return None,
    };
    let n16 = |b: &[u8]| u64::from(if little { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) });
    let n32 = |b: &[u8]| u64::from(if little { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) });
    let mut out = Tables::default();
    let mut todo = vec![n32(p.get(base + 4, 4)?)];
    let mut seen = Vec::new();
    while let Some(at) = todo.pop() {
        // A damaged file may lead in circles.
        if at == 0 || seen.contains(&at) || seen.len() >= 24 {
            continue;
        }
        seen.push(at);
        let Some(count) = p.get(base + at, 2).map(n16).filter(|&n| n <= 1000) else { continue };
        let Some(rows) = p.get(base + at + 2, count as usize * 12).map(<[u8]>::to_vec) else { continue };
        if let Some(next) = p.get(base + at + 2 + count * 12, 4).map(n32) {
            todo.push(next);
        }
        let (mut compression, mut jpg, mut strip) = (0, (0, 0), (0, 0));
        for row in rows.as_chunks::<12>().0 {
            let (tag, kind, n) = (n16(row), n16(&row[2..]), n32(&row[4..]));
            let value = if kind == 3 { n16(&row[8..]) } else { n32(&row[8..]) };
            let text = |p: &mut Pieces| -> Option<String> {
                let len = usize::try_from(n).ok().filter(|_| kind == 2 && n <= 200)?;
                let b = if len <= 4 { &row[8..8 + len] } else { p.get(base + value, len)? };
                Some(String::from_utf8_lossy(b).trim_matches(['\0', ' ']).to_owned())
            };
            match tag {
                0x110 => out.shot.model = text(p).filter(|t| !t.is_empty()).unwrap_or(std::mem::take(&mut out.shot.model)),
                0x131 => out.shot.software = text(p).filter(|t| !t.is_empty()).unwrap_or(std::mem::take(&mut out.shot.software)),
                0x9003 => out.shot.taken = text(p).unwrap_or_default(),
                0x9291 => out.shot.fraction = text(p).unwrap_or_default(),
                0x8769 => todo.push(value),
                // Further tables, one or several.
                0x14a if n == 1 => todo.push(value),
                0x14a if n <= 8 => {
                    if let Some(b) = p.get(base + value, n as usize * 4) {
                        todo.extend(b.as_chunks::<4>().0.iter().map(|c| n32(c)));
                    }
                }
                0x103 => compression = value,
                0x201 => jpg.0 = value,
                0x202 => jpg.1 = value,
                0x111 if n == 1 => strip.0 = value,
                0x117 if n == 1 => strip.1 = value,
                _ => {}
            }
        }
        let found = [jpg, if matches!(compression, 6 | 7) { strip } else { (0, 0) }];
        out.pictures.extend(found.iter().filter(|x| x.0 > 0 && x.1 > 0).map(|x| (base + x.0, x.1)));
    }
    Some(out)
}

/// The EXIF tables of the JPG that starts at `start`.
fn jpg_tables(p: &mut Pieces, start: u64) -> Option<Tables> {
    if p.get(start, 2)? != [0xff, 0xd8] {
        return None;
    }
    let mut at = start + 2;
    for _ in 0..12 {
        let &[0xff, marker, a, b] = p.get(at, 4)? else { return None };
        if marker == 0xe1 && p.get(at + 4, 6)? == b"Exif\0\0" {
            return tables(p, at + 10);
        }
        // The picture itself begins.
        if marker == 0xda {
            return None;
        }
        at += 2 + u64::from(u16::from_be_bytes([a, b]));
    }
    None
}

/// Fujifilm's own format: where its JPG is.
fn raf_picture(p: &mut Pieces) -> Option<(u64, u64)> {
    if p.get(0, 15)? != b"FUJIFILMCCD-RAW" {
        return None;
    }
    Some((p.be32(84)?, p.be32(88)?))
}

/// What the camera noted in a JPG or raw file. None where there is nothing, or
/// for raw files of a kind this can't read.
pub fn shot(path: &Path) -> Option<Shot> {
    let mut p = Pieces::open(path)?;
    let t = if let Some((at, _)) = raf_picture(&mut p) {
        jpg_tables(&mut p, at)
    } else {
        jpg_tables(&mut p, 0).or_else(|| tables(&mut p, 0))
    }?;
    let mut s = Some(t.shot).filter(|s| !s.taken.is_empty())?;
    // DNG files are often made by a converter, which puts its own name there.
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dng")) {
        s.software.clear();
    }
    Some(s)
}

/// The largest JPG in a raw file.
pub fn picture_in(raw: &Path) -> Option<Vec<u8>> {
    let mut p = Pieces::open(raw)?;
    let mut found = match raf_picture(&mut p) {
        Some(x) => vec![x],
        None => tables(&mut p, 0)?.pictures,
    };
    found.sort_by_key(|x| std::cmp::Reverse(x.1));
    // The raw data itself can be packed as a kind of JPG that nothing here opens.
    for (at, len) in found.into_iter().filter(|x| x.1 < 200 << 20) {
        p.f.seek(SeekFrom::Start(at)).ok()?;
        let mut b = Vec::new();
        if (&mut p.f).take(len).read_to_end(&mut b).is_ok() && b.len() as u64 == len && size_of(&b).is_some_and(|(w, h)| w.max(h) >= 600) {
            return Some(b);
        }
    }
    None
}

fn size_of(jpg: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::with_format(std::io::Cursor::new(jpg), image::ImageFormat::Jpeg).into_dimensions().ok()
}

/// How far two pictures are apart, 0 to 255.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Apart {
    /// On average.
    pub mean: f32,
    /// In the small spot where they differ most.
    pub spot: f32,
}

impl Apart {
    /// Close enough to be one picture, saved twice at another size.
    pub fn same(self) -> bool {
        self.mean <= 4.0 && self.spot <= 20.0
    }
}

/// Side of the small copies that are compared, and of a spot in them.
const SMALL: u32 = 256;
const SPOT: u32 = 4;

/// Compare a JPG with the one its raw file holds. None when one can't be opened.
/// Another shape (cropped, turned) counts as completely different.
pub fn compare(jpg: &Path, raw: &Path) -> Option<Apart> {
    apart(&std::fs::read(jpg).ok()?, &picture_in(raw)?)
}

fn apart(a: &[u8], b: &[u8]) -> Option<Apart> {
    let ((aw, ah), (bw, bh)) = (size_of(a)?, size_of(b)?);
    let (ra, rb) = (aw as f32 / ah as f32, bw as f32 / bh as f32);
    if (ra / rb - 1.0).abs() > 0.012 {
        return Some(Apart { mean: 255.0, spot: 255.0 });
    }
    let (w, h) = if aw >= ah { (SMALL, (SMALL as f32 / ra) as u32) } else { ((SMALL as f32 * ra) as u32, SMALL) };
    let (w, h) = ((w / SPOT).max(1) * SPOT, (h / SPOT).max(1) * SPOT);
    let small = |x: &[u8]| {
        let i = image::load_from_memory_with_format(x, image::ImageFormat::Jpeg).ok()?.into_rgb8();
        Some(image::imageops::thumbnail(&i, w, h))
    };
    let (a, b) = (small(a)?, small(b)?);
    let (mut sum, mut spot) = (0.0f32, 0.0f32);
    for y in (0..h).step_by(SPOT as usize) {
        for x in (0..w).step_by(SPOT as usize) {
            // The average colour of the spot, so that noise and sharp edges
            // don't count for much.
            let mean = |i: &image::RgbImage| {
                let mut c = [0.0f32; 3];
                for dy in 0..SPOT {
                    for dx in 0..SPOT {
                        for (c, v) in c.iter_mut().zip(i.get_pixel(x + dx, y + dy).0) {
                            *c += f32::from(v) / (SPOT * SPOT) as f32;
                        }
                    }
                }
                c
            };
            let (a, b) = (mean(&a), mean(&b));
            let d = a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            sum += d;
            spot = spot.max(d);
        }
    }
    Some(Apart { mean: sum / (w * h / SPOT / SPOT) as f32, spot })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    /// A picture with large and small shapes.
    pub fn picture(w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let wave = ((u * 40.0).sin() * (v * 31.0).cos() * 60.0 + 120.0) as u8;
            Rgb([wave, (u * 200.0) as u8, if (u - 0.5).hypot(v - 0.5) < 0.2 { 220 } else { (v * 180.0) as u8 }])
        })
    }

    /// A JPG as a camera writes it.
    pub fn jpg(i: &RgbImage, quality: u8, taken: &str, software: &str) -> Vec<u8> {
        let mut plain = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut plain, quality).encode_image(i).unwrap();
        let mut t = b"II\x2a\0\x08\0\0\0".to_vec();
        let texts = [(0x110u16, "X-T5\0".to_owned()), (0x131, format!("{software}\0")), (0x9003, format!("{taken}\0"))];
        // IFD0 with the texts and the way to a second table, with the date.
        let data = 8 + 2 + 3 * 12 + 4;
        let second = data + texts[0].1.len() + texts[1].1.len();
        let row = |tag: u16, kind: u16, n: usize, v: usize| [&tag.to_le_bytes()[..], &kind.to_le_bytes(), &(n as u32).to_le_bytes(), &(v as u32).to_le_bytes()].concat();
        t.extend(3u16.to_le_bytes());
        t.extend(row(0x110, 2, texts[0].1.len(), data));
        t.extend(row(0x131, 2, texts[1].1.len(), data + texts[0].1.len()));
        t.extend(row(0x8769, 4, 1, second));
        t.extend([0; 4]);
        t.extend(texts[0].1.bytes().chain(texts[1].1.bytes()));
        t.extend(1u16.to_le_bytes());
        t.extend(row(0x9003, 2, texts[2].1.len(), second + 2 + 12 + 4));
        t.extend([0; 4]);
        t.extend(texts[2].1.bytes());
        let mut out = vec![0xff, 0xd8, 0xff, 0xe1];
        out.extend(((t.len() + 8) as u16).to_be_bytes());
        out.extend(b"Exif\0\0");
        out.extend(t);
        out.extend(&plain[2..]);
        out
    }

    pub fn raf(jpg: &[u8], more: usize) -> Vec<u8> {
        let mut out = b"FUJIFILMCCD-RAW 0201FF389502X-T5".to_vec();
        out.resize(84, 0);
        out.extend(148u32.to_be_bytes());
        out.extend((jpg.len() as u32).to_be_bytes());
        out.resize(148, 0);
        out.extend(jpg);
        out.resize(out.len() + more, 7);
        out
    }

    #[test]
    fn a_jpg_is_known_by_its_raw() {
        let d = std::env::temp_dir().join(format!("cb-photos-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let big = picture(2400, 1600);
        let small = image::imageops::resize(&big, 1200, 800, image::imageops::FilterType::Triangle);
        let own = "Digital Camera X-T5";
        let raw = d.join("a.raf");
        std::fs::write(&raw, raf(&jpg(&small, 80, "2026:08:26 10:00:00", own), 1000)).unwrap();
        let r = shot(&raw).unwrap();
        assert_eq!((r.model.as_str(), r.taken.as_str(), r.software.as_str()), ("X-T5", "2026:08:26 10:00:00", own));
        let put = |i: &RgbImage, taken: &str, by: &str| {
            let p = d.join("a.jpg");
            std::fs::write(&p, jpg(i, 95, taken, by)).unwrap();
            p
        };
        let p = put(&big, "2026:08:26 10:00:00", own);
        assert!(shot(&p).unwrap().is(&r));
        let c = compare(&p, &raw).unwrap();
        println!("the same: {c:?}");
        assert!(c.same());
        // Another shot, or saved by a program.
        assert!(!shot(&put(&big, "2025:08:26 10:00:00", own)).unwrap().is(&r));
        assert!(!shot(&put(&big, "2026:08:26 10:00:00", "Lightroom")).unwrap().is(&r));
        let mut brighter = big.clone();
        brighter.pixels_mut().for_each(|p| p.0 = p.0.map(|v| v.saturating_add(12)));
        let mut spot = big.clone();
        for (x, y) in (900..960).flat_map(|x| (700..760).map(move |y| (x, y))) {
            spot.put_pixel(x, y, Rgb([90, 90, 90]));
        }
        let cropped = image::imageops::crop_imm(&big, 100, 0, 2000, 1600).to_image();
        let closer = image::imageops::crop_imm(&big, 120, 80, 2160, 1440).to_image();
        for (what, i) in [("brighter", brighter), ("a spot", spot), ("cropped", cropped), ("closer", closer), ("turned", image::imageops::rotate180(&big))] {
            let c = compare(&put(&i, "2026:08:26 10:00:00", own), &raw).unwrap();
            println!("{what}: {c:?}");
            assert!(!c.same(), "{what}");
        }
        std::fs::write(&raw, b"FUJIFILMCCD-RAW ").unwrap();
        assert!(shot(&raw).is_none() && compare(&d.join("a.jpg"), &raw).is_none());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// CB_PHOTOS=folder cargo test -- --ignored real_photos --nocapture
    #[test]
    #[ignore]
    fn real_photos() {
        for e in std::fs::read_dir(std::env::var_os("CB_PHOTOS").unwrap()).unwrap().flatten() {
            let p = picture_in(&e.path());
            println!("{:?}: {:?}, picture {:?}", e.file_name(), shot(&e.path()), p.and_then(|b| size_of(&b)));
        }
    }
}
