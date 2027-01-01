//! Batch rename of a whole selection: the names from date taken and camera,
//! one name for the files of a shot (RAF and JPG), and the files with a photo's
//! edits (XMP), which find it by its name and so are renamed along with it.

use crate::batch::{self, Photo, Spec, split_ext};
use crate::sidecars;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct Item {
    pub path: PathBuf,
    pub name: String,
    pub modified: Option<SystemTime>,
}

/// A line of the preview.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub path: PathBuf,
    pub old: String,
    pub new: String,
    /// Why it can't get this name (`bad`), or why it keeps its own.
    pub note: Option<String>,
    pub bad: bool,
    /// Edits that go along with the photo above.
    pub along: bool,
}

impl Row {
    pub fn changes(&self) -> bool {
        self.old != self.new
    }
}

/// What lies in a folder. Names that can belong together are kept together, so
/// that not every photo has to be held against every file.
#[derive(Debug, Default)]
struct Folder {
    names: Vec<String>,
    like: HashMap<String, Vec<String>>,
}

/// The photo's name without extension that `name` may belong to: as it is, and
/// without the number of a version.
fn stems(name: &str) -> Vec<String> {
    let stem = sidecars::named(name).map_or(split_ext(name).0, |n| n.stem);
    let mut out = vec![stem.to_lowercase()];
    if let Some((s, v)) = stem.rsplit_once('_')
        && !s.is_empty()
        && v.bytes().all(|b| b.is_ascii_digit())
    {
        out.push(s.to_lowercase());
    }
    out
}

impl Folder {
    fn new(names: Vec<String>) -> Self {
        let mut like: HashMap<String, Vec<String>> = HashMap::new();
        for n in &names {
            for s in stems(n) {
                like.entry(s).or_default().push(n.clone());
            }
        }
        Self { names, like }
    }

    fn near(&self, photo: &str) -> &[String] {
        self.like.get(&split_ext(photo).0.to_lowercase()).map_or(&[], Vec::as_slice)
    }

    /// The files with the edits of `photo`.
    fn sides(&self, photo: &str) -> Vec<&str> {
        if !sidecars::is_photo(photo) {
            return Vec::new();
        }
        sidecars::of(photo, self.near(photo)).into_iter().map(|x| x.0).collect()
    }

    /// The photos whose edits `side` holds.
    fn owners(&self, side: &str) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for p in stems(side).iter().filter_map(|s| self.like.get(s)).flatten() {
            if !out.contains(&p.as_str()) && self.sides(p).contains(&side) {
                out.push(p);
            }
        }
        out
    }
}

/// The folders the items are in. None: it can't be read.
#[derive(Debug, Default)]
pub struct Around(HashMap<PathBuf, Option<Folder>>);

fn folder_of(p: &Path) -> PathBuf {
    p.parent().unwrap_or(Path::new("")).to_path_buf()
}

impl Around {
    fn read(items: &[Item]) -> Self {
        let mut out = HashMap::new();
        for i in items {
            out.entry(folder_of(&i.path)).or_insert_with_key(|d| {
                let names = std::fs::read_dir(d).and_then(|r| r.map(|e| Ok(e?.file_name())).collect::<std::io::Result<Vec<_>>>());
                Some(Folder::new(names.ok()?.into_iter().filter_map(|n| n.into_string().ok()).collect()))
            });
        }
        Self(out)
    }

    fn at(&self, dir: &Path) -> Option<&Folder> {
        self.0.get(dir)?.as_ref()
    }
}

/// The files with the edits of the photo `from` that get a new name when it is
/// called `to`. Err: why it can't be.
pub fn along(from: &Path, to: &Path) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let (Some(dir), Some(old), Some(new)) = (from.parent(), from.file_name().and_then(|n| n.to_str()), to.file_name().and_then(|n| n.to_str())) else { return Ok(Vec::new()) };
    if !sidecars::is_photo(old) || !sidecars::is_photo(new) || from.is_dir() {
        return Ok(Vec::new());
    }
    let names = std::fs::read_dir(dir).and_then(|r| r.map(|e| Ok(e?.file_name())).collect::<std::io::Result<Vec<_>>>());
    let names = names.map_err(|e| format!("{}: {e}", dir.display()))?;
    let f = Folder::new(names.into_iter().filter_map(|n| n.into_string().ok()).collect());
    let sides = f.sides(old);
    let mut near = f.near(new).to_vec();
    near.retain(|n| n != old && !sides.contains(&n.as_str()));
    near.push(new.to_owned());
    if let Some((n, _)) = sidecars::of(new, &near).first() {
        return Err(format!("{n}: {}", tr!("another photo's edits have this name")));
    }
    let mut out = Vec::new();
    for side in sides {
        if let Some(o) = f.owners(side).into_iter().find(|o| *o != old) {
            return Err(format!("{side}: {}", trf!("also belongs to {o}")));
        }
        let Some(n) = sidecars::renamed(side, old, new, f.near(old)).filter(|n| n != side) else { continue };
        out.push((dir.join(side), dir.join(n)));
    }
    Ok(out)
}

