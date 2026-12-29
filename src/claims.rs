//! What a file operation touches, to tell whether two of them can run side by
//! side: one must not delete, move or overwrite what another one reads or
//! writes. When in doubt they count as touching, and the later one waits.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::fs;

/// Paths, and all the folders above them.
#[derive(Default, Debug)]
struct Paths {
    at: HashSet<PathBuf>,
    up: HashSet<PathBuf>,
}

impl Paths {
    /// False: it was there already.
    fn add(&mut self, p: &Path) -> bool {
        if !self.at.insert(p.to_path_buf()) {
            return false;
        }
        for a in p.ancestors() {
            if !self.up.insert(a.to_path_buf()) {
                break;
            }
        }
        true
    }

    /// Something in one is the same as, inside, or around something in the other.
    fn overlaps(&self, other: &Paths) -> bool {
        meet(&self.at, &other.up) || meet(&self.up, &other.at)
    }
}

fn meet(a: &HashSet<PathBuf>, b: &HashSet<PathBuf>) -> bool {
    let (few, many) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    few.iter().any(|p| many.contains(p))
}

#[derive(Default, Debug)]
pub struct Claims {
    /// Read, with everything inside.
    reads: Paths,
    /// Changed, created or taken away, with everything inside.
    writes: Paths,
    /// Those of `writes` that get this name, or one made from it if it is
    /// taken ("name - Copy", "name (2)").
    makes: HashSet<PathBuf>,
    /// The names that names in `reads` and `writes` may have been made from.
    roots: HashSet<PathBuf>,
    /// Folders that get new items whose names aren't known yet. These get
    /// free names, so what is in the folder already is safe.
    fills: Paths,
    /// What is changed or taken away, as [`crate::watches::key`]s. Without
    /// what is created: that may be a folder that is there and gets merged.
    pub gone: HashSet<PathBuf>,
}

impl Claims {
    pub fn conflict(&self, other: &Claims) -> bool {
        let one_way = |a: &Claims, b: &Claims| {
            a.reads.overlaps(&b.writes)
                || meet(&a.makes, &b.roots)
                || meet(&a.fills.up, &b.writes.at)
                || meet(&a.fills.up, &b.reads.at)
                || b.makes.iter().any(|m| m.parent().is_some_and(|d| a.fills.at.contains(d)))
        };
        one_way(self, other) || one_way(other, self) || self.writes.overlaps(&other.writes) || meet(&self.fills.at, &other.fills.at)
    }
}

/// The names `p` may have been made from because they were taken, itself
/// included: "a - Copy (2).txt" gives "a - Copy.txt" and "a.txt" too. The word
/// for "Copy" depends on the language, so any " - " or " (" counts.
fn roots(p: &Path, out: &mut HashSet<PathBuf>) {
    out.insert(p.to_path_buf());
    let Some(name) = p.file_name().map(|n| n.to_string_lossy()) else { return };
    // Whether it is a folder isn't known: "v1.2 - Copy" can be both.
    for (stem, ext) in [fs::split_ext(&name, false), fs::split_ext(&name, true)] {
        for sep in [" - ", " ("] {
            for (i, _) in stem.match_indices(sep).filter(|(i, _)| *i > 0) {
                out.insert(p.with_file_name(format!("{}{ext}", &stem[..i])));
            }
        }
    }
}

/// Collects the paths of an operation. Two spellings of one place (links, short
/// names, mapped drives, letter case) are made the same.
#[derive(Default)]
pub struct Collect {
    claims: Claims,
    folders: HashMap<PathBuf, PathBuf>,
}

impl Collect {
    fn folder(&mut self, dir: &Path) -> PathBuf {
        if let Some(d) = self.folders.get(dir) {
            return d.clone();
        }
        let real = match (dir.canonicalize(), dir.parent(), dir.file_name()) {
            (Ok(d), ..) => PathBuf::from(d.to_string_lossy().to_lowercase()),
            // Not there (yet): the part that is, and the rest as it is.
            (_, Some(up), Some(name)) => self.folder(up).join(name.to_string_lossy().to_lowercase()),
            _ => PathBuf::from(dir.to_string_lossy().to_lowercase()),
        };
        self.folders.insert(dir.to_path_buf(), real.clone());
        real
    }

    /// The item itself: a link is not followed.
    fn item(&mut self, p: &Path) -> PathBuf {
        match (p.parent(), p.file_name()) {
            (Some(d), Some(n)) => self.folder(d).join(n.to_string_lossy().to_lowercase()),
            _ => self.folder(p),
        }
    }

    fn note_roots(&mut self, p: &Path) {
        for a in p.ancestors() {
            if self.claims.roots.contains(a) {
                break;
            }
            roots(a, &mut self.claims.roots);
        }
    }

