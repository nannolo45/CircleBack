//! The receiving side: a small HTTPS server with LocalSend's upload API and
//! CircleBack's pairing.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use serde_json::json;
use sha2::{Digest, Sha256};

use super::net::{Conn, Request, hex, random_hex};
use super::proto::{self, Accepted, AcceptedExt, Info, Offer, PairMsg, clean_label};
use super::{ANSWER_TIME, Answer, Inner, Incoming, Pairing, STAGING, State, Transfer, free_name, lock, new_transfer, next_id, pair_code, title_of};

/// A session that hears nothing for this long was broken off.
const QUIET: Duration = Duration::from_secs(20);
/// A broken transfer can go on without asking again for this long.
const RESUME_TIME: Duration = Duration::from_secs(30 * 60);
/// Left-over parts are deleted after this long.
const KEEP_PARTS: Duration = Duration::from_secs(7 * 24 * 3600);
const MAX_CONNS: usize = 64;
const MAX_CONNS_PER_IP: usize = 16;

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Waiting,
    Arriving,
    Done,
}

struct Slot {
    rel: PathBuf,
    size: u64,
    token: String,
    modified: Option<SystemTime>,
    part: Part,
    /// Bytes counted as done for this file.
    counted: u64,
}

/// An accepted offer whose files are arriving.
pub(super) struct Session {
    key: String,
    peer: Option<String>,
    ip: IpAddr,
    /// The sender's own port, to tell it when we cancel.
    port: u16,
    files: HashMap<String, Slot>,
    staging: PathBuf,
    dest: PathBuf,
    transfer: Arc<Transfer>,
    /// A CircleBack sender: it can resume, so parts are kept.
    resumes: bool,
    trusted: bool,
    last: Instant,
    active: Arc<AtomicUsize>,
}

#[cfg(test)]
impl Session {
    pub(super) fn idle(&self) -> bool {
        self.active.load(Ordering::Relaxed) == 0
    }
}

pub(super) struct Resumable {
    peer: String,
    /// The sender's name for the transfer.
    tag: String,
    dest: PathBuf,
    staging: PathBuf,
    transfer: Arc<Transfer>,
    at: Instant,
}

struct Reply(u16, serde_json::Value);

fn refuse(code: u16, why: &str) -> Reply {
    Reply(code, json!({ "message": why }))
}

pub(super) fn start(inner: &Arc<Inner>, stop: Arc<AtomicBool>) -> Result<u16, String> {
    let config = inner.me.server_config()?;
    let ip: IpAddr = if inner.net.local_only { [127, 0, 0, 1].into() } else { [0, 0, 0, 0].into() };
    // LocalSend itself may run here and hold the usual port.
    let want = inner.net.port;
    let ports = if want == 0 { vec![0] } else { (want..want + 10).chain([0]).collect() };
    let mut last = String::new();
    let listener = ports
        .into_iter()
        .find_map(|p| TcpListener::bind((ip, p)).map_err(|e| last = e.to_string()).ok())
        .ok_or(last)?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();

    let me = inner.clone();
    let flag = stop.clone();
    std::thread::spawn(move || {
        let conns: Arc<std::sync::Mutex<HashMap<IpAddr, usize>>> = Arc::default();
        for tcp in listener.incoming() {
            if flag.load(Ordering::Relaxed) {
                return;
            }
            let Ok(tcp) = tcp else {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            let Ok(addr) = tcp.peer_addr() else { continue };
            {
                let mut c = lock(&conns);
                let total: usize = c.values().sum();
                let mine = c.entry(addr.ip()).or_default();
                if total >= MAX_CONNS || *mine >= MAX_CONNS_PER_IP {
                    continue;
                }
                *mine += 1;
            }
            let (me, conns, config, flag) = (me.clone(), conns.clone(), config.clone(), flag.clone());
            std::thread::spawn(move || {
                if let Ok(c) = Conn::accept(tcp, config) {
                    let _ = serve(&me, c, addr, &flag);
                }
                let mut c = lock(&conns);
                if let Some(n) = c.get_mut(&addr.ip()) {
                    *n -= 1;
                    if *n == 0 {
                        c.remove(&addr.ip());
                    }
                }
            });
        }
    });

    let me = inner.clone();
    std::thread::spawn(move || {
        let inbox = lock(&me.config).inbox();
        clean_old_parts(&inbox);
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(1));
            janitor(&me, false);
        }
        janitor(&me, true);
    });
    Ok(port)
}