/// Which of some files are the same shot: a photo, its JPG, and their edits.
pub struct Shots(HashSet<(PathBuf, String)>);

impl Shots {
    pub fn new<'a>(files: impl Iterator<Item = &'a Path>) -> Self {
        let photos = files.filter_map(|p| {
            let n = p.file_name()?.to_str().filter(|n| sidecars::is_photo(n))?;
            Some((folder_of(p), split_ext(n).0.to_lowercase()))
        });
        Self(photos.collect())
    }

    /// None: neither one of the photos nor the edits of one.
    pub fn of(&self, p: &Path) -> Option<(PathBuf, String)> {
        let n = p.file_name()?.to_str()?;
        if !sidecars::is_photo(n) && sidecars::named(n).is_none() {
            return None;
        }
        let dir = folder_of(p);
        // A photo can be called "a_01" itself, so that comes first.
        stems(n).into_iter().map(|s| (dir.clone(), s)).find(|k| self.0.contains(k))
    }
}

/// Before renamed photos get their old names back: the edits next to them that
/// aren't in `moves` and go along. Err: this photo can't go back, and why.
pub fn along_back(moves: &[(PathBuf, PathBuf)]) -> Vec<Result<(PathBuf, PathBuf), (PathBuf, String)>> {
    let leaving: HashSet<&Path> = moves.iter().map(|m| m.0.as_path()).collect();
    let mut folders: HashMap<PathBuf, Option<Folder>> = HashMap::new();
    let mut added = HashSet::new();
    let mut out = Vec::new();
    for (now, was) in moves {
        let (Some(a), Some(b)) = (now.file_name().and_then(|n| n.to_str()), was.file_name().and_then(|n| n.to_str())) else { continue };
        let dir = folder_of(now);
        if a == b || !sidecars::is_photo(a) || !sidecars::is_photo(b) || folder_of(was) != dir {
            continue;
        }
        let f = folders.entry(dir.clone()).or_insert_with(|| {
            let names = std::fs::read_dir(&dir).and_then(|r| r.map(|e| Ok(e?.file_name())).collect::<std::io::Result<Vec<_>>>());
            Some(Folder::new(names.ok()?.into_iter().filter_map(|n| n.into_string().ok()).collect()))
        });
        let Some(f) = f else { continue };
        let stays = |n: &str| !leaving.contains(dir.join(n).as_path());
        let sides: Vec<&str> = f.sides(a).into_iter().filter(|s| stays(s)).collect();
        // Edits that are there already, with no photo of that name.
        let mut near = f.near(b).to_vec();
        near.retain(|n| stays(n) && !sides.contains(&n.as_str()));
        near.push(b.to_owned());
        if let Some((n, _)) = sidecars::of(b, &near).first() {
            out.push(Err((now.clone(), format!("{n}: {}", tr!("another photo's edits have this name")))));
            continue;
        }
        if let Some((side, o)) = sides.iter().find_map(|s| f.owners(s).into_iter().find(|o| *o != a && stays(o)).map(|o| (s, o))) {
            out.push(Err((now.clone(), format!("{side}: {}", trf!("also belongs to {o}")))));
            continue;
        }
        for s in sides {
            if let Some(n) = sidecars::renamed(s, a, b, f.near(a)).filter(|n| n != s)
                && added.insert(dir.join(s))
            {
                out.push(Ok((dir.join(s), dir.join(n))));
            }
        }
    }
    out
}