    pub fn reads(&mut self, p: &Path) {
        let mut all = vec![self.item(p)];
        // Windows copies what a link points to.
        if p.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
            all.push(self.folder(p));
        }
        for q in all {
            if self.claims.reads.add(&q) {
                self.note_roots(&q);
            }
        }
    }

    /// `p` goes away or changes.
    pub fn takes(&mut self, p: &Path) {
        self.claims.gone.insert(crate::watches::key(p));
        self.writes(p);
    }

    fn writes(&mut self, p: &Path) {
        let q = self.item(p);
        if self.claims.writes.add(&q) {
            self.note_roots(&q);
        }
    }

    /// `p` is created, under another name if this one is taken.
    pub fn makes(&mut self, p: &Path) {
        self.writes(p);
        let q = self.item(p);
        self.claims.makes.insert(q);
    }

    /// Items of any name are created in `dir`.
    pub fn fills(&mut self, dir: &Path) {
        let d = self.folder(dir);
        self.claims.fills.add(&d);
    }

    pub fn done(self) -> Claims {
        self.claims
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims(f: impl FnOnce(&mut Collect)) -> Claims {
        let mut c = Collect::default();
        f(&mut c);
        c.done()
    }

    #[track_caller]
    fn check(a: &Claims, b: &Claims, hit: bool) {
        assert_eq!(a.conflict(b), hit, "{a:?}\n{b:?}");
        assert_eq!(b.conflict(a), hit, "the other way round");
    }

    #[test]
    fn only_what_touches_waits() {
        let p = |s: &str| std::env::temp_dir().join("cb-claims-none").join(s);
        let copy = claims(|c| {
            c.reads(&p("from/film.mkv"));
            c.makes(&p("to/film.mkv"));
        });
        let takes = |s: &str| claims(|c| c.takes(&p(s)));
        let makes = |s: &str| claims(|c| c.makes(&p(s)));
        let reads = |s: &str| claims(|c| c.reads(&p(s)));
        let fills = |s: &str| claims(|c| c.fills(&p(s)));
        // Next to it is fine, on both sides.
        for s in ["from/other.txt", "to/other.txt", "to/film.jpg", "to/film - part 2.mkv/x", "else", "to/filmed.mkv"] {
            check(&copy, &takes(s), s.starts_with("to/film - part"));
        }
        // The file, what holds it, what it becomes, whatever the case.
        for s in ["from/film.mkv", "from", "to", "", "to/film.mkv", "to/film - Copy.mkv", "to/film (2).mkv", "FROM/Film.mkv", "to/film.mkv/x"] {
            check(&copy, &takes(s), true);
        }
        // Two may read one file; reading a folder that is being filled waits.
        check(&copy, &reads("from/film.mkv"), false);
        check(&copy, &reads("from"), false);
        check(&copy, &reads("to"), true);
        // Two copies into one folder: only the same name waits.
        check(&copy, &makes("to/other.mkv"), false);
        check(&copy, &makes("to/film.mkv"), true);
        check(&makes("to/film - Kopie.mkv"), &copy, true);
        check(&makes("to/Show - S01E01.mkv"), &makes("to/Show - S01E02.mkv"), false);
        check(&makes("to/v1.2"), &makes("to/v1.2 - Copy"), true);
        // Unpacking into a folder: what is in there can go, the folder can't.
        check(&fills("to"), &takes("to/old.txt"), false);
        check(&fills("to"), &reads("to/old.txt"), false);
        check(&fills("to"), &takes("to"), true);
        check(&fills("to/sub"), &takes("to"), true);
        check(&fills("to"), &reads(""), true);
        check(&fills("to"), &copy, true);
        check(&fills("to"), &fills("to"), true);
        check(&fills("to"), &fills("from"), false);
    }

    #[cfg(unix)]
    #[test]
    fn links_lead_to_the_same_place() {
        let d = std::env::temp_dir().join(format!("cb-claims-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("real")).unwrap();
        std::os::unix::fs::symlink("real", d.join("link")).unwrap();
        let a = claims(|c| c.takes(&d.join("real/x")));
        check(&a, &claims(|c| c.makes(&d.join("link/x"))), true);
        check(&a, &claims(|c| c.reads(&d.join("link"))), true);
        // Deleting the link itself leaves the folder alone.
        check(&a, &claims(|c| c.takes(&d.join("link"))), false);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn many_files_are_no_problem() {
        let many = |dir: &str| {
            claims(|c| {
                for i in 0..100_000 {
                    c.takes(&std::env::temp_dir().join(format!("cb-none/{dir}/{}/{i}", i % 100)));
                }
            })
        };
        let t = std::time::Instant::now();
        assert!(!many("a").conflict(&many("b")));
        assert!(t.elapsed().as_secs() < 20, "{:?}", t.elapsed());
    }
}
