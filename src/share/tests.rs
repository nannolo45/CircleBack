//! Two devices on this machine, talking over 127.0.0.1.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant};

use super::proto::{FileInfo, clean_label, clean_path, plan};
use super::*;

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("cb-share-{}-{}", std::process::id(), next_id()));
        std::fs::create_dir_all(&p).unwrap();
        Temp(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn device(dir: &Path, name: &str) -> Share {
    let home = dir.join(name);
    let inbox = home.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let s = Share::with(home, Net { port: 0, local_only: true }, Box::new(|| {})).unwrap();
    s.change(|c| {
        c.name = name.to_owned();
        c.inbox = Some(inbox);
    });
    s.start();
    assert!(s.receiving(), "{:?}", s.view().problem);
    s
}

fn addr(s: &Share) -> SocketAddr {
    (Ipv4Addr::LOCALHOST, s.view().port.unwrap()).into()
}

/// `a` gets to know `b`.
fn meet(a: &Share, b: &Share) -> Peer {
    discovery::register(&a.inner, addr(b), None, Duration::from_secs(5)).unwrap();
    a.view().peers.into_iter().find(|p| p.fingerprint == b.inner.me.fingerprint).unwrap()
}

fn wait<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let t = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(t.elapsed() < Duration::from_secs(40), "waited too long: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn last_state(s: &Share) -> Option<State> {
    s.view().transfers.last().map(|t| t.state())
}

fn wait_state(s: &Share, want: State) {
    wait(&format!("{want:?}, now {:?}", last_state(s)), || (last_state(s).as_ref() == Some(&want)).then_some(()));
}

fn wait_failed(s: &Share) -> String {
    wait("a failure", || match last_state(s) {
        Some(State::Failed(e)) => Some(e),
        _ => None,
    })
}

fn data(len: usize, seed: u8) -> Vec<u8> {
    let mut x = u32::from(seed) + 1;
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect()
}

fn no_leftovers(inbox: &Path) {
    wait("the staging folder to go", || (!inbox.join(STAGING).exists()).then_some(()));
}

#[test]
fn a_folder_arrives_whole() {
    let t = Temp::new();
    let (a, b) = (device(&t.0, "a"), device(&t.0, "b"));
    let src = t.0.join("Trip");
    std::fs::create_dir_all(src.join("sub/empty")).unwrap();
    let big = data(3_000_001, 1);
    std::fs::write(src.join("big.bin"), &big).unwrap();
    std::fs::write(src.join("sub/ünïcode & 100%.txt"), b"hello").unwrap();
    std::fs::write(src.join("nothing"), b"").unwrap();
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    std::fs::File::options().write(true).open(src.join("big.bin")).unwrap().set_modified(old).unwrap();

    let peer = meet(&a, &b);
    assert!(peer.circleback && !peer.trusted);
    a.send(vec![src.clone()], &peer);
    let i = wait("the question", || b.view().incoming.pop());
    assert_eq!((i.from.as_str(), i.files, i.bytes), ("a", 3, 3_000_006));
    assert_eq!(i.names, ["Trip"]);
    let inbox = b.config().inbox();
    b.answer(i.id, Answer::Accept(inbox.clone()), false);
    wait_state(&a, State::Done);
    wait_state(&b, State::Done);
    let got = inbox.join("Trip");
    assert!(std::fs::read(got.join("big.bin")).unwrap() == big);
    assert_eq!(std::fs::read(got.join("sub/ünïcode & 100%.txt")).unwrap(), b"hello");
    assert_eq!(std::fs::read(got.join("nothing")).unwrap(), b"");
    assert!(got.join("sub/empty").is_dir());
    assert_eq!(std::fs::metadata(got.join("big.bin")).unwrap().modified().unwrap(), old);
    no_leftovers(&inbox);
    assert!(b.view().incoming.is_empty());

    // Again: next to the first, never over it.
    a.send(vec![src], &peer);
    let i = wait("the second question", || b.view().incoming.pop());
    b.answer(i.id, Answer::Accept(inbox.clone()), false);
    wait("the second copy", || inbox.join("Trip (2)/big.bin").exists().then_some(()));
}

#[test]
fn declining_and_cancelling() {
    let t = Temp::new();
    let (a, b) = (device(&t.0, "a"), device(&t.0, "b"));
    let f = t.0.join("x.bin");
    std::fs::write(&f, data(50_000, 2)).unwrap();
    let peer = meet(&a, &b);
    a.send(vec![f.clone()], &peer);
    let i = wait("the question", || b.view().incoming.pop());
    b.answer(i.id, Answer::Decline, false);
    assert!(wait_failed(&a).contains("declined"));

    // The sender gives up while the receiver is being asked: the question goes.
    a.send(vec![f], &peer);
    wait("the question", || b.view().incoming.pop());
    let id = a.view().transfers.last().unwrap().id;
    a.cancel(id);
    wait_state(&a, State::Cancelled);
    wait("the question to go", || b.view().incoming.is_empty().then_some(()));
    assert_eq!(std::fs::read_dir(b.config().inbox()).unwrap().count(), 0);
}

#[test]
fn the_speed_follows_the_transfer() {
    let t = Instant::now();
    let at = |s: u64| t + Duration::from_secs(s);
    let mut v = Speed { at: t, done: 0, rate: None };
    // A minute until the first bytes doesn't count.
    assert_eq!(v.update(at(60), 0), None);
    assert_eq!(v.update(at(61), 1000), Some(1000.0));
    for s in 62..90 {
        v.update(at(s), 1000 + (s - 61) * 5000);
    }
    let r = v.update(at(90), 1000 + 29 * 5000).unwrap();
    assert!((4900.0..=5000.0).contains(&r), "{r}");
}

/// People take a moment to answer; the sender must hear it at once then.
#[test]
fn a_late_answer_arrives_at_once() {
    let t = Temp::new();
    let (a, b) = (device(&t.0, "a"), device(&t.0, "b"));
    let f = t.0.join("x.bin");
    std::fs::write(&f, data(50_000, 2)).unwrap();
    let peer = meet(&a, &b);
    a.send(vec![f], &peer);
    let i = wait("the question", || b.view().incoming.pop());
    std::thread::sleep(Duration::from_secs(2));
    let at = Instant::now();
    b.answer(i.id, Answer::Accept(b.config().inbox()), false);
    while last_state(&a) != Some(State::Done) {
        assert!(at.elapsed() < Duration::from_secs(90), "never arrived");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(at.elapsed() < Duration::from_secs(5), "arrived {:?} after the answer", at.elapsed());
}

/// Passes connections on to `to`; cuts them all after `budget` bytes.
struct Wire {
    addr: SocketAddr,
    budget: Arc<AtomicI64>,
    slow: Arc<AtomicBool>,
}

fn wire(to: SocketAddr) -> Wire {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = l.local_addr().unwrap();
    let budget = Arc::new(AtomicI64::new(i64::MAX));
    let slow = Arc::new(AtomicBool::new(false));
    let (b, sl) = (budget.clone(), slow.clone());
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let Ok(d) = TcpStream::connect(to) else { continue };
            for (mut from, mut to) in [(c.try_clone().unwrap(), d.try_clone().unwrap()), (d, c)] {
                let (b, sl) = (b.clone(), sl.clone());
                std::thread::spawn(move || {
                    let mut buf = [0u8; 16 * 1024];
                    while let Ok(n) = from.read(&mut buf) {
                        if sl.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        if n == 0 || b.fetch_sub(n as i64, Ordering::Relaxed) < n as i64 || to.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    let _ = from.shutdown(Shutdown::Both);
                    let _ = to.shutdown(Shutdown::Both);
                });
            }
        }
    });
    Wire { addr, budget, slow }
}