/// "2026:08:26 10:00:00" and the camera, as names have them.
fn in_names(taken: &str, model: &str) -> Photo {
    let b = taken.as_bytes();
    let digits = b.len() >= 19 && b[..19].iter().enumerate().all(|(k, c)| matches!(k, 4 | 7 | 10 | 13 | 16) || c.is_ascii_digit());
    let between = |from: usize, lo: u32, hi: u32| taken[from..from + 2].parse().is_ok_and(|n: u32| (lo..=hi).contains(&n));
    // Cameras without a set clock write zeros.
    let (day, time) = if digits && &taken[..4] != "0000" && between(5, 1, 12) && between(8, 1, 31) {
        (format!("{}-{}-{}", &taken[..4], &taken[5..7], &taken[8..10]), format!("{}-{}-{}", &taken[11..13], &taken[14..16], &taken[17..19]))
    } else {
        Default::default()
    };
    let camera: String = model.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '-' } else { c }).collect();
    Photo { day, time, camera: camera.trim_matches([' ', '.']).to_owned() }
}

/// What is missing in `a`, from `b`.
fn fill(a: &mut Photo, b: Photo) {
    if a.day.is_empty() {
        (a.day, a.time) = (b.day, b.time);
    }
    if a.camera.is_empty() {
        a.camera = b.camera;
    }
}

/// What the camera noted in the photo, or else what its edits say about it.
fn photo(path: &Path, sides: &[PathBuf]) -> Photo {
    let mut out = crate::photos::shot(path).map(|s| in_names(&s.taken, &s.model)).unwrap_or_default();
    let full = |p: &Photo| !p.day.is_empty() && !p.camera.is_empty();
    if !full(&out)
        && let Some((taken, model)) = crate::meta::taken(path)
    {
        fill(&mut out, in_names(&taken, &model));
    }
    for s in sides {
        if full(&out) {
            break;
        }
        if let Some(a) = sidecars::about(s) {
            fill(&mut out, in_names(&a.shot.taken, &a.shot.model));
        }
    }
    out
}

/// Reads what the names need, in the background.
pub struct Reader {
    items: Arc<Vec<Item>>,
    around: Option<Arc<Around>>,
    around_rx: Receiver<Around>,
    photos: Option<Vec<Photo>>,
    photos_rx: Option<Receiver<Vec<Photo>>>,
    read: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    /// The names as they were last worked out, and for what.
    last: Option<(Spec, Arc<Vec<Row>>)>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Reader {
    pub fn new(ctx: &egui::Context, items: Vec<Item>) -> Self {
        let items = Arc::new(items);
        let (tx, around_rx) = channel();
        let (i, ctx) = (items.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Around::read(&i));
            ctx.request_repaint();
        });
        Self { items, around: None, around_rx, photos: None, photos_rx: None, read: Arc::default(), stop: Arc::default(), last: None }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// The new names, or how many photos are read by now.
    pub fn rows(&mut self, ctx: &egui::Context, spec: &Spec) -> Result<Arc<Vec<Row>>, usize> {
        if self.around.is_none() {
            self.around = self.around_rx.try_recv().ok().map(Arc::new);
        }
        let Some(around) = self.around.clone() else { return Err(0) };
        if spec.needs_photos() && self.photos.is_none() {
            let rx = self.photos_rx.get_or_insert_with(|| {
                let (tx, rx) = channel();
                let (items, around, read, stop, ctx) = (self.items.clone(), around.clone(), self.read.clone(), self.stop.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let _ = tx.send(read_photos(&items, &around, &read, &stop));
                    ctx.request_repaint();
                });
                rx
            });
            self.photos = rx.try_recv().ok();
            self.last = None;
            if self.photos.is_none() {
                return Err(self.read.load(Ordering::Relaxed));
            }
        }
        if let Some((_, rows)) = self.last.as_ref().filter(|(s, _)| s == spec) {
            return Ok(rows.clone());
        }
        let rows = Arc::new(plan(&self.items, spec, &around, self.photos.as_deref().unwrap_or_default()));
        self.last = Some((spec.clone(), rows.clone()));
        Ok(rows)
    }
}