/// Deletes parts of transfers nobody continued.
fn clean_old_parts(inbox: &Path) {
    let dir = inbox.join(STAGING);
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|d| d > KEEP_PARTS));
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    let _ = std::fs::remove_dir(&dir);
}

/// Ends sessions whose sender went away, and forgets old resumable ones.
fn janitor(inner: &Inner, all: bool) {
    let broken: Vec<Session> = {
        let mut s = lock(&inner.sessions);
        let ids: Vec<String> = s
            .iter()
            .filter(|(_, x)| all || (x.active.load(Ordering::Relaxed) == 0 && x.last.elapsed() > QUIET))
            .map(|(id, _)| id.clone())
            .collect();
        ids.iter().filter_map(|id| s.remove(id)).collect()
    };
    for s in broken {
        break_off(inner, s);
    }
    let old: Vec<Resumable> = {
        let mut r = lock(&inner.resumable);
        let sessions = lock(&inner.sessions);
        let keys: Vec<String> = r
            .iter()
            .filter(|(k, x)| (all || x.at.elapsed() > RESUME_TIME) && !sessions.values().any(|s| s.key == **k))
            .map(|(k, _)| k.clone())
            .collect();
        keys.iter().filter_map(|k| r.remove(k)).collect()
    };
    for r in old {
        if !r.transfer.state().over() {
            inner.set(&r.transfer, State::Failed(format!("{} didn't come back", r.transfer.peer)));
        }
    }
}

/// The sender is gone. Between CircleBacks the parts stay, to go on from;
/// otherwise what is complete is kept and the rest deleted.
fn break_off(inner: &Inner, mut s: Session) {
    if s.resumes {
        if let Some(r) = lock(&inner.resumable).get_mut(&s.key) {
            r.at = Instant::now();
        }
        inner.set(&s.transfer, State::Interrupted);
        return;
    }
    let done = s.files.values().filter(|f| f.part == Part::Done).count();
    let all = s.files.len();
    for f in s.files.values().filter(|f| f.part != Part::Done) {
        let _ = std::fs::remove_file(s.staging.join(&f.rel));
    }
    s.files.retain(|_, f| f.part == Part::Done);
    let moved = if done > 0 { deliver(&s) } else { Ok(()) };
    let _ = std::fs::remove_dir_all(&s.staging);
    let _ = std::fs::remove_dir(s.dest.join(STAGING));
    let why = match moved {
        Err(e) => e.to_string(),
        Ok(()) if done > 0 => format!("The connection broke: {done} of {all} files arrived"),
        Ok(()) => "The connection broke".to_owned(),
    };
    inner.set(&s.transfer, State::Failed(why));
}

/// Cancelled on this side.
pub(super) fn cancel(inner: &Arc<Inner>, t: &Arc<Transfer>) {
    let found = {
        let mut m = lock(&inner.sessions);
        let id = m.iter().find(|(_, s)| s.transfer.id == t.id).map(|(id, _)| id.clone());
        id.and_then(|id| m.remove(&id).map(|s| (id, s)))
    };
    let parked = {
        let mut r = lock(&inner.resumable);
        let k = r.iter().find(|(_, r)| r.transfer.id == t.id).map(|(k, _)| k.clone());
        k.and_then(|k| r.remove(&k))
    };
    inner.set(t, State::Cancelled);
    let me = inner.clone();
    std::thread::spawn(move || {
        if let Some((id, s)) = found {
            // Tell the sender, so it doesn't wait or try again. Uploads under
            // way see that they are cancelled; one that is stuck is cut off.
            if s.port != 0
                && let Ok(mut c) = Conn::connect(SocketAddr::new(s.ip, s.port), &me.me, s.peer.clone(), Duration::from_secs(3))
            {
                let _ = c.post_json(&format!("/api/localsend/v2/cancel?sessionId={id}"), &json!({}));
            }
            s.transfer.hang_up();
            wait_quiet(&s.active);
            drop_parts(&s.staging);
        } else if let Some(r) = parked {
            drop_parts(&r.staging);
        }
    });
}

