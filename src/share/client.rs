//! The sending side.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use sha2::{Digest, Sha256};

use super::net::{Conn, escape, hex, random_hex};
use super::proto::{Accepted, FileInfo, Offer, OfferExt, PairMsg, Times, mime};
use super::server::hash_start;
use super::{ANSWER_TIME, Inner, Pairing, Peer, State, Transfer, lock, new_transfer, next_id, pair_code, title_of};

/// Files sent at the same time.
const AT_ONCE: usize = 4;
/// Pauses before each new try after a broken connection, in seconds.
const TRIES: [u64; 6] = [1, 2, 4, 8, 15, 30];

struct Item {
    id: String,
    path: PathBuf,
    name: String,
    size: u64,
    modified: Option<String>,
}

#[derive(Default)]
struct Found {
    items: Vec<Item>,
    empty_dirs: Vec<String>,
    /// Links inside folders: not followed, as they can lead anywhere.
    links: usize,
    /// Names this transfer in every try.
    tag: String,
}

/// Everything under the chosen files and folders.
fn collect(paths: &[PathBuf], t: &Transfer) -> io::Result<Found> {
    let mut f = Found { tag: random_hex(8), ..Default::default() };
    for p in paths {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or_else(|| io::Error::other(tr!("a whole drive can't be sent")))?;
        // A chosen link itself is followed: that is what the user picked.
        walk(p, name, &std::fs::metadata(p)?, &mut f, t)?;
    }
    for (k, i) in f.items.iter_mut().enumerate() {
        i.id = format!("f{k}");
    }
    Ok(f)
}

fn walk(p: &Path, name: String, m: &std::fs::Metadata, f: &mut Found, t: &Transfer) -> io::Result<()> {
    if t.cancelled() {
        return Err(io::Error::other("cancelled"));
    }
    if m.is_dir() {
        let mut any = false;
        let mut v: Vec<_> = std::fs::read_dir(p)?.collect::<Result<_, _>>()?;
        v.sort_by_key(|e| e.file_name());
        for e in v {
            let m = e.metadata()?;
            if m.file_type().is_symlink() {
                f.links += 1;
                continue;
            }
            any = true;
            walk(&e.path(), format!("{name}/{}", e.file_name().to_string_lossy()), &m, f, t)?;
        }
        if !any {
            f.empty_dirs.push(name);
        }
    } else if m.is_file() {
        f.items.push(Item {
            id: String::new(),
            path: p.to_owned(),
            name,
            size: m.len(),
            modified: m.modified().ok().and_then(|t| jiff::Timestamp::try_from(t).ok()).map(|t| t.to_string()),
        });
    }
    Ok(())
}

enum Fail {
    /// The connection broke: worth another try.
    Broken(String),
    Final(String),
    Pin,
    Cancelled,
}

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        Fail::Broken(plain(&e))
    }
}

/// Connection errors in words.
fn plain(e: &io::Error) -> String {
    use io::ErrorKind as K;
    match e.kind() {
        K::ConnectionRefused => tr!("it isn't accepting files right now").into(),
        K::TimedOut | K::WouldBlock => tr!("it doesn't answer").into(),
        K::HostUnreachable | K::NetworkUnreachable => tr!("it can't be reached").into(),
        K::ConnectionReset | K::ConnectionAborted | K::BrokenPipe | K::UnexpectedEof | K::NotConnected => tr!("the connection broke").into(),
        K::InvalidData => trf!("it didn't prove to be the same device ({e})"),
        _ => e.to_string(),
    }
}