#[test]
fn a_broken_transfer_goes_on() {
    let t = Temp::new();
    let (a, b) = (device(&t.0, "a"), device(&t.0, "b"));
    let f = t.0.join("movie.bin");
    let whole = data(12_000_000, 3);
    std::fs::write(&f, &whole).unwrap();
    let w = wire(addr(&b));
    let mut peer = meet(&a, &b);
    peer.addr = w.addr;
    a.inner.shared.lock().unwrap().peers.clear();
    w.budget.store(6_000_000, Ordering::Relaxed);
    a.send(vec![f], &peer);
    let i = wait("the question", || b.view().incoming.pop());
    b.answer(i.id, Answer::Accept(b.config().inbox()), false);
    wait_state(&a, State::Reconnecting);
    // The part that arrived stays and is used.
    let there = |d: &Path| {
        let k = std::fs::read_dir(d.join(STAGING)).ok()?.next()?.ok()?;
        std::fs::metadata(k.path().join("movie.bin")).ok().map(|m| m.len())
    };
    let part = there(&b.config().inbox()).unwrap();
    assert!(part > 1_000_000 && part < 7_000_000, "{part}");
    w.budget.store(i64::MAX, Ordering::Relaxed);
    wait_state(&a, State::Done);
    wait_state(&b, State::Done);
    assert!(b.view().incoming.is_empty(), "asked twice");
    assert_eq!(b.view().transfers.len(), 1);
    assert!(a.view().transfers[0].base.load(Ordering::Relaxed) >= 1_000_000, "started over");
    assert!(std::fs::read(b.config().inbox().join("movie.bin")).unwrap() == whole);
    no_leftovers(&b.config().inbox());
}