fn drop_parts(staging: &Path) {
    let _ = std::fs::remove_dir_all(staging);
    if let Some(p) = staging.parent() {
        // Goes only when no other transfer is using it.
        let _ = std::fs::remove_dir(p);
    }
}

/// Waits for uploads that were just hung up to let go of their files.
fn wait_quiet(active: &AtomicUsize) {
    let t = Instant::now();
    while active.load(Ordering::Acquire) > 0 && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn serve(inner: &Arc<Inner>, mut c: Conn, addr: SocketAddr, stop: &AtomicBool) -> io::Result<()> {
    while let Some(mut r) = c.request()? {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Reply(code, body) = match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/api/localsend/v2/info" | "/api/localsend/v1/info") => Reply(200, info(inner)),
            ("POST", "/api/localsend/v2/register") => register(inner, &mut c, &mut r, addr)?,
            ("POST", "/api/localsend/v2/prepare-upload") => prepare(inner, &mut c, &mut r, addr)?,
            ("POST", "/api/localsend/v2/upload") => upload(inner, &mut c, &mut r, addr)?,
            ("POST", "/api/localsend/v2/cancel") => cancelled(inner, &c, &r, addr),
            ("POST", "/api/circleback/v1/pair") => pair_ask(inner, &mut c, &mut r)?,
            ("POST", "/api/circleback/v1/pair-reveal") => pair_reveal(inner, &mut c, &mut r)?,
            ("POST", "/api/circleback/v1/pair-confirm") => pair_confirm(inner, &mut c, &mut r)?,
            _ => refuse(404, "Not found"),
        };
        let close = r.close || !r.body.finished();
        let json = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
        c.respond(code, &json, close)?;
        if close {
            // Closing with unread data would reset the connection and could
            // take our answer with it: read a little more first.
            let _ = c.tcp.set_read_timeout(Some(Duration::from_millis(500)));
            let mut b = vec![0u8; 64 * 1024];
            for _ in 0..64 {
                if !matches!(c.read_body(&mut r.body, &mut b), Ok(n) if n > 0) {
                    break;
                }
            }
            return Ok(());
        }
    }
    Ok(())
}

fn info(inner: &Inner) -> serde_json::Value {
    serde_json::to_value(inner.info()).unwrap_or_default()
}

fn read_json<T: serde::de::DeserializeOwned>(c: &mut Conn, r: &mut Request, max: usize) -> io::Result<Option<T>> {
    let b = c.read_all(&mut r.body, max)?;
    Ok(serde_json::from_slice(&b).ok())
}

/// A device may only claim the fingerprint its certificate proves.
fn proven(c: &Conn, info: &Info) -> Option<String> {
    c.peer.clone().filter(|fp| fp.eq_ignore_ascii_case(&info.fingerprint))
}

fn register(inner: &Inner, c: &mut Conn, r: &mut Request, addr: SocketAddr) -> io::Result<Reply> {
    let Some(i) = read_json::<Info>(c, r, 64 * 1024)? else { return Ok(refuse(400, "Invalid body")) };
    if let Some(fp) = proven(c, &i)
        && i.protocol == "https"
        && i.port != 0
    {
        inner.met(&i, &fp, SocketAddr::new(addr.ip(), i.port));
    }
    Ok(Reply(200, info(inner)))
}

/// Same sender, same files: the same key, so a broken transfer is found again.
fn offer_key(peer: &str, o: &Offer) -> String {
    let mut v: Vec<String> = o
        .files
        .values()
        .map(|f| {
            let m = f.metadata.as_ref().and_then(|m| m.modified.as_deref()).unwrap_or("");
            format!("{:?} {} {m:?}", f.file_name, f.size)
        })
        .collect();
    v.sort();
    let mut h = Sha256::new();
    h.update(peer.as_bytes());
    for l in v {
        h.update(b"\n");
        h.update(l.as_bytes());
    }
    hex(&h.finalize()[..12])
}

