//! CircleBack in GNOME's overview search (Activities → type).
//!
//! `circleback --search-provider` is started by D-Bus when GNOME Shell
//! searches. It answers org.gnome.Shell.SearchProvider2 with files and
//! folders whose names match, looked up in GNOME's file index (LocalSearch,
//! formerly Tracker), so results are instant. Activating a folder opens it in
//! CircleBack, a file opens in its app, and "more results" opens CircleBack's
//! own search. The service exits after a minute without requests.

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use zbus::zvariant::{OwnedValue, Value};

use crate::linux;

pub const BUS_NAME: &str = "io.github.nannolo45.CircleBack.SearchProvider";
pub const OBJECT_PATH: &str = "/io/github/nannolo45/CircleBack/SearchProvider";

const MAX_RESULTS: usize = 20;

static LAST: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn touch() {
    LAST.store(now(), Ordering::Relaxed);
}

// ----------------------------------------------------------------------
// GNOME's file index (TinySPARQL endpoint over D-Bus)

/// LocalSearch's bus name (GNOME 47+), then the older Tracker 3 one.
const INDEX_SERVICES: [&str; 2] = ["org.freedesktop.LocalSearch3", "org.freedesktop.Tracker3.Miner.Files"];

/// Run a SPARQL query on the file index; rows of string columns.
fn sparql(conn: &zbus::blocking::Connection, query: &str) -> Option<Vec<Vec<String>>> {
    // For testing against another endpoint.
    if let Ok(svc) = std::env::var("CIRCLEBACK_INDEX_SERVICE") {
        return sparql_on(conn, &[svc.as_str()], query);
    }
    sparql_on(conn, &INDEX_SERVICES, query)
}

fn sparql_on(conn: &zbus::blocking::Connection, services: &[&str], query: &str) -> Option<Vec<Vec<String>>> {
    for &service in services {
        let Ok(proxy) = zbus::blocking::Proxy::new(
            conn,
            service,
            "/org/freedesktop/Tracker3/Endpoint",
            "org.freedesktop.Tracker3.Endpoint",
        ) else {
            continue;
        };
        let (rx, tx) = match std::io::pipe() {
            Ok(p) => p,
            Err(_) => return None,
        };
        let tx: OwnedFd = tx.into();
        // Read while the service writes, so a big answer can't fill the pipe.
        let reader = std::thread::spawn(move || {
            let mut rx = rx;
            let mut buf = Vec::new();
            let _ = rx.read_to_end(&mut buf);
            buf
        });
        let args: HashMap<&str, Value> = HashMap::new();
        let reply: zbus::Result<Vec<String>> =
            proxy.call("Query", &(query, zbus::zvariant::Fd::from(tx.as_fd()), args));
        drop(tx);
        let buf = reader.join().unwrap_or_default();
        match reply {
            Ok(_) => return Some(decode_cursor(&buf)),
            Err(_) => continue,
        }
    }
    None
}

/// The endpoint's cursor stream: per row, n_columns (i32), the column types
/// (i32 each), the offset of each value's terminating NUL (i32 each), then
/// the values as NUL-terminated strings. Integers are in host byte order.
fn decode_cursor(buf: &[u8]) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut i = 0usize;
    let rd = |i: &mut usize| -> Option<i32> {
        let b = buf.get(*i..*i + 4)?;
        *i += 4;
        Some(i32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
    };
    while i < buf.len() {
        let Some(n) = rd(&mut i) else { break };
        if !(0..=64).contains(&n) {
            break;
        }
        let n = n as usize;
        for _ in 0..n {
            if rd(&mut i).is_none() {
                return rows;
            }
        }
        let mut ends = Vec::with_capacity(n);
        for _ in 0..n {
            match rd(&mut i) {
                Some(o) => ends.push(o.max(0) as usize),
                None => return rows,
            }
        }
        let start = i;
        let mut row = Vec::with_capacity(n);
        // Each offset is where that value's NUL is; values follow each other.
        let mut from = 0usize;
        for &nul in &ends {
            let s = buf.get(start + from..start + nul).unwrap_or(&[]);
            row.push(String::from_utf8_lossy(s).into_owned());
            from = nul + 1;
        }
        i = start + from;
        rows.push(row);
    }
    rows
}

fn escape_sparql(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .flat_map(|c| match c {
            '\\' => vec!['\\', '\\'],
            '"' => vec!['\\', '"'],
            c => vec![c],
        })
        .collect()
}