#[test]
fn a_damaged_part_is_sent_again() {
    let t = Temp::new();
    let (a, b) = (device(&t.0, "a"), device(&t.0, "b"));
    let f = t.0.join("movie.bin");
    let whole = data(8_000_000, 4);
    std::fs::write(&f, &whole).unwrap();
    let w = wire(addr(&b));
    let mut peer = meet(&a, &b);
    peer.addr = w.addr;
    a.inner.shared.lock().unwrap().peers.clear();
    w.budget.store(4_000_000, Ordering::Relaxed);
    a.send(vec![f], &peer);
    let i = wait("the question", || b.view().incoming.pop());
    b.answer(i.id, Answer::Accept(b.config().inbox()), false);
    wait_state(&a, State::Reconnecting);
    let k = std::fs::read_dir(b.config().inbox().join(STAGING)).unwrap().next().unwrap().unwrap().path().join("movie.bin");
    wait("the receiver to let go", || b.inner.sessions.lock().unwrap().values().all(|s| s.idle()).then_some(()));
    let mut part = std::fs::read(&k).unwrap();
    part[1000] ^= 1;
    std::fs::write(&k, part).unwrap();
    w.budget.store(i64::MAX, Ordering::Relaxed);
    wait_state(&a, State::Done);
    assert!(std::fs::read(b.config().inbox().join("movie.bin")).unwrap() == whole);
    let v = a.view().transfers[0].clone();
    assert_eq!(v.done.load(Ordering::Relaxed), 8_000_000);
}

#[test]
fn either_side_can_stop_a_running_transfer() {
    for receiver_stops in [false, true] {
        let t = Temp::new();
        let (a, b) = (device(&t.0, "a"), device(&t.0, "b"));
        // The receiver tells the sender at the address it knows it by.
        let f = t.0.join("big.bin");
        std::fs::write(&f, data(40_000_000, 5)).unwrap();
        let w = wire(addr(&b));
        w.slow.store(true, Ordering::Relaxed);
        let mut peer = meet(&a, &b);
        peer.addr = w.addr;
        a.send(vec![f], &peer);
        let i = wait("the question", || b.view().incoming.pop());
        b.answer(i.id, Answer::Accept(b.config().inbox()), false);
        wait("bytes", || b.view().transfers.last().filter(|t| t.done.load(Ordering::Relaxed) > 100_000).cloned());
        let s = if receiver_stops { &b } else { &a };
        s.cancel(s.view().transfers.last().unwrap().id);
        wait_state(&a, State::Cancelled);
        wait_state(&b, State::Cancelled);
        no_leftovers(&b.config().inbox());
        assert_eq!(std::fs::read_dir(b.config().inbox()).unwrap().count(), 0);
    }
}

#[test]
fn pairing_makes_both_trust_and_skips_the_question() {
    let t = Temp::new();
    let (a, b) = (device(&t.0, "a"), device(&t.0, "b"));
    let peer = meet(&a, &b);
    // The other device's window is closed: no code out of nowhere.
    a.pair(&peer);
    let n = wait("the refusal", || a.take_notice());
    assert!(n.1, "{n:?}");
    b.set_looking(true);
    // One side says no: nobody trusts anybody.
    for (yes_a, yes_b) in [(true, false), (false, true), (true, true)] {
        a.pair(&peer);
        let ca = wait("code on a", || a.view().pairing.and_then(|p| p.code));
        let cb = wait("code on b", || b.view().pairing.and_then(|p| p.code));
        assert_eq!(ca, cb);
        assert_eq!(ca.len(), 6);
        a.answer_pairing(yes_a);
        b.answer_pairing(yes_b);
        wait("the end on a", || a.take_notice());
        wait("the end on b", || b.take_notice());
        wait("both closed", || (a.view().pairing.is_none() && b.view().pairing.is_none()).then_some(()));
        let both = yes_a && yes_b;
        assert_eq!(a.config().trusts(&b.inner.me.fingerprint), both);
        assert_eq!(b.config().trusts(&a.inner.me.fingerprint), both);
    }
    let f = t.0.join("x.txt");
    std::fs::write(&f, "hi").unwrap();
    a.send(vec![f], &peer);
    wait_state(&a, State::Done);
    assert_eq!(std::fs::read(b.config().inbox().join("x.txt")).unwrap(), b"hi");
    // Kept for the next start.
    let again = Share::with(t.0.join("b"), Net { port: 0, local_only: true }, Box::new(|| {})).unwrap();
    assert!(again.config().trusts(&a.inner.me.fingerprint));
    assert_eq!(again.inner.me.fingerprint, b.inner.me.fingerprint);
}

