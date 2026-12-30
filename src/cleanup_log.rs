//! The log of a Clean up scan: what was found, how it was matched and which
//! copy stays, as plain text to read or to hand to someone. In English on
//! purpose, like the other logs.

use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;

use crate::cleanup::{Hash, Item, Kind, Known, Places, Print, Report, Step};
use crate::fs::{format_size, format_time};

/// Longer than this is no fun to paste. The biggest sets come first.
const MOST: usize = 150_000;
const FOLDER_PAIRS: usize = 60;

fn short(h: &Hash) -> String {
    h[..5].iter().map(|b| format!("{b:02x}")).collect()
}

/// What a drive says it is: where a letter leads to, and its name.
#[cfg(windows)]
fn about(root: &Path) -> String {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::NetworkManagement::WNet::WNetGetConnectionW;
    use windows::Win32::Storage::FileSystem::GetVolumeInformationW;
    use windows::core::{PCWSTR, PWSTR};
    let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]);
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
    let letter: Vec<u16> = root.as_os_str().encode_wide().take(2).chain(Some(0)).collect();
    let mut out = String::new();
    let (mut to, mut len) = ([0u16; 1024], 1024u32);
    if unsafe { WNetGetConnectionW(PCWSTR(letter.as_ptr()), Some(PWSTR(to.as_mut_ptr())), &mut len) }.is_ok() {
        let _ = write!(out, ", leads to {}", text(&to));
    }
    let (mut name, mut format, mut serial) = ([0u16; 261], [0u16; 261], 0u32);
    if unsafe { GetVolumeInformationW(PCWSTR(wide.as_ptr()), Some(&mut name), Some(&mut serial), None, None, Some(&mut format)) }.is_ok() {
        let _ = write!(out, ", \"{}\", {}, serial {serial:08x}", text(&name), text(&format));
    }
    out
}

#[cfg(not(windows))]
fn about(_root: &Path) -> String {
    String::new()
}

