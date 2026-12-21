//! CircleBack's copy loop (src/ops.rs, 0.17.23) against parallel OS copies.
//! copybench <work dir on the source disk> <destination dir> [runs]
use std::{fs, io::{Read, Write}, path::{Path, PathBuf}, sync::{Mutex, atomic::{AtomicUsize, Ordering}}, time::Instant};

fn make(root: &Path, dirs: usize, per: usize, size: usize) {
    if root.exists() { return }
    let mut x = 0x9E3779B97F4A7C15u64;
    let data: Vec<u8> = (0..size).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect();
    for d in 0..dirs {
        let dir = root.join(format!("d{d}"));
        fs::create_dir_all(&dir).unwrap();
        for f in 0..per { fs::write(dir.join(format!("f{f}.bin")), &data).unwrap() }
    }
}
fn walk(p: &Path, dirs: &mut Vec<PathBuf>, files: &mut Vec<PathBuf>) {
    dirs.push(p.into());
    for e in fs::read_dir(p).unwrap().flatten() {
        if e.file_type().unwrap().is_dir() { walk(&e.path(), dirs, files) } else { files.push(e.path()) }
    }
}
fn measure(p: &Path) -> u64 {
    let m = fs::symlink_metadata(p).unwrap();
    if !m.is_dir() { return m.len() }
    fs::read_dir(p).unwrap().flatten().map(|e| measure(&e.path())).sum()
}
// what CircleBack does today
fn today(src: &Path, dst: &Path, prog: &Mutex<(String, u64)>) {
    let meta = fs::symlink_metadata(src).unwrap();
    if meta.is_dir() {
        fs::create_dir(dst).unwrap();
        for e in fs::read_dir(src).unwrap().flatten() { today(&e.path(), &dst.join(e.file_name()), prog) }
        return;
    }
    prog.lock().unwrap().0 = src.file_name().unwrap().to_string_lossy().into_owned();
    let mut from = fs::File::open(src).unwrap();
    let mut to = fs::OpenOptions::new().write(true).create_new(true).open(dst).unwrap();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = from.read(&mut buf).unwrap();
        if n == 0 { break }
        to.write_all(&buf[..n]).unwrap();
        prog.lock().unwrap().1 += n as u64;
    }
    let _ = to.set_modified(meta.modified().unwrap());
    drop(to);
    let _ = fs::set_permissions(dst, meta.permissions());
}
fn os_copy(src: &Path, dst: &Path, threads: usize) {
    let (mut dirs, mut files) = (vec![], vec![]);
    walk(src, &mut dirs, &mut files);
    for d in &dirs { fs::create_dir(dst.join(d.strip_prefix(src).unwrap())).unwrap() }
    // spread over folders, as RustyFiles does
    files.sort_by_key(|f| f.file_name().unwrap().to_owned());
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some(f) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let to = dst.join(f.strip_prefix(src).unwrap());
                    fs::copy(f, &to).unwrap();
                    #[cfg(unix)]
                    {
                        let t = fs::metadata(f).unwrap().modified().unwrap();
                        fs::File::options().write(true).open(&to).unwrap().set_modified(t).unwrap();
                    }
                }
            });
        }
    });
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (work, out) = (PathBuf::from(&a[1]), PathBuf::from(&a[2]));
    let runs: usize = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(3);
    fs::create_dir_all(&out).unwrap();
    let sets = [("10,000 x 4 KB", 100, 100, 4 << 10), ("150 x 10 MB", 3, 50, 10 << 20), ("1 x 1 GB", 1, 1, 1 << 30)];
    println!("cores: {}", std::thread::available_parallelism().unwrap());
    for (k, (name, d, f, size)) in sets.into_iter().enumerate() {
        let src = work.join(format!("set{k}"));
        make(&src, d, f, size);
        let want = measure(&src);
        let mut tools = vec!["today", "os-1", "os-4", "os-8", "os-16"];
        if cfg!(windows) { tools.push("robocopy-mt16") }
        if k == 2 { tools.retain(|t| !matches!(*t, "os-4" | "os-8" | "os-16")) }
        let mut times = vec![vec![]; tools.len()];
        for r in 0..runs + 1 {
            for i in 0..tools.len() {
                let i = (i + r) % tools.len();
                let dst = out.join("copy");
                let _ = fs::remove_dir_all(&dst);
                #[cfg(unix)] { let _ = std::process::Command::new("sync").status(); }
                let t = Instant::now();
                match tools[i] {
                    "today" => { measure(&src); today(&src, &dst, &Mutex::new(Default::default())) }
                    "robocopy-mt16" => { std::process::Command::new("robocopy").args([src.as_os_str(), dst.as_os_str()]).args(["/E", "/MT:16", "/NFL", "/NDL", "/NJH", "/NJS", "/NP"]).output().unwrap(); }
                    n => os_copy(&src, &dst, n[3..].parse().unwrap()),
                }
                let s = t.elapsed().as_secs_f64();
                assert_eq!(measure(&dst), want);
                if r > 0 { times[i].push(s) } // round 0 warms the cache
            }
        }
        for (t, v) in tools.iter().zip(&mut times) {
            v.sort_by(f64::total_cmp);
            println!("{name:14} {t:14} median {:.2} s  (min {:.2}, max {:.2})", v[v.len() / 2], v[0], v[v.len() - 1]);
        }
        let _ = fs::remove_dir_all(out.join("copy"));
    }
    #[cfg(windows)] {
        let s = work.join("mark.txt");
        fs::write(&s, "x").unwrap();
        fs::write(work.join("mark.txt:Zone.Identifier"), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        for w in ["today", "os"] {
            let d = out.join(format!("mark-{w}.txt"));
            let _ = fs::remove_file(&d);
            if w == "today" { today(&s, &d, &Mutex::new(Default::default())) } else { fs::copy(&s, &d).unwrap(); }
            println!("download mark kept by {w}: {}", fs::read(out.join(format!("mark-{w}.txt:Zone.Identifier"))).is_ok());
        }
    }
}