#[test]
fn another_device_at_the_address_gets_nothing() {
    let t = Temp::new();
    let (a, b, c) = (device(&t.0, "a"), device(&t.0, "b"), device(&t.0, "c"));
    let mut peer = meet(&a, &b);
    peer.addr = addr(&c);
    let f = t.0.join("secret.txt");
    std::fs::write(&f, "secret").unwrap();
    a.send(vec![f], &peer);
    wait_failed(&a);
    assert!(c.view().incoming.is_empty());
}

/// A sender written from the protocol text alone, as LocalSend does it:
/// chunked bodies, no CircleBack fields.
#[test]
fn a_localsend_sender() {
    let t = Temp::new();
    let b = device(&t.0, "b");
    let me = Identity::load_or_create(&t.0.join("phone.pem")).unwrap();
    let mut c = net::Conn::connect(addr(&b), &me, None, Duration::from_secs(5)).unwrap();
    let file = |id: &str, name: &str, size: u64| serde_json::json!({"id": id, "fileName": name, "size": size, "fileType": "image/jpeg", "metadata": {"modified": "2021-01-01T12:34:56Z"}});
    let offer = serde_json::json!({
        "info": {"alias": "Pixel", "version": "2.1", "deviceModel": "Google", "deviceType": "mobile", "fingerprint": me.fingerprint, "port": 1, "protocol": "https", "download": false},
        "files": {"1": file("1", "a.jpg", 5), "2": file("2", "a.jpg", 3)}
    });
    // A made-up fingerprint is refused.
    let mut fake = offer.clone();
    fake["info"]["fingerprint"] = "AA".into();
    assert_eq!(c.post_json("/api/localsend/v2/prepare-upload", &fake).unwrap().0, 403);
    // So is a name that leaves the folder.
    let mut evil = offer.clone();
    evil["files"]["1"]["fileName"] = "../../evil".into();
    assert_eq!(c.post_json("/api/localsend/v2/prepare-upload", &evil).unwrap().0, 400);

    let answer = std::thread::scope(|s| {
        let h = s.spawn(|| c.post_json("/api/localsend/v2/prepare-upload", &offer).unwrap());
        let i = wait("the question", || b.view().incoming.pop());
        assert_eq!((i.from.as_str(), i.files), ("Pixel", 2));
        b.answer(i.id, Answer::Accept(b.config().inbox()), true);
        h.join().unwrap()
    });
    assert_eq!(answer.0, 200);
    let v: serde_json::Value = serde_json::from_slice(&answer.1).unwrap();
    assert!(v.get("circleback").is_none());
    assert!(b.config().trusts(&me.fingerprint));
    let q = |id: &str, token: &str| format!("/api/localsend/v2/upload?sessionId={}&fileId={id}&token={token}", v["sessionId"].as_str().unwrap());
    assert_eq!(c.post_json(&q("1", "wrong"), &1).unwrap().0, 403);
    let mut c = net::Conn::connect(addr(&b), &me, None, Duration::from_secs(5)).unwrap();
    for (id, chunks) in [("1", vec!["he", "llo"]), ("2", vec!["you"])] {
        let body: String = chunks.iter().map(|c| format!("{:x}\r\n{c}\r\n", c.len())).collect::<String>() + "0\r\n\r\n";
        let head = format!("POST {} HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n", q(id, v["files"][id].as_str().unwrap()));
        c.raw((head + &body).as_bytes()).unwrap();
        assert_eq!(c.response().unwrap().0, 200);
    }
    wait_state(&b, State::Done);
    let inbox = b.config().inbox();
    assert_eq!(std::fs::read(inbox.join("a.jpg")).unwrap(), b"hello");
    assert_eq!(std::fs::read(inbox.join("a (2).jpg")).unwrap(), b"you");
}