pub fn text(r: &Report, places: &Places, known: &Known) -> String {
    let t = &r.trace;
    let mut o = String::new();
    let _ = writeln!(o, "CircleBack {} Clean up log", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(o, "Scan started: {}", format_time(t.started));
    let step = match t.step {
        Step::Listing => "1 (looking through the folders)",
        Step::Sampling => "2 (comparing files of the same size)",
        Step::Comparing => "3 (closer look at large files)",
    };
    let _ = writeln!(o, "{}", if r.stopped { format!("STOPPED in step {step}: lists are incomplete") } else { "Ran to the end".into() });
    let took: Vec<String> = t.took.iter().enumerate().map(|(k, d)| format!("step {}: {} s", k + 1, d.as_secs())).collect();
    let _ = writeln!(o, "Time: {}", took.join(", "));
    let _ = writeln!(o, "Files seen: {}, folders that could not be read: {}", r.files, r.unread);
    let _ = writeln!(o, "\nDRIVES");
    for (k, d) in places.roots.iter().enumerate() {
        let kind = if places.network.contains(d) { "network" } else { "local" };
        let (n, bytes) = t.pool.get(k).copied().unwrap_or_default();
        let _ = writeln!(o, "- {} ({kind}{}): {n} files, {} checked for duplicates", d.display(), about(d), format_size(bytes));
    }

    let _ = writeln!(o, "\nHOW DUPLICATES WERE MATCHED");
    let _ = writeln!(o, "Only files of 256 KB or more. Program, project, system and hidden folders are left out.");
    let _ = writeln!(o, "1. Same size as another file: {}, of which could be read: {}, read by an earlier scan and not changed since: {}", t.same_size, t.read, t.remembered);
    let _ = writeln!(o, "2. First and last 64 KB the same too: {}", t.same_ends);
    let _ = writeln!(o, "3. From 16 MB on, three parts of 64 KB from the middle the same too.");
    let _ = writeln!(o, "4. The whole contents are compared right before a copy is removed. \"full\" below says if that was done.");
    let _ = writeln!(o, "The copy that stays: not in Downloads or on the desktop and not named like a copy if possible, then the oldest.");
    let _ = writeln!(o, "Left out as one file under two paths: {}", t.same_file);
    for (a, b) in t.same_file_paths.iter().take(20) {
        let _ = writeln!(o, "  {} = {}", a.display(), b.display());
    }

    let _ = writeln!(o, "\nFOUND");
    for g in &r.groups {
        let ticked: Vec<&Item> = g.items.iter().filter(|i| i.ticked).collect();
        let bytes: u64 = ticked.iter().map(|i| i.bytes).sum();
        let extra = if g.kind == Kind::Duplicates { ", without the copies that stay" } else { "" };
        let _ = writeln!(o, "- {:?}: {} items, {}{extra}; ticked: {}, {}", g.kind, g.items.len(), format_size(g.bytes()), ticked.len(), format_size(bytes));
    }
    let _ = writeln!(o, "Nothing under: {}", Kind::ALL.iter().filter(|k| r.group(**k).is_none()).map(|k| format!("{k:?}")).collect::<Vec<_>>().join(", "));

    let _ = writeln!(o, "\nJPGS OF RAW PHOTOS");
    let _ = writeln!(o, "Raw photos: {}, JPGs: {}. JPGs with the name of a raw photo, in any folder: {}, of the same shot: {}", t.raws, t.jpgs, t.jpg_names, t.jpg_shots);
    let _ = writeln!(o, "The same shot: same time, camera and camera software. Before a JPG is removed, its picture is compared with the one inside the raw file.");
    for i in r.group(Kind::RawJpg).iter().flat_map(|g| &g.items).take(100) {
        let Some(k) = &i.keep else { continue };
        let seen = known.picture(i).map_or("not compared yet".into(), |a| format!("difference {:.1}, at most {:.1} of 255, {}", a.mean, a.spot, if a.same() { "same" } else { "NOT the same" }));
        let _ = writeln!(o, "- {} | stays {} | {seen}", i.path.display(), k.path.display());
    }
    let _ = writeln!(o, "\nEDITS (XMP) WITHOUT THEIR PHOTO");
    let _ = writeln!(o, "Found: {}, of which the same edits are next to the photo already: {}", t.sidecars, t.sidecars_same);
    let _ = writeln!(o, "The photo is the one with the same name, time and camera, in any folder.");
    let lone = || r.group(Kind::Sidecars).into_iter().flat_map(|g| &g.items);
    let _ = writeln!(o, "Photo found, nothing next to it: {}, photo has other edits: {}, no photo found: {}", lone().filter(|i| i.keep.is_some() && !i.clash).count(), lone().filter(|i| i.clash).count(), lone().filter(|i| i.keep.is_none()).count());
    for i in lone().take(200) {
        let to = i.keep.as_ref().map_or("no photo found".into(), |k| k.path.display().to_string());
        let _ = writeln!(o, "- {}{} | {to}", if i.clash { "OTHER EDITS THERE: " } else { "" }, i.path.display());
    }
    if !t.left_alone.is_empty() {
        let _ = writeln!(o, "\nLEFT ALONE, because the full comparison found a difference: {}", t.left_alone.len());
        for p in t.left_alone.iter().take(200) {
            let _ = writeln!(o, "- {}", p.display());
        }
    }
    if let Some(g) = r.group(Kind::Duplicates) {
        duplicates(&mut o, &g.items, r, known);
    }
    o
}

fn duplicates(o: &mut String, items: &[Item], r: &Report, known: &Known) {
    // Where whole folders are double, this says so at a glance.
    let mut pairs: HashMap<(&Path, &Path), (usize, u64)> = HashMap::new();
    let mut sets: HashMap<&Path, Vec<&Item>> = HashMap::new();
    for i in items {
        let Some(k) = &i.keep else { continue };
        let pair = pairs.entry((i.path.parent().unwrap_or(&i.path), k.path.parent().unwrap_or(&k.path))).or_default();
        *pair = (pair.0 + 1, pair.1 + i.bytes);
        sets.entry(&k.path).or_default().push(i);
    }
    let mut pairs: Vec<_> = pairs.into_iter().collect();
    pairs.sort_by(|a, b| b.1.1.cmp(&a.1.1).then(a.0.cmp(&b.0)));
    let _ = writeln!(o, "\nDUPLICATES BY FOLDER (copies in | the ones that stay are in), {} pairs of folders", pairs.len());
    for ((copy, keep), (n, bytes)) in pairs.iter().take(FOLDER_PAIRS) {
        let _ = writeln!(o, "- {n} files, {}: {} | {}", format_size(*bytes), copy.display(), keep.display());
    }
    if pairs.len() > FOLDER_PAIRS {
        let _ = writeln!(o, "- and {} more pairs", pairs.len() - FOLDER_PAIRS);
    }

    let mut sets: Vec<_> = sets.into_iter().collect();
    let size = |s: &[&Item]| s.iter().map(|i| i.bytes).sum::<u64>();
    sets.sort_by(|a, b| size(&b.1).cmp(&size(&a.1)).then(a.0.cmp(b.0)));
    let _ = writeln!(o, "\nSETS OF DUPLICATES, biggest first, {} sets", sets.len());
    let _ = writeln!(o, "[x] = ticked. id = number of the disk and of the file on it: the same id would mean the same file.");
    let known = known.hashes.lock().unwrap();
    for (k, (keep, copies)) in sets.iter().enumerate() {
        if o.len() > MOST {
            let rest: u64 = sets[k..].iter().map(|s| size(&s.1)).sum();
            let _ = writeln!(o, "\nThe log ends here: {} more sets, {}. They are counted in the folder list above.", sets.len() - k, format_size(rest));
            break;
        }
        let first = copies[0];
        let print = |p: &Path| r.trace.prints.get(p).copied().unwrap_or_default();
        let full = |p: &Path, modified| known.get(&(p.to_path_buf(), first.bytes, modified)).map_or("no".into(), short);
        let kept = print(keep);
        let middle = kept.middle.map(|m| format!(", middle {}", short(&m))).unwrap_or_default();
        let _ = writeln!(o, "\n#{} {} bytes ({}), ends {}{middle}", k + 1, first.bytes, format_size(first.bytes), short(&kept.ends));
        let mut line = |mark: &str, p: &Path, modified, x: &Print| {
            let id = x.id.map_or("unknown".into(), |i| format!("{:x}:{:x}", i.0, i.1));
            let _ = writeln!(o, "  {mark} {} | changed {} | newest date {} | id {id} | full {}", p.display(), format_time(modified), format_time(x.touched), full(p, modified));
        };
        line("STAYS", keep, first.keep.as_ref().and_then(|k| k.modified), &kept);
        for i in copies {
            line(if i.ticked { "[x]" } else { "[ ]" }, &i.path, i.modified, &print(&i.path));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::{Progress, scan};
    use std::time::SystemTime;

    #[test]
    fn the_log_says_what_was_found_and_how() {
        let d = std::env::temp_dir().join(format!("cb-cleanup-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for (p, seed) in [("x/a.jpg", 1u8), ("backup/a.jpg", 1), ("x/b.jpg", 2)] {
            std::fs::create_dir_all(d.join(p).parent().unwrap()).unwrap();
            std::fs::write(d.join(p), vec![seed; 300 * 1024]).unwrap();
        }
        let places = Places { roots: vec![d.clone()], drives: vec![d.clone()], ..Places::default() };
        let r = scan(&places, &Progress::default(), &Default::default(), SystemTime::now());
        let t = text(&r, &places, &Known::default());
        println!("{t}");
        for x in ["Ran to the end", "Same size as another file: 3", "Duplicates: 1 items, 300 KB", "1 pairs of folders", "STAYS", "full no", "307200 bytes"] {
            assert!(t.contains(x), "{x}");
        }
        assert!(t.contains(&d.join("x").join("a.jpg").display().to_string()) && !t.contains("b.jpg"));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