/// Paths whose file name contains every term, best first.
fn search(conn: &zbus::blocking::Connection, terms: &[String]) -> Vec<PathBuf> {
    let terms: Vec<String> = terms
        .iter()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if terms.is_empty() || terms.iter().map(|t| t.chars().count()).sum::<usize>() < 2 {
        return Vec::new();
    }
    // Full-text match on the name (fast, uses the index), then a plain
    // substring filter as a fallback for index versions without it.
    let fts: Vec<String> = terms
        .iter()
        .map(|t| {
            let t: String = t.chars().filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-' || *c == '.').collect();
            format!("{}*", escape_sparql(&t))
        })
        .filter(|t| t.len() > 1)
        .collect();
    let contains = terms
        .iter()
        .map(|t| format!("CONTAINS(LCASE(?name), \"{}\")", escape_sparql(t)))
        .collect::<Vec<_>>()
        .join(" && ");
    let mut rows = None;
    if !fts.is_empty() {
        let q = format!(
            "SELECT ?url ?name WHERE {{ GRAPH tracker:FileSystem {{ ?f a nfo:FileDataObject ; nie:url ?url ; \
             nfo:fileName ?name . ?f fts:match \"{}\" . FILTER({contains}) }} }} \
             ORDER BY DESC(fts:rank(?f)) LIMIT 200",
            fts.join(" ")
        );
        rows = sparql(conn, &q).filter(|r| !r.is_empty());
    }
    if rows.is_none() {
        let q = format!(
            "SELECT ?url ?name WHERE {{ GRAPH tracker:FileSystem {{ ?f a nfo:FileDataObject ; nie:url ?url ; \
             nfo:fileName ?name . FILTER({contains}) }} }} \
             ORDER BY DESC(nfo:fileLastModified(?f)) LIMIT 200"
        );
        rows = sparql(conn, &q);
    }
    // No index (LocalSearch off or missing): a quick scan of home instead.
    // (also when it has nothing, e.g. search locations turned off).
    let rows = match rows {
        Some(r) if !r.is_empty() => r,
        _ => scan_home(&terms),
    };

    let first = terms[0].clone();
    let mut hits: Vec<(u8, usize, PathBuf)> = rows
        .into_iter()
        .filter_map(|r| {
            let path = linux::uri_to_path(r.first()?)?;
            // Skip anything inside a hidden folder, like GNOME Files does.
            if path.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
                return None;
            }
            let name = r.get(1)?.to_lowercase();
            let rank = if name == first || name.rsplit_once('.').is_some_and(|(stem, _)| stem == first) {
                0
            } else if name.starts_with(&first) {
                1
            } else if name.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&first)) {
                2
            } else {
                3
            };
            Some((rank, path.components().count(), path))
        })
        .collect();
    hits.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut out: Vec<PathBuf> = Vec::new();
    for (_, _, p) in hits {
        if !out.contains(&p) && p.exists() {
            out.push(p);
        }
        if out.len() >= MAX_RESULTS {
            break;
        }
    }
    out
}

/// Breadth-first walk of home for names containing every term, within a
/// small time budget so the overview stays responsive.
fn scan_home(terms: &[String]) -> Vec<Vec<String>> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return Vec::new() };
    let deadline = std::time::Instant::now() + Duration::from_millis(300);
    let mut queue = std::collections::VecDeque::from([home]);
    let mut out = Vec::new();
    while let Some(dir) = queue.pop_front() {
        if std::time::Instant::now() > deadline || out.len() >= 200 {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let lower = name.to_lowercase();
            if terms.iter().all(|t| lower.contains(t.as_str())) {
                out.push(vec![linux::file_uri(&e.path()), name]);
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                queue.push_back(e.path());
            }
        }
    }
    out
}