fn read_photos(items: &[Item], around: &Around, read: &AtomicUsize, stop: &AtomicBool) -> Vec<Photo> {
    let next = AtomicUsize::new(0);
    let mut out = vec![Photo::default(); items.len()];
    std::thread::scope(|s| {
        let work = || {
            let mut mine = Vec::new();
            while !stop.load(Ordering::Relaxed) {
                let k = next.fetch_add(1, Ordering::Relaxed);
                let Some(i) = items.get(k) else { break };
                if sidecars::is_photo(&i.name) {
                    let dir = folder_of(&i.path);
                    let sides: Vec<PathBuf> = around.at(&dir).map(|f| f.sides(&i.name)).unwrap_or_default().into_iter().map(|n| dir.join(n)).collect();
                    mine.push((k, photo(&i.path, &sides)));
                }
                read.fetch_add(1, Ordering::Relaxed);
            }
            mine
        };
        let all: Vec<_> = (0..items.len().min(8)).map(|_| s.spawn(work)).collect();
        for (k, p) in all.into_iter().filter_map(|t| t.join().ok()).flatten() {
            out[k] = p;
        }
    });
    out
}

/// The files of one shot.
struct Group {
    items: Vec<usize>,
    photo: Photo,
}

fn groups(items: &[Item], of: impl Iterator<Item = usize>, spec: &Spec, photos: &[Photo]) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    let mut by_stem: HashMap<(PathBuf, String), Vec<usize>> = HashMap::new();
    for k in of {
        let i = &items[k];
        let p = photos.get(k).cloned().unwrap_or_default();
        if !spec.tells_ext() || !sidecars::is_photo(&i.name) {
            out.push(Group { items: vec![k], photo: p });
            continue;
        }
        let known = by_stem.entry((folder_of(&i.path), split_ext(&i.name).0.to_lowercase())).or_default();
        // Cameras start to count anew: the same name can be another shot.
        let same = known.iter().copied().find(|&g| {
            let o = &out[g].photo;
            p.day.is_empty() || o.day.is_empty() || (&p.day, &p.time) == (&o.day, &o.time)
        });
        match same {
            Some(g) => {
                let g = &mut out[g];
                g.items.push(k);
                let (mut first, second) = if sidecars::is_raw_name(&i.name) { (p, g.photo.clone()) } else { (g.photo.clone(), p) };
                fill(&mut first, second);
                g.photo = first;
            }
            None => {
                known.push(out.len());
                out.push(Group { items: vec![k], photo: p });
            }
        }
    }
    out
}