fn prepare(inner: &Arc<Inner>, c: &mut Conn, r: &mut Request, addr: SocketAddr) -> io::Result<Reply> {
    let Some(o) = read_json::<Offer>(c, r, 32 << 20)? else { return Ok(refuse(400, "Invalid body")) };
    if o.files.is_empty() && o.circleback.as_ref().is_none_or(|e| e.dirs.is_empty()) {
        return Ok(refuse(400, "No files provided"));
    }
    if c.peer.is_some() && proven(c, &o.info).is_none() {
        return Ok(refuse(403, "Fingerprint does not match the client certificate"));
    }
    let peer = c.peer.clone();
    let dirs = o.circleback.as_ref().map(|e| e.dirs.clone()).unwrap_or_default();
    let Some((places, dirs)) = proto::plan(&o.files, &dirs) else {
        return Ok(refuse(400, "A file name is not allowed"));
    };
    let Some(total) = o.files.values().try_fold(0u64, |a, f| a.checked_add(f.size)) else {
        return Ok(refuse(400, "Invalid size"));
    };
    let config = lock(&inner.config).clone();
    let trusted = peer.as_deref().is_some_and(|p| config.trusts(p));
    let resumes = o.circleback.is_some() && peer.is_some();
    let key = match &peer {
        Some(p) if resumes => offer_key(p, &o),
        _ => random_hex(12),
    };

    // Top-level names, as the user will see them.
    let mut tops: Vec<String> = places
        .values()
        .chain(&dirs)
        .filter_map(|p| p.components().next())
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    tops.sort_by_key(|t| t.to_lowercase());
    tops.dedup();

    let tag = o.circleback.as_ref().map(|e| e.transfer.clone()).unwrap_or_default();
    let other = lock(&inner.resumable).get(&key).is_some_and(|x| x.tag != tag);
    if other && lock(&inner.sessions).values().any(|s| s.key == key) {
        return Ok(refuse(409, "Already receiving these files"));
    }
    let earlier = lock(&inner.resumable)
        .get(&key)
        .filter(|x| Some(&x.peer) == peer.as_ref() && x.at.elapsed() < RESUME_TIME)
        .map(|x| (x.dest.clone(), x.transfer.clone()));
    let name = clean_label(&o.info.alias, 40);
    let (dest, transfer) = if let Some(e) = earlier {
        // Take over from the attempt that broke, if it still hangs.
        let old = {
            let mut m = lock(&inner.sessions);
            let id = m.iter().find(|(_, s)| s.key == key).map(|(id, _)| id.clone());
            id.and_then(|id| m.remove(&id))
        };
        if let Some(old) = old {
            old.transfer.hang_up();
            wait_quiet(&old.active);
        }
        e
    } else {
        let dest = if trusted && !config.ask_trusted {
            config.inbox()
        } else {
            match ask(inner, c, &o, &name, peer.clone(), &tops, total)? {
                Ok(d) => d,
                Err(r) => return Ok(r),
            }
        };
        let t = inner.add_transfer(new_transfer(false, name, title_of(&tops), total, None));
        (dest, t)
    };

    // Asked just now, the user may have chosen to trust the device.
    let trusted = trusted || peer.as_deref().is_some_and(|p| lock(&inner.config).trusts(p));
    let staging = dest.join(STAGING).join(&key);
    let made = std::fs::create_dir_all(&staging).and_then(|_| {
        for d in &dirs {
            std::fs::create_dir_all(staging.join(d))?;
        }
        Ok(())
    });
    if let Err(e) = made {
        inner.set(&transfer, State::Failed(format!("Can't write to {}: {e}", dest.display())));
        return Ok(refuse(500, "The files can't be saved"));
    }

    let mut offsets = HashMap::new();
    let mut have = 0;
    let mut files = HashMap::new();
    for (id, f) in &o.files {
        let Some(rel) = places.get(id).cloned() else { continue };
        let mut counted = 0;
        if resumes && let Ok(m) = std::fs::symlink_metadata(staging.join(&rel)) {
            if m.is_file() && m.len() <= f.size {
                counted = m.len();
                offsets.insert(id.clone(), counted);
            } else {
                let _ = std::fs::remove_file(staging.join(&rel));
            }
        }
        have += counted;
        let modified = f
            .metadata
            .as_ref()
            .and_then(|m| m.modified.as_deref())
            .and_then(|m| m.parse::<jiff::Timestamp>().ok())
            .and_then(|t| SystemTime::try_from(t).ok());
        files.insert(id.clone(), Slot { rel, size: f.size, token: random_hex(16), modified, part: Part::Waiting, counted });
    }
    transfer.done.store(have, Ordering::Relaxed);
    transfer.base.store(have, Ordering::Relaxed);
    if resumes && let Some(p) = &peer {
        lock(&inner.resumable).insert(
            key.clone(),
            Resumable { peer: p.clone(), tag, dest: dest.clone(), staging: staging.clone(), transfer: transfer.clone(), at: Instant::now() },
        );
    }
    let session_id = random_hex(16);
    let answer = Accepted {
        session_id: session_id.clone(),
        files: files.iter().map(|(id, f)| (id.clone(), f.token.clone())).collect(),
        circleback: resumes.then_some(AcceptedExt { offsets }),
    };
    let nothing = files.is_empty();
    let s = Session {
        key,
        peer,
        ip: addr.ip(),
        port: o.info.port,
        files,
        staging,
        dest,
        transfer: transfer.clone(),
        resumes,
        trusted,
        last: Instant::now(),
        active: Arc::default(),
    };
    if nothing {
        // Only empty folders.
        return Ok(finish(inner, s));
    }
    lock(&inner.sessions).insert(session_id, s);
    inner.set(&transfer, State::Running);
    Ok(Reply(200, serde_json::to_value(&answer).unwrap_or_default()))
}