#[test]
fn wrong_sizes_are_refused() {
    let t = Temp::new();
    let b = device(&t.0, "b");
    let me = Identity::load_or_create(&t.0.join("phone.pem")).unwrap();
    b.inner.trust(&me.fingerprint, "phone");
    for body in ["too long", "no"] {
        let mut c = net::Conn::connect(addr(&b), &me, None, Duration::from_secs(5)).unwrap();
        let offer = serde_json::json!({
            "info": {"alias": "P", "version": "2.1", "fingerprint": me.fingerprint, "port": 1, "protocol": "https"},
            "files": {"1": {"id": "1", "fileName": "a", "size": 4, "fileType": "x/y"}}
        });
        let (code, v) = c.post_json("/api/localsend/v2/prepare-upload", &offer).unwrap();
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_slice(&v).unwrap();
        let q = format!("/api/localsend/v2/upload?sessionId={}&fileId=1&token={}", v["sessionId"].as_str().unwrap(), v["files"]["1"].as_str().unwrap());
        let r = c.post(&q, "", "x/y", body.len() as u64, &mut |w| w.write_all(body.as_bytes())).and_then(|_| c.response());
        assert!(r.map_or(true, |(c, _)| c >= 400));
    }
    assert!(!b.config().inbox().join("a").exists());
}

#[test]
fn names() {
    assert_eq!(clean_path("a/./b//c.txt").unwrap(), ["a", "b", "c.txt"]);
    assert_eq!(clean_path("/etc/passwd").unwrap(), ["etc", "passwd"]);
    for bad in ["../x", "a/../../x", "..", "", "/", "."] {
        assert!(clean_path(bad).is_none(), "{bad}");
    }
    assert_eq!(clean_path("a\nb").unwrap(), ["a_b"]);
    // Decomposed letters from a Mac or iPhone.
    assert_eq!(clean_path("u\u{308}.txt").unwrap(), ["ü.txt"]);
    let long = clean_path(&format!("{}.jpeg", "é".repeat(300))).unwrap().remove(0);
    assert!(long.len() <= 240 && long.ends_with(".jpeg"));
    if cfg!(windows) {
        assert_eq!(clean_path("a\\..\\b"), None);
        assert_eq!(clean_path("con.txt").unwrap(), ["_con.txt"]);
        assert_eq!(clean_path("a:b. ").unwrap(), ["a_b"]);
    }
    assert_eq!(clean_label("Tom\u{202e}\n's PC", 40), "Tom's PC");
    assert_eq!(clean_label(" \u{200b}", 40), "Unnamed device");

    let f = |n: &str| FileInfo { file_name: n.to_owned(), ..Default::default() };
    let files: HashMap<String, FileInfo> = [("1", f("A.txt")), ("2", f("a.txt")), ("3", f("d")), ("4", f("d/x"))]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    let (p, _) = plan(&files, &[]).unwrap();
    assert_eq!(p["1"], Path::new("A.txt"));
    assert_eq!(p["2"], Path::new("a (2).txt"));
    assert_eq!(p["3"], Path::new("d (2)"));
    assert_eq!(p["4"], Path::new("d/x"));
}

#[test]
fn codes() {
    let c = pair_code("A", "B", "1", "2");
    assert_eq!(c.len(), 6);
    assert_ne!(c, pair_code("A", "C", "1", "2"));
    assert_ne!(c, pair_code("A", "B", "1", "3"));
}

#[test]
fn the_same_files_twice_at_once() {
    let t = Temp::new();
    let (a, b) = (device(&t.0, "a"), device(&t.0, "b"));
    b.inner.trust(&a.inner.me.fingerprint, "a");
    let f = t.0.join("x.bin");
    std::fs::write(&f, data(5_000_000, 6)).unwrap();
    let w = wire(addr(&b));
    w.slow.store(true, Ordering::Relaxed);
    let mut peer = meet(&a, &b);
    peer.addr = w.addr;
    a.send(vec![f.clone()], &peer);
    wait("bytes", || b.view().transfers.last().filter(|t| t.done.load(Ordering::Relaxed) > 0).cloned());
    a.send(vec![f], &peer);
    assert!(wait_failed(&a).contains("busy"));
    w.slow.store(false, Ordering::Relaxed);
    wait("the first", || (a.view().transfers[0].state() == State::Done).then_some(()));
    assert_eq!(std::fs::read_dir(b.config().inbox()).unwrap().count(), 1);
}