pub(super) fn send(inner: &Arc<Inner>, paths: Vec<PathBuf>, peer: Peer) {
    let names: Vec<String> = paths.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
    let t = inner.add_transfer(new_transfer(true, peer.name.clone(), title_of(&names), 0, Some((paths.clone(), peer.fingerprint.clone()))));
    let inner = inner.clone();
    std::thread::spawn(move || {
        let end = run(&inner, &paths, peer, &t);
        // Until here, so a cancel that arrives between two tries still counts.
        lock(&inner.sending).retain(|_, (_, x)| x.id != t.id);
        let s = if t.cancelled() {
            State::Cancelled
        } else {
            match end {
                Ok(()) => State::Done,
                Err(Fail::Cancelled) => State::Cancelled,
                Err(Fail::Pin) => State::Failed(tr!("It needs a PIN").to_owned()),
                Err(Fail::Broken(e) | Fail::Final(e)) => State::Failed(format!("{}: {e}", t.peer)),
            }
        };
        inner.set(&t, s);
    });
}

fn run(inner: &Inner, paths: &[PathBuf], mut peer: Peer, t: &Arc<Transfer>) -> Result<(), Fail> {
    let found = collect(paths, t).map_err(|e| Fail::Final(trf!("Can't read the files: {e}")))?;
    let total = found.items.iter().map(|i| i.size).sum();
    t.total.store(total, Ordering::Relaxed);
    let mut notes = Vec::new();
    if found.links > 0 {
        notes.push(if found.links == 1 { tr!("1 link was left out").to_owned() } else { trf!("{} links were left out", found.links) });
    }
    if !peer.circleback && !found.empty_dirs.is_empty() {
        notes.push(tr!("empty folders were left out").to_owned());
    }
    *lock(&t.note) = notes.join(", ");
    if found.items.is_empty() && (found.empty_dirs.is_empty() || !peer.circleback) {
        return Err(Fail::Final(tr!("There are no files to send").to_owned()));
    }
    let mut tries = 0;
    let mut accepted = false;
    loop {
        let before = t.done.load(Ordering::Relaxed);
        let r = attempt(inner, &found, &peer, t, &mut accepted);
        let why = match r {
            Err(_) if t.cancelled() => return Err(Fail::Cancelled),
            Err(Fail::Pin) => {
                wait_for_pin(inner, t)?;
                continue;
            }
            // Only another CircleBack can go on where it stopped, and only
            // once it said yes; otherwise trying again would ask again.
            Err(Fail::Broken(why)) if peer.circleback && accepted => why,
            r => return r,
        };
        if t.done.load(Ordering::Relaxed) > before {
            tries = 0;
        }
        let Some(pause) = TRIES.get(tries) else { return Err(Fail::Broken(why)) };
        tries += 1;
        inner.set(t, State::Reconnecting);
        let at = Instant::now();
        while at.elapsed() < Duration::from_secs(*pause) {
            if t.cancelled() {
                return Err(Fail::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // It may have a new address by now.
        if let Some(p) = lock(&inner.shared).peers.get(&peer.fingerprint) {
            peer = p.clone();
        }
    }
}

fn wait_for_pin(inner: &Inner, t: &Transfer) -> Result<(), Fail> {
    let wrong = lock(&t.pin).take().is_some();
    inner.set(t, State::Pin(wrong));
    let at = Instant::now();
    while lock(&t.pin).is_none() {
        if t.cancelled() || at.elapsed() > ANSWER_TIME {
            return Err(Fail::Cancelled);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn message(body: &[u8]) -> String {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("message")?.as_str().map(|s| super::clean_label(s, 120)))
        .unwrap_or_default()
}

/// One offer and, when accepted, all its files.
fn attempt(inner: &Inner, found: &Found, peer: &Peer, t: &Arc<Transfer>, accepted: &mut bool) -> Result<(), Fail> {
    let mut c = Conn::connect(peer.addr, &inner.me, Some(peer.fingerprint.clone()), Duration::from_secs(5))?;
    let hold = t.hold(&c.tcp)?;
    let offer = Offer {
        info: inner.info(),
        files: found
            .items
            .iter()
            .map(|i| {
                let f = FileInfo {
                    id: i.id.clone(),
                    file_name: i.name.clone(),
                    size: i.size,
                    file_type: mime(&i.name).to_owned(),
                    sha256: None,
                    preview: None,
                    metadata: i.modified.clone().map(|m| Times { modified: Some(m) }),
                };
                (i.id.clone(), f)
            })
            .collect(),
        circleback: peer.circleback.then(|| OfferExt { dirs: found.empty_dirs.clone(), transfer: found.tag.clone() }),
    };
    if !*accepted {
        inner.set(t, State::Asking);
    }
    let pin = lock(&t.pin).clone().map(|p| format!("?pin={}", escape(&p))).unwrap_or_default();
    // The other user may take a while.
    c.read_timeout(ANSWER_TIME + Duration::from_secs(20));
    let (code, body) = c.post_json(&format!("/api/localsend/v2/prepare-upload{pin}"), &offer)?;
    match code {
        200 => {}
        204 => return Ok(()),
        401 => return Err(Fail::Pin),
        403 => return Err(Fail::Final(tr!("it declined the files").to_owned())),
        409 => return Err(Fail::Final(tr!("it is busy with another transfer").to_owned())),
        429 => return Err(Fail::Final(tr!("too many wrong PINs, try later").to_owned())),
        _ if body.is_empty() => return Err(Fail::Final(trf!("it answered with error {code}"))),
        _ => return Err(Fail::Final(trf!("it answered: {}", message(&body)))),
    }
    drop(hold);
    drop(c);
    if body.is_empty() {
        // Only empty folders, made already.
        return Ok(());
    }
    let ok: Accepted = serde_json::from_slice(&body).map_err(|_| Fail::Final(tr!("it sent an answer CircleBack doesn't understand").to_owned()))?;
    *accepted = true;
    lock(&inner.sending).insert(ok.session_id.clone(), (peer.fingerprint.clone(), t.clone()));
    let r = files(inner, found, peer, t, &ok);
    if t.cancelled() && !lock(&t.note).starts_with(cancelled_there()) {
        if let Ok(mut c) = Conn::connect(peer.addr, &inner.me, Some(peer.fingerprint.clone()), Duration::from_secs(3)) {
            let _ = c.post_json(&format!("/api/localsend/v2/cancel?sessionId={}", escape(&ok.session_id)), &json!({}));
        }
        return Err(Fail::Cancelled);
    }
    r
}

fn cancelled_there() -> &'static str {
    tr!("Cancelled on the other device")
}

/// The receiver cancelled a transfer of ours.
pub(super) fn cancelled_by(inner: &Inner, fingerprint: &str, session: &str) {
    let t = lock(&inner.sending).get(session).filter(|(fp, _)| fp == fingerprint).map(|(_, t)| t.clone());
    if let Some(t) = t {
        *lock(&t.note) = cancelled_there().to_owned();
        t.cancel.store(true, Ordering::Relaxed);
        t.hang_up();
    }
}

fn files(inner: &Inner, found: &Found, peer: &Peer, t: &Arc<Transfer>, ok: &Accepted) -> Result<(), Fail> {
    let offsets: HashMap<&str, u64> = ok
        .circleback
        .iter()
        .flat_map(|e| &e.offsets)
        .map(|(k, v)| (k.as_str(), *v))
        .collect();
    // The other side may take only some of the files.
    let mut list: Vec<(&Item, &str, u64)> = found
        .items
        .iter()
        .filter_map(|i| {
            let off = offsets.get(i.id.as_str()).copied().filter(|o| *o <= i.size).unwrap_or(0);
            Some((i, ok.files.get(&i.id)?.as_str(), off))
        })
        .collect();
    let start: u64 = list.iter().map(|(_, _, o)| o).sum();
    t.total.store(list.iter().map(|(i, _, _)| i.size).sum(), Ordering::Relaxed);
    t.done.store(start, Ordering::Relaxed);
    t.base.store(start, Ordering::Relaxed);
    inner.set(t, State::Running);
    if list.is_empty() {
        return Ok(());
    }
    // Big ones first, so the last connection isn't left alone with one.
    list.sort_by_key(|(i, _, _)| std::cmp::Reverse(i.size));
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let failed: Mutex<Option<Fail>> = Mutex::new(None);
    std::thread::scope(|s| {
        for _ in 0..AT_ONCE.min(list.len()) {
            s.spawn(|| {
                let mut conn = None;
                while !stop.load(Ordering::Relaxed) && !t.cancelled() {
                    let Some((item, token, offset)) = list.get(next.fetch_add(1, Ordering::Relaxed)) else { return };
                    if let Err(e) = file(inner, peer, t, ok, item, token, *offset, &mut conn) {
                        stop.store(true, Ordering::Relaxed);
                        let mut f = lock(&failed);
                        // The first reason; the others follow from it.
                        if f.is_none() {
                            *f = Some(e);
                            drop(f);
                            t.hang_up();
                        }
                        return;
                    }
                }
            });
        }
    });
    let f = lock(&failed).take();
    match f {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
fn file(
    inner: &Inner,
    peer: &Peer,
    t: &Arc<Transfer>,
    ok: &Accepted,
    item: &Item,
    token: &str,
    mut offset: u64,
    conn: &mut Option<(Conn, super::Hold)>,
) -> Result<(), Fail> {
    let read = |e: io::Error| Fail::Final(trf!("Can't read {}: {e}", item.name));
    let mut f = File::open(&item.path).map_err(read)?;
    loop {
        let mut extra = String::new();
        let mut q = format!(
            "/api/localsend/v2/upload?sessionId={}&fileId={}&token={}",
            escape(&ok.session_id),
            escape(&item.id),
            escape(token)
        );
        if offset > 0 {
            extra = format!("X-CircleBack-Prefix: {}\r\n", hash_start(&mut f, offset, t).map_err(read)?);
            q.push_str(&format!("&offset={offset}"));
        }
        f.seek(SeekFrom::Start(offset)).map_err(read)?;
        if conn.is_none() {
            let c = Conn::connect(peer.addr, &inner.me, Some(peer.fingerprint.clone()), Duration::from_secs(5))?;
            let h = t.hold(&c.tcp)?;
            *conn = Some((c, h));
        }
        let Some((c, _)) = conn.as_mut() else { return Err(Fail::Broken(tr!("no connection").to_owned())) };
        // The receiver first checks the part it has, reading it all.
        let slack = Duration::from_secs(60 + offset / 50_000_000);
        c.read_timeout(slack);
        c.write_timeout(slack);
        let len = item.size - offset;
        let mut local: Option<io::Error> = None;
        let mut moved = 0u64;
        let sent = c.post(&q, &extra, mime(&item.name), len, &mut |w| {
            let mut buf = vec![0u8; 256 * 1024];
            let mut left = len;
            while left > 0 {
                if t.cancelled() {
                    return Err(io::Error::other("cancelled"));
                }
                let cap = left.min(buf.len() as u64) as usize;
                let n = match f.read(&mut buf[..cap]) {
                    Ok(0) => {
                        local = Some(io::Error::other(tr!("it became shorter while being sent")));
                        return Err(io::Error::other("source"));
                    }
                    Err(e) => {
                        local = Some(e);
                        return Err(io::Error::other("source"));
                    }
                    Ok(n) => n,
                };
                w.write_all(&buf[..n])?;
                left -= n as u64;
                moved += n as u64;
                t.done.fetch_add(n as u64, Ordering::Relaxed);
            }
            Ok(())
        });
        if let Some(e) = local {
            return Err(read(e));
        }
        // Refused while still sending: the reason is in the answer.
        let answer = c.response();
        let (code, body) = match (sent, answer) {
            (_, Ok(a)) => a,
            (Err(e), Err(_)) | (Ok(()), Err(e)) => return Err(e.into()),
        };
        match code {
            200..=299 => return Ok(()),
            422 if offset > 0 => {
                t.done.fetch_sub(offset + moved, Ordering::Relaxed);
                offset = 0;
                *conn = None;
            }
            // Its session is gone: the user there stopped it.
            403 => {
                *lock(&t.note) = cancelled_there().to_owned();
                return Err(Fail::Cancelled);
            }
            _ if body.is_empty() => return Err(Fail::Final(trf!("it answered with error {code}"))),
            _ => return Err(Fail::Final(trf!("it answered: {}", message(&body)))),
        }
    }
}

// ---------------------------------------------------------------- pairing

pub(super) fn pair(inner: &Arc<Inner>, peer: Peer) {
    {
        let mut s = lock(&inner.shared);
        if s.pairing.is_some() {
            return;
        }
        s.pairing = Some(Pairing {
            id: next_id(),
            ours: true,
            name: peer.name.clone(),
            fingerprint: peer.fingerprint.clone(),
            code: None,
            mine: None,
            at: Instant::now(),
            commit: String::new(),
            nonce: String::new(),
        });
    }
    let inner = inner.clone();
    std::thread::spawn(move || {
        let id = lock(&inner.shared).pairing.as_ref().map(|p| p.id);
        let r = pair_with(&inner, &peer);
        {
            let mut s = lock(&inner.shared);
            if s.pairing.as_ref().map(|p| p.id) == id {
                s.pairing = None;
            }
        }
        match r {
            Ok(true) => {
                inner.trust(&peer.fingerprint, &peer.name);
                inner.notice(trf!("Paired with {}", peer.name), false);
            }
            Ok(false) => inner.notice(trf!("Not paired with {}", peer.name), true),
            Err(e) => inner.notice(trf!("Could not pair with {}: {e}", peer.name), true),
        }
    });
}

fn pair_with(inner: &Inner, peer: &Peer) -> Result<bool, String> {
    let io = |e: io::Error| plain(&e);
    let mut c = Conn::connect(peer.addr, &inner.me, Some(peer.fingerprint.clone()), Duration::from_secs(5)).map_err(io)?;
    let mine = random_hex(32);
    let ask = |c: &mut Conn, path: &str, m: &PairMsg| -> Result<PairMsg, String> {
        let (code, body) = c.post_json(path, m).map_err(io)?;
        if code != 200 {
            return Err(message(&body));
        }
        serde_json::from_slice(&body).map_err(|_| tr!("unexpected answer").to_owned())
    };
    let commit = hex(&Sha256::digest(mine.as_bytes()));
    let theirs = ask(&mut c, "/api/circleback/v1/pair", &PairMsg { info: Some(inner.info()), commit, ..Default::default() })?.nonce;
    ask(&mut c, "/api/circleback/v1/pair-reveal", &PairMsg { nonce: mine.clone(), ..Default::default() })?;
    let code = pair_code(&inner.me.fingerprint, &peer.fingerprint, &mine, &theirs);
    if let Some(p) = &mut lock(&inner.shared).pairing {
        p.code = Some(code);
    }
    (inner.wake)();
    let at = Instant::now();
    let ok = loop {
        match lock(&inner.shared).pairing.as_ref().map(|p| p.mine) {
            None => break false,
            Some(Some(a)) => break a,
            Some(None) if at.elapsed() > ANSWER_TIME => break false,
            Some(None) => {}
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    // The connection was silent while the user compared; use a fresh one.
    drop(c);
    let mut c = Conn::connect(peer.addr, &inner.me, Some(peer.fingerprint.clone()), Duration::from_secs(5)).map_err(io)?;
    c.read_timeout(ANSWER_TIME + Duration::from_secs(20));
    let r = ask(&mut c, "/api/circleback/v1/pair-confirm", &PairMsg { ok, ..Default::default() })?;
    Ok(ok && r.ok)
}