/// Asks the user. The inner error is the answer for the sender.
fn ask(
    inner: &Inner,
    c: &mut Conn,
    o: &Offer,
    name: &str,
    peer: Option<String>,
    tops: &[String],
    total: u64,
) -> io::Result<Result<PathBuf, Reply>> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let id = next_id();
    let one = o.files.values().next().filter(|_| o.files.len() == 1);
    let message = one.filter(|f| f.file_type.starts_with("text")).and_then(|f| f.preview.clone());
    {
        let mut s = lock(&inner.shared);
        // One question per device, four in all: more would only bury the user.
        if s.incoming.len() >= 4 || s.incoming.iter().any(|i| i.fingerprint == peer && (peer.is_some() || i.from == name)) {
            return Ok(Err(refuse(409, "Blocked by another session")));
        }
        s.incoming.push(Incoming {
            id,
            from: name.to_owned(),
            fingerprint: peer,
            names: tops.to_vec(),
            files: o.files.len(),
            bytes: total,
            message,
            at: Instant::now(),
            answer: tx,
        });
    }
    (inner.wake)();
    let t = Instant::now();
    let answer = loop {
        match rx.recv_timeout(Duration::from_millis(400)) {
            Ok(a) => break Some(a),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break None,
            Err(_) if t.elapsed() > ANSWER_TIME || !c.still_there() => break None,
            Err(_) => {}
        }
    };
    lock(&inner.shared).incoming.retain(|i| i.id != id);
    (inner.wake)();
    Ok(match answer {
        Some(Answer::Accept(d)) => Ok(d),
        Some(Answer::Read) => Err(Reply(204, serde_json::Value::Null)),
        Some(Answer::Decline) | None => Err(refuse(403, "Rejected")),
    })
}

/// Lowers the count of running uploads when an upload ends in any way.
struct Active(Arc<AtomicUsize>);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