/// The new names of `items` and of the edits that go along. `photos`: what the
/// cameras noted, in the same order, if the names need it.
fn plan(items: &[Item], spec: &Spec, around: &Around, photos: &[Photo]) -> Vec<Row> {
    let dirs: Vec<PathBuf> = items.iter().map(|i| folder_of(&i.path)).collect();
    let chosen: HashMap<(&Path, &str), usize> = items.iter().enumerate().map(|(k, i)| ((dirs[k].as_path(), i.name.as_str()), k)).collect();
    let sides: Vec<Vec<&str>> = items.iter().enumerate().map(|(k, i)| around.at(&dirs[k]).map(|f| f.sides(&i.name)).unwrap_or_default()).collect();
    let mut follows: HashSet<(&Path, &str)> = sides.iter().enumerate().flat_map(|(k, s)| s.iter().map(|n| (dirs[k].as_path(), *n)).collect::<Vec<_>>()).collect();
    let replaced = |k: usize| spec.name(&items[k].name, items[k].modified, 0, &Photo::default()).map(|n| n.trim().to_owned());
    if spec.mode == batch::Mode::Replace {
        // The text may be in the names of the edits only.
        for (k, s) in sides.iter().enumerate().filter(|(k, _)| replaced(*k).as_ref() == Ok(&items[*k].name)) {
            for n in s.iter().filter(|n| chosen.contains_key(&(dirs[k].as_path(), **n))) {
                follows.remove(&(dirs[k].as_path(), *n));
            }
        }
    }
    let own = |k: usize| !follows.contains(&(dirs[k].as_path(), items[k].name.as_str()));

    // What stays in each folder as it is.
    let mut rest: HashMap<&Path, HashSet<String>> = HashMap::new();
    for d in &dirs {
        rest.entry(d).or_insert_with(|| {
            let goes = |n: &&String| chosen.contains_key(&(d.as_path(), n.as_str())) || follows.contains(&(d.as_path(), n.as_str()));
            around.at(d).map(|f| f.names.iter().filter(|n| !goes(n)).map(|n| n.to_lowercase()).collect()).unwrap_or_default()
        });
    }
    // Edits that lie there already would become this photo's.
    let adopts = |k: usize, new: &str| {
        if !sidecars::is_photo(new) {
            return false;
        }
        let mut near: Vec<String> = around.at(&dirs[k]).map(|f| f.near(new).to_vec()).unwrap_or_default();
        near.retain(|n| rest[dirs[k].as_path()].contains(&n.to_lowercase()));
        near.push(new.to_owned());
        !sidecars::of(new, &near).is_empty()
    };
    let there = |k: usize, new: &str| rest[dirs[k].as_path()].contains(&new.to_lowercase());

    let mut names: Vec<(String, Option<String>)> = items.iter().map(|i| (i.name.clone(), None)).collect();
    let mut used: HashSet<(&Path, String)> = HashSet::new();
    let stem = |n: &str| split_ext(n).0.to_lowercase();
    let mut number = u64::from(spec.start);
    let mut named = Vec::new();
    for g in groups(items, (0..items.len()).filter(|&k| own(k)), spec, photos) {
        let new: Result<Vec<String>, _> = g.items.iter().map(|&k| spec.name(&items[k].name, items[k].modified, number, &g.photo).map(|n| n.trim().to_owned())).collect();
        match new {
            Ok(new) => {
                number += 1;
                named.push((g, new));
            }
            Err(why) => {
                for k in g.items {
                    names[k].1 = Some(why.to_owned());
                    used.insert((&dirs[k], stem(&items[k].name)));
                }
            }
        }
    }
    for (g, mut new) in named {
        // Shots of the same second, and of the same day if that is all there is.
        if spec.needs_photos() && !spec.has_number() {
            let plain = new.clone();
            let mut n = 2;
            while g.items.iter().zip(&new).any(|(&k, x)| used.contains(&(dirs[k].as_path(), stem(x))) || there(k, x) || adopts(k, x)) {
                for ((new, plain), &k) in new.iter_mut().zip(&plain).zip(&g.items) {
                    let (s, e) = if spec.tells_ext() && !split_ext(&items[k].name).1.is_empty() { split_ext(plain) } else { (plain.as_str(), "") };
                    *new = format!("{s}-{n:02}{e}");
                }
                n += 1;
            }
        }
        for (&k, new) in g.items.iter().zip(new) {
            used.insert((&dirs[k], stem(&new)));
            names[k].0 = new;
        }
    }

    let mut rows = Vec::new();
    let mut done: HashSet<(&Path, &str)> = HashSet::new();
    for (k, i) in items.iter().enumerate().filter(|(k, _)| own(*k)) {
        let (new, note) = names[k].clone();
        rows.push((k, Row { path: i.path.clone(), old: i.name.clone(), new, note, bad: false, along: false }));
        for &side in &sides[k] {
            let d = dirs[k].as_path();
            let Some(f) = around.at(d).filter(|_| follows.contains(&(d, side)) && done.insert((d, side))) else { continue };
            let to = |owner: &str| match chosen.get(&(d, owner)) {
                // No photo any more, such as "a.raf.bak": then they wait for it.
                Some(&o) if split_ext(&names[o].0).1.len() > 1 && !sidecars::is_photo(&names[o].0) => Some(side.to_owned()),
                Some(&o) if names[o].0 != items[o].name => sidecars::renamed(side, owner, &names[o].0, f.near(owner)),
                _ => Some(side.to_owned()),
            };
            let mine = to(&i.name);
            let other = f.owners(side).into_iter().find(|o| to(o) != mine);
            let (new, note) = match (mine, other) {
                (_, Some(o)) => (side.to_owned(), Some(trf!("also belongs to {o}"))),
                (None, _) => (side.to_owned(), Some(tr!("its photo has no extension now").to_owned())),
                (Some(n), None) => (n, None),
            };
            rows.push((k, Row { path: i.path.with_file_name(side), old: side.to_owned(), new, bad: note.is_some(), note, along: true }));
        }
    }
    let new: Vec<String> = rows.iter().map(|r| r.1.new.clone()).collect();
    let at: Vec<PathBuf> = rows.iter().map(|r| dirs[r.0].clone()).collect();
    let counts = batch::count_names(&new, &at);
    for (k, r) in rows.iter_mut().filter(|(_, r)| r.changes() && !r.bad) {
        let k = *k;
        let why = batch::problem(&r.new, &dirs[k], &counts).or_else(|| match around.at(&dirs[k]) {
            None => Some(tr!("this folder can't be read")),
            _ if there(k, &r.new) => Some(tr!("already exists##name")),
            _ if !r.along && adopts(k, &r.new) => Some(tr!("another photo's edits have this name")),
            _ => None,
        });
        if let Some(why) = why {
            (r.note, r.bad) = (Some(why.to_owned()), true);
        }
    }
    rows.into_iter().map(|r| r.1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::Mode;

    fn item(n: &str) -> Item {
        Item { path: Path::new("/p").join(n), name: n.into(), modified: None }
    }

    /// Old and new names and notes. `there`: what else is in the folder.
    fn names(chosen: &[(&str, &str)], there: &[&str], spec: &Spec) -> Vec<String> {
        let items: Vec<Item> = chosen.iter().map(|c| item(c.0)).collect();
        let photos: Vec<Photo> = chosen.iter().map(|c| in_names(c.1, if c.1.is_empty() { "" } else { "X-T5" })).collect();
        let all = chosen.iter().map(|c| c.0).chain(there.iter().copied()).map(str::to_owned).collect();
        let around = Around(HashMap::from([("/p".into(), Some(Folder::new(all)))]));
        let show = |r: Row| {
            let why = r.note.map(|n| format!(" ({}{n})", if r.bad { "!" } else { "" })).unwrap_or_default();
            format!("{}{} > {}{why}", if r.along { "+ " } else { "" }, r.old, r.new)
        };
        plan(&items, spec, &around, &photos).into_iter().map(show).collect()
    }

    fn template(t: &str) -> Spec {
        Spec { mode: Mode::Template, template: t.into(), ..Spec::default() }
    }

    const A: &str = "2026:08:26 10:00:00";
    const B: &str = "2026:08:26 11:30:05";

    #[test]
    fn a_shot_keeps_its_files_together() {
        let t = template("{taken} {camera} ##");
        assert_eq!(
            names(&[("D1.JPG", A), ("D1.RAF", A), ("D1.RAF.xmp", ""), ("D2.RAF", B), ("D3.MOV", ""), ("D4.RAF", B)], &["D1_01.RAF.xmp", "D2.xmp", "D9.xmp"], &t),
            [
                "D1.JPG > 2026-08-26 X-T5 01.JPG",
                "D1.RAF > 2026-08-26 X-T5 01.RAF",
                "+ D1.RAF.xmp > 2026-08-26 X-T5 01.RAF.xmp",
                "+ D1_01.RAF.xmp > 2026-08-26 X-T5 01_01.RAF.xmp",
                "D2.RAF > 2026-08-26 X-T5 02.RAF",
                "+ D2.xmp > 2026-08-26 X-T5 02.xmp",
                "D3.MOV > D3.MOV (no date taken)",
                "D4.RAF > 2026-08-26 X-T5 03.RAF",
            ]
        );
        // Another shot of the same name, and a JPG that lost its date.
        assert_eq!(names(&[("D1.RAF", A), ("D1.JPG", B), ("D2.RAF", A), ("D2.JPG", "")], &[], &template("{time} #")), ["D1.RAF > 10-00-00 1.RAF", "D1.JPG > 11-30-05 2.JPG", "D2.RAF > 10-00-00 3.RAF", "D2.JPG > 10-00-00 3.JPG"]);
    }

    #[test]
    fn the_same_second_gets_a_number() {
        let t = template("{taken}");
        // The second one is taken by another photo, the third by edits without theirs.
        assert_eq!(
            names(&[("D1.RAF", A), ("D1.JPG", A), ("D2.RAF", B), ("D3.RAF", B)], &["2026-08-26-02.raf", "2026-08-26-03.RAF.xmp", "D2.RAF.xmp"], &t),
            ["D1.RAF > 2026-08-26.RAF", "D1.JPG > 2026-08-26.JPG", "D2.RAF > 2026-08-26-04.RAF", "+ D2.RAF.xmp > 2026-08-26-04.RAF.xmp", "D3.RAF > 2026-08-26-05.RAF"]
        );
        // Once more: they have their names.
        assert_eq!(names(&[("2026-08-26.RAF", A), ("2026-08-26-02.RAF", B)], &[], &t), ["2026-08-26.RAF > 2026-08-26.RAF", "2026-08-26-02.RAF > 2026-08-26-02.RAF"]);
    }

    #[test]
    fn edits_go_along_with_any_rename() {
        let r = |find: &str, replace: &str| Spec { find: find.into(), replace: replace.into(), ..Spec::default() };
        assert_eq!(names(&[("D1.RAF", ""), ("D1.RAF.xmp", "")], &["D1.JPG"], &r("D", "Rome ")), ["D1.RAF > Rome 1.RAF", "+ D1.RAF.xmp > Rome 1.RAF.xmp"]);
        // The JPG goes, the edits stay with the raw photo.
        assert_eq!(names(&[("D1.JPG", "")], &["D1.RAF", "D1.xmp"], &r("D", "E")), ["D1.JPG > E1.JPG"]);
        // Shared with one that isn't renamed.
        assert_eq!(names(&[("D1.RAF", "")], &["D1.DNG", "D1.xmp"], &r("D", "E")), ["D1.RAF > E1.RAF", "+ D1.xmp > D1.xmp (!also belongs to D1.DNG)"]);
        assert_eq!(names(&[("D1.RAF", ""), ("D1.DNG", "")], &["D1.xmp"], &r("D1", "E1")), ["D1.RAF > E1.RAF", "+ D1.xmp > E1.xmp", "D1.DNG > E1.DNG"]);
        // Nothing gets into the way of what is there.
        assert_eq!(names(&[("D1.RAF", "")], &["E1.raf"], &r("D", "E")), ["D1.RAF > E1.RAF (!already exists)"]);
        assert_eq!(names(&[("D1.RAF", "")], &["E1.RAF.xmp"], &r("D", "E")), ["D1.RAF > E1.RAF (!another photo's edits have this name)"]);
        // Only the edits are meant.
        assert_eq!(names(&[("D1.RAF", ""), ("D1.xmp", "")], &[], &r(".xmp", ".RAF.xmp")), ["D1.RAF > D1.RAF", "D1.xmp > D1.RAF.xmp"]);
        assert_eq!(names(&[("a.txt", ""), ("b.txt", "")], &["a.xmp"], &template("x #")), ["a.txt > x 1.txt", "b.txt > x 2.txt"]);
    }

    #[test]
    fn photos_say_when_and_with_what() {
        use crate::photos::tests::{jpg, picture, raf};
        assert_eq!(in_names("0000:00:00 00:00:00", " a/b "), Photo { camera: "a-b".into(), ..Photo::default() });
        let d = std::env::temp_dir().join(format!("cb-renames-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let shot = jpg(&picture(60, 40), 90, A, "X");
        std::fs::write(d.join("D1.RAF"), raf(&shot, 0)).unwrap();
        std::fs::write(d.join("D1.JPG"), &shot).unwrap();
        std::fs::write(d.join("D1.RAF.xmp"), "edits").unwrap();
        // A kind of raw file that can't be read, but darktable could.
        std::fs::write(d.join("D2.CR3"), "?").unwrap();
        std::fs::write(d.join("D2.CR3.xmp"), r#"<x exif:DateTimeOriginal="2026:08:26 11:30:05.000" tiff:Model="R5"/>"#).unwrap();
        let items: Vec<Item> = ["D1.RAF", "D1.JPG", "D2.CR3"].map(|n| Item { path: d.join(n), ..item(n) }).into();
        let mut r = Reader::new(&egui::Context::default(), items);
        let t = template("{taken} {time} {camera}");
        let rows = loop {
            match r.rows(&egui::Context::default(), &t) {
                Ok(rows) => break rows,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(2)),
            }
        };
        let new: Vec<&str> = rows.iter().map(|r| r.new.as_str()).collect();
        assert_eq!(
            new,
            ["2026-08-26 10-00-00 X-T5.RAF", "2026-08-26 10-00-00 X-T5.RAF.xmp", "2026-08-26 10-00-00 X-T5.JPG", "2026-08-26 11-30-05 R5.CR3", "2026-08-26 11-30-05 R5.CR3.xmp"]
        );
        std::fs::remove_dir_all(&d).unwrap();
    }
}