fn tilde(p: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.as_ref().and_then(|h| p.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

fn spawn_circleback(args: &[&std::ffi::OsStr]) {
    let Ok(me) = std::env::current_exe() else { return };
    if let Ok(mut child) = Command::new(me).args(args).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        std::thread::spawn(move || child.wait());
    }
}

struct Provider {
    conn: std::sync::OnceLock<zbus::blocking::Connection>,
}

impl Provider {
    fn index(&self) -> Option<&zbus::blocking::Connection> {
        if let Some(c) = self.conn.get() {
            return Some(c);
        }
        let c = zbus::blocking::Connection::session().ok()?;
        Some(self.conn.get_or_init(|| c))
    }
}

#[zbus::interface(name = "org.gnome.Shell.SearchProvider2")]
impl Provider {
    fn get_initial_result_set(&self, terms: Vec<String>) -> Vec<String> {
        touch();
        let Some(conn) = self.index() else { return Vec::new() };
        search(conn, &terms).into_iter().map(|p| p.to_string_lossy().into_owned()).collect()
    }

    fn get_subsearch_result_set(&self, previous_results: Vec<String>, terms: Vec<String>) -> Vec<String> {
        touch();
        // A longer query: a fresh lookup finds things the first one capped off.
        let _ = previous_results;
        self.get_initial_result_set(terms)
    }

    fn get_result_metas(&self, identifiers: Vec<String>) -> Vec<HashMap<String, OwnedValue>> {
        touch();
        identifiers
            .into_iter()
            .map(|id| {
                let p = PathBuf::from(&id);
                let is_dir = p.is_dir();
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| id.clone());
                let desc = p.parent().map(tilde).unwrap_or_default();
                let icon = linux::icon_name(&p, is_dir);
                let mut m: HashMap<String, OwnedValue> = HashMap::new();
                let s = |v: String| OwnedValue::try_from(Value::from(v)).unwrap();
                m.insert("id".into(), s(id.clone()));
                m.insert("name".into(), s(name));
                m.insert("description".into(), s(desc));
                m.insert("gicon".into(), s(icon));
                m
            })
            .collect()
    }

    fn activate_result(&self, identifier: String, terms: Vec<String>, timestamp: u32) {
        touch();
        let _ = (terms, timestamp);
        let p = PathBuf::from(&identifier);
        if p.is_dir() {
            spawn_circleback(&[p.as_os_str()]);
        } else {
            // Files open in their app, as GNOME Files does from search.
            let _ = Command::new("gio")
                .arg("open")
                .arg(&p)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map(|mut c| std::thread::spawn(move || c.wait()));
        }
    }

    fn launch_search(&self, terms: Vec<String>, timestamp: u32) {
        touch();
        let _ = timestamp;
        let q = terms.join(" ");
        spawn_circleback(&["--search".as_ref(), q.as_ref()]);
    }
}

/// `circleback --search-provider`: serve GNOME Shell until idle.
pub fn serve() {
    touch();
    let provider = Provider { conn: std::sync::OnceLock::new() };
    let conn = zbus::blocking::connection::Builder::session()
        .and_then(|b| b.name(BUS_NAME))
        .and_then(|b| b.serve_at(OBJECT_PATH, provider))
        .and_then(|b| b.build());
    let Ok(_conn) = conn else { return };
    while now().saturating_sub(LAST.load(Ordering::Relaxed)) < 60 {
        std::thread::sleep(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against a real endpoint: `tracker3 endpoint --dbus-service org.example.T
    /// --ontology nepomuk` on a session bus, then CB_ENDPOINT=org.example.T.
    #[test]
    fn scan_fallback_finds_names() {
        let dir = std::env::temp_dir().join(format!("cb-scan-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Dentista")).unwrap();
        std::fs::write(dir.join("fattura_dentista.pdf"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        unsafe { std::env::set_var("HOME", &dir) };
        let names: Vec<String> = scan_home(&["dent".to_owned()]).into_iter().map(|r| r[1].clone()).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"Dentista".to_owned()));
    }

    #[test]
    #[ignore]
    fn endpoint_name_search() {
        let svc = std::env::var("CB_ENDPOINT").unwrap();
        unsafe { std::env::set_var("CIRCLEBACK_INDEX_SERVICE", &svc) };
        let conn = zbus::blocking::Connection::session().unwrap();
        // The script that starts the endpoint creates /tmp/cb-search-test
        // (Dentista/, fattura_dentista.pdf, notes.txt) and inserts them.
        let hits = search(&conn, &["dent".to_owned()]);
        println!("hits: {hits:?}");
        assert_eq!(hits.first().map(|p| p.file_name().unwrap().to_str().unwrap().to_owned()), Some("Dentista".to_owned()));
        assert_eq!(hits.len(), 2);
    }

    #[test]
    #[ignore]
    fn endpoint_wire_format() {
        let svc = std::env::var("CB_ENDPOINT").unwrap();
        let conn = zbus::blocking::Connection::session().unwrap();
        let rows = sparql_on(&conn, &[svc.as_str()], "SELECT (\"héllo\" AS ?a) (\"\" AS ?b) (42 AS ?c) {}").unwrap();
        assert_eq!(rows, vec![vec!["héllo".to_owned(), "".to_owned(), "42".to_owned()]]);
    }

    #[test]
    fn cursor_decoding() {
        // One row, two columns: "file:///a" and "a".
        let mut b = Vec::new();
        for v in [2i32, 1, 1, 9, 11] {
            b.extend_from_slice(&v.to_ne_bytes());
        }
        b.extend_from_slice(b"file:///a\0a\0");
        assert_eq!(decode_cursor(&b), vec![vec!["file:///a".to_owned(), "a".to_owned()]]);
    }
}