fn upload(inner: &Arc<Inner>, c: &mut Conn, r: &mut Request, addr: SocketAddr) -> io::Result<Reply> {
    let (Some(sid), Some(fid), Some(token)) = (r.arg("sessionId"), r.arg("fileId"), r.arg("token")) else {
        return Ok(refuse(400, "Missing parameters"));
    };
    let (sid, fid) = (sid.to_owned(), fid.to_owned());
    let offset: u64 = r.arg("offset").and_then(|o| o.parse().ok()).unwrap_or(0);
    let (path, size, modified, transfer, _active) = {
        let mut m = lock(&inner.sessions);
        let Some(s) = m.get_mut(&sid) else { return Ok(refuse(403, "Invalid token")) };
        // The same device: by certificate, or by address without one.
        let same = if s.peer.is_some() { s.peer == c.peer } else { s.ip == addr.ip() };
        let Some(f) = s.files.get_mut(&fid) else { return Ok(refuse(403, "Invalid token")) };
        if !same || f.token != token || f.part != Part::Waiting {
            return Ok(refuse(403, "Invalid token"));
        }
        f.part = Part::Arriving;
        s.last = Instant::now();
        s.active.fetch_add(1, Ordering::Acquire);
        (s.staging.join(&f.rel), f.size, f.modified, s.transfer.clone(), Active(s.active.clone()))
    };
    let mut moved = 0;
    let got = transfer
        .hold(&c.tcp)
        .and_then(|_hold| receive(c, r, &path, size, offset, modified, &transfer, &mut moved));
    let mut m = lock(&inner.sessions);
    // Gone when it was cancelled, or taken over by a new attempt.
    let Some(s) = m.get_mut(&sid) else { return Ok(refuse(403, "Cancelled")) };
    s.last = Instant::now();
    let Some(f) = s.files.get_mut(&fid) else { return Ok(refuse(403, "Invalid token")) };
    match got {
        Ok(true) => {
            f.part = Part::Done;
            if s.files.values().any(|f| f.part != Part::Done) {
                return Ok(Reply(200, serde_json::Value::Null));
            }
            let Some(s) = m.remove(&sid) else { return Ok(refuse(500, "Session lost")) };
            drop(m);
            Ok(finish(inner, s))
        }
        Ok(false) => {
            // The part we had doesn't match the file any more.
            f.part = Part::Waiting;
            transfer.done.fetch_sub(f.counted.min(transfer.done.load(Ordering::Relaxed)), Ordering::Relaxed);
            f.counted = 0;
            Ok(refuse(422, "Start this file again"))
        }
        Err(e) => {
            f.part = Part::Waiting;
            // LocalSend sends the whole file again; a CircleBack makes a new
            // offer, and what is here is counted then.
            if !s.resumes {
                s.transfer.done.fetch_sub(moved, Ordering::Relaxed);
            }
            let full = matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem);
            if full {
                let Some(s) = m.remove(&sid) else { return Err(e) };
                drop(m);
                lock(&inner.resumable).remove(&s.key);
                s.transfer.hang_up();
                inner.set(&s.transfer, State::Failed(format!("Can't save the files: {e}")));
                drop(_active);
                wait_quiet(&s.active);
                drop_parts(&s.staging);
                return Ok(refuse(500, "The files can't be saved"));
            }
            Err(e)
        }
    }
}

/// Writes one file, adding up the bytes in `moved`. False: the first `offset` bytes differ from the sender's.
#[allow(clippy::too_many_arguments)]
fn receive(c: &mut Conn, r: &mut Request, path: &Path, size: u64, offset: u64, modified: Option<SystemTime>, t: &Transfer, moved: &mut u64) -> io::Result<bool> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut f = File::options().read(true).write(true).create(true).truncate(false).open(path)?;
    if offset > 0 {
        let same = f.metadata()?.len() >= offset && r.prefix.as_deref() == Some(hash_start(&mut f, offset, t)?.as_str());
        if !same {
            f.set_len(0)?;
            return Ok(false);
        }
    }
    f.set_len(offset)?;
    f.seek(SeekFrom::Start(offset))?;
    let mut at = offset;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        // Fill the buffer before writing: TLS hands out 16 KB at a time.
        let mut n = 0;
        while n < buf.len() {
            let k = c.read_body(&mut r.body, &mut buf[n..])?;
            if k == 0 {
                break;
            }
            n += k;
        }
        if n == 0 {
            break;
        }
        if t.cancelled() {
            return Err(io::Error::other("cancelled"));
        }
        at += n as u64;
        if at > size {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "more data than announced"));
        }
        f.write_all(&buf[..n])?;
        *moved += n as u64;
        t.done.fetch_add(n as u64, Ordering::Relaxed);
    }
    if at != size {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if let Some(m) = modified {
        let _ = f.set_modified(m);
    }
    Ok(true)
}

/// SHA-256 of the first `len` bytes.
pub(super) fn hash_start(f: &mut File, len: u64, t: &Transfer) -> io::Result<String> {
    f.seek(SeekFrom::Start(0))?;
    let mut h = Sha256::new();
    let mut left = len;
    let mut buf = vec![0u8; 256 * 1024];
    while left > 0 {
        if t.cancelled() {
            return Err(io::Error::other("cancelled"));
        }
        let cap = left.min(buf.len() as u64) as usize;
        let n = f.read(&mut buf[..cap])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        h.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(hex(&h.finalize()))
}

/// Everything arrived: move it out of the staging folder.
fn finish(inner: &Inner, s: Session) -> Reply {
    let r = deliver(&s);
    lock(&inner.resumable).remove(&s.key);
    match r {
        Ok(()) => {
            drop_parts(&s.staging);
            s.transfer.done.store(s.transfer.total.load(Ordering::Relaxed), Ordering::Relaxed);
            inner.set(&s.transfer, State::Done);
            Reply(200, serde_json::Value::Null)
        }
        Err(e) => {
            inner.set(&s.transfer, State::Failed(format!("The files arrived in {} but could not be moved: {e}", s.staging.display())));
            refuse(500, "The files can't be saved")
        }
    }
}

/// Moves each top-level file and folder to a free name in the destination.
fn deliver(s: &Session) -> io::Result<()> {
    if !s.trusted {
        for f in s.files.values() {
            mark_foreign(&s.staging.join(&f.rel), f.modified);
        }
    }
    let mut tops: Vec<_> = std::fs::read_dir(&s.staging)?.collect::<Result<_, _>>()?;
    tops.sort_by_key(|e| e.file_name());
    // One delivery at a time, so two transfers don't pick the same free name.
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = lock(&ONE);
    for e in tops {
        let is_dir = e.file_type()?.is_dir();
        let to = free_name(&s.dest, &e.file_name().to_string_lossy(), is_dir);
        std::fs::rename(e.path(), &to)?;
        lock(&s.transfer.results).push(to);
    }
    Ok(())
}

/// Windows: marks a file as coming from elsewhere, so SmartScreen checks
/// programs from devices that aren't trusted.
fn mark_foreign(path: &Path, modified: Option<SystemTime>) {
    if cfg!(windows) {
        let mut s = path.as_os_str().to_owned();
        s.push(":Zone.Identifier");
        let _ = std::fs::write(PathBuf::from(s), "[ZoneTransfer]\r\nZoneId=3\r\n");
        if let Some(m) = modified
            && let Ok(f) = File::options().write(true).open(path)
        {
            let _ = f.set_modified(m);
        }
    }
}

/// The sender cancelled, or a receiver we are sending to did.
fn cancelled(inner: &Arc<Inner>, c: &Conn, r: &Request, addr: SocketAddr) -> Reply {
    let Some(sid) = r.arg("sessionId") else { return Reply(200, serde_json::Value::Null) };
    let ours = {
        let mut m = lock(&inner.sessions);
        let same = m.get(sid).is_some_and(|s| if s.peer.is_some() { s.peer == c.peer } else { s.ip == addr.ip() });
        if same { m.remove(sid) } else { None }
    };
    if let Some(s) = ours {
        s.transfer.cancel.store(true, Ordering::Relaxed);
        s.transfer.hang_up();
        lock(&inner.resumable).remove(&s.key);
        inner.set(&s.transfer, State::Cancelled);
        std::thread::spawn(move || {
            wait_quiet(&s.active);
            drop_parts(&s.staging);
        });
    } else if let Some(fp) = &c.peer {
        super::client::cancelled_by(inner, fp, sid);
    }
    Reply(200, serde_json::Value::Null)
}

// ---------------------------------------------------------------- pairing

fn pair_ask(inner: &Inner, c: &mut Conn, r: &mut Request) -> io::Result<Reply> {
    let Some(m) = read_json::<PairMsg>(c, r, 64 * 1024)? else { return Ok(refuse(400, "Invalid body")) };
    let Some((i, fp)) = m.info.and_then(|i| proven(c, &i).map(|fp| (i, fp))) else {
        return Ok(refuse(403, "Unknown device"));
    };
    // Only with the Nearby window open: a code out of nowhere tells the user
    // nothing.
    if !inner.looking.load(Ordering::Relaxed) {
        return Ok(refuse(403, "The Nearby window isn't open there"));
    }
    let nonce = random_hex(32);
    let mut s = lock(&inner.shared);
    if s.pairing.as_ref().is_some_and(|p| p.at.elapsed() < ANSWER_TIME) {
        return Ok(refuse(409, "Busy with another pairing"));
    }
    s.pairing = Some(Pairing {
        id: next_id(),
        ours: false,
        name: clean_label(&i.alias, 40),
        fingerprint: fp,
        code: None,
        mine: None,
        at: Instant::now(),
        commit: m.commit,
        nonce: nonce.clone(),
    });
    Ok(Reply(200, json!({ "nonce": nonce })))
}

fn pair_reveal(inner: &Inner, c: &mut Conn, r: &mut Request) -> io::Result<Reply> {
    let Some(m) = read_json::<PairMsg>(c, r, 64 * 1024)? else { return Ok(refuse(400, "Invalid body")) };
    let mut s = lock(&inner.shared);
    let Some(p) = s.pairing.as_mut().filter(|p| Some(&p.fingerprint) == c.peer.as_ref() && p.code.is_none() && !p.commit.is_empty()) else {
        return Ok(refuse(403, "No pairing"));
    };
    if hex(&Sha256::digest(m.nonce.as_bytes())) != p.commit {
        s.pairing = None;
        return Ok(refuse(403, "The numbers don't match"));
    }
    p.code = Some(pair_code(&p.fingerprint, &inner.me.fingerprint, &m.nonce, &p.nonce));
    drop(s);
    (inner.wake)();
    Ok(Reply(200, json!({ "ok": true })))
}

/// The other user answered; wait for ours.
fn pair_confirm(inner: &Inner, c: &mut Conn, r: &mut Request) -> io::Result<Reply> {
    let Some(m) = read_json::<PairMsg>(c, r, 64 * 1024)? else { return Ok(refuse(400, "Invalid body")) };
    let mine = |s: &super::Shared| {
        s.pairing
            .as_ref()
            .filter(|p| Some(&p.fingerprint) == c.peer.as_ref() && p.code.is_some())
            .map(|p| (p.id, p.name.clone(), p.fingerprint.clone(), p.mine))
    };
    let Some((id, name, fp, _)) = mine(&lock(&inner.shared)) else { return Ok(refuse(403, "No pairing")) };
    let t = Instant::now();
    let ours = loop {
        if !m.ok || t.elapsed() > ANSWER_TIME {
            break false;
        }
        match mine(&lock(&inner.shared)) {
            Some((i, _, _, Some(a))) if i == id => break a,
            Some((i, _, _, None)) if i == id => {}
            _ => break false,
        }
        std::thread::sleep(Duration::from_millis(150));
    };
    let ok = m.ok && ours;
    if ok {
        inner.trust(&fp, &name);
        inner.notice(format!("Paired with {name}"), false);
    } else {
        inner.notice(format!("Not paired with {name}"), true);
    }
    let mut s = lock(&inner.shared);
    if s.pairing.as_ref().is_some_and(|p| p.id == id) {
        s.pairing = None;
    }
    drop(s);
    (inner.wake)();
    Ok(Reply(200, json!({ "ok": ok })))
}
