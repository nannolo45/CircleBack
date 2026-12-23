//! Finding devices: a multicast hello that others answer by registering with
//! us, plus asking addresses one by one where multicast doesn't get through.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::net::Conn;
use super::proto::Info;
use super::{GROUP, Inner, PORT, lock};

/// A lost datagram is common, so the hello is repeated.
const HELLOS: [u64; 3] = [100, 500, 2000];
/// Interfaces are checked, and the hello repeated, this often.
const EVERY: Duration = Duration::from_secs(20);

fn addresses() -> Vec<Ipv4Addr> {
    let mut v: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.ip() {
            IpAddr::V4(a) => Some(a),
            IpAddr::V6(_) => None,
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

fn bind(on: Ipv4Addr) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    // LocalSend, or a second CircleBack, may use the same port.
    s.set_reuse_address(true)?;
    #[cfg(unix)]
    let _ = s.set_reuse_port(true);
    s.bind(&SocketAddr::from(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT)).into())?;
    s.join_multicast_v4(&GROUP, &on)?;
    s.set_multicast_if_v4(&on)?;
    s.set_multicast_loop_v4(true)?;
    s.set_multicast_ttl_v4(1)?;
    let s: UdpSocket = s.into();
    s.set_read_timeout(Some(Duration::from_secs(1)))?;
    Ok(s)
}

pub(super) fn start(inner: &Arc<Inner>, stop: Arc<AtomicBool>) {
    if inner.net.local_only {
        return;
    }
    // Interfaces come and go (Wi-Fi, a dock): checked before every hello.
    let me = inner.clone();
    std::thread::spawn(move || {
        let mut socks: HashMap<Ipv4Addr, Arc<UdpSocket>> = HashMap::new();
        let mut first = true;
        while !stop.load(Ordering::Relaxed) {
            let now = addresses();
            socks.retain(|a, _| now.contains(a));
            for a in now {
                if !socks.contains_key(&a)
                    && let Ok(s) = bind(a)
                {
                    let s = Arc::new(s);
                    socks.insert(a, s.clone());
                    listen(&me, s, stop.clone());
                }
            }
            // Unasked, only when the list of devices is on screen; others
            // find us with their own hello, which `listen` answers.
            if std::mem::take(&mut first) || me.looking.load(Ordering::Relaxed) {
                hello(&me, socks.values().map(|s| s.as_ref()));
            }
            let t = Instant::now();
            while t.elapsed() < EVERY && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    });
}

fn hello<'a>(inner: &Inner, socks: impl Iterator<Item = &'a UdpSocket>) {
    let msg = serde_json::to_vec(&Info { announce: Some(true), ..inner.info() }).unwrap_or_default();
    for s in socks {
        let _ = s.send_to(&msg, (GROUP, PORT));
    }
}

fn listen(inner: &Arc<Inner>, sock: Arc<UdpSocket>, stop: Arc<AtomicBool>) {
    let (inner, weak) = (inner.clone(), Arc::downgrade(&sock));
    drop(sock);
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        let mut last: HashMap<String, Instant> = HashMap::new();
        // Ends when the interface goes away (its socket is dropped).
        while !stop.load(Ordering::Relaxed) {
            let Some(sock) = weak.upgrade() else { return };
            let Ok((n, from)) = sock.recv_from(&mut buf) else {
                // Usually the timeout; an error that repeats must not spin.
                std::thread::sleep(Duration::from_millis(20));
                continue;
            };
            let Ok(info) = serde_json::from_slice::<Info>(&buf[..n]) else { continue };
            if info.fingerprint.eq_ignore_ascii_case(&inner.me.fingerprint)
                || info.announce == Some(false)
                || info.protocol != "https"
                || info.port == 0
            {
                continue;
            }
            // One answer for a burst of hellos, and a limit on how many
            // devices can keep us busy.
            last.retain(|_, t| t.elapsed() < Duration::from_secs(3));
            if last.len() >= 50 || last.contains_key(&info.fingerprint) {
                continue;
            }
            last.insert(info.fingerprint.clone(), Instant::now());
            let me = inner.clone();
            std::thread::spawn(move || {
                let _ = register(&me, SocketAddr::new(from.ip(), info.port), Some(info.fingerprint), Duration::from_secs(3));
            });
        }
    });
}

/// Introduces us to the device at `addr` and notes its answer.
pub(super) fn register(inner: &Inner, addr: SocketAddr, expected: Option<String>, timeout: Duration) -> Result<(), String> {
    let mut c = Conn::connect(addr, &inner.me, expected, timeout).map_err(|e| e.to_string())?;
    let (code, body) = c.post_json("/api/localsend/v2/register", &inner.info()).map_err(|e| e.to_string())?;
    if code != 200 {
        return Err(trf!("it answered with error {code}"));
    }
    let info: Info = serde_json::from_slice(&body).map_err(|_| tr!("it isn't a LocalSend or CircleBack device").to_owned())?;
    let fp = c.peer.clone().ok_or(tr!("it didn't identify itself"))?;
    inner.met(&info, &fp, addr);
    Ok(())
}

pub(super) fn search(inner: &Arc<Inner>, thorough: bool) {
    if inner.net.local_only || std::mem::replace(&mut lock(&inner.shared).searching, true) {
        return;
    }
    let inner = inner.clone();
    std::thread::spawn(move || {
        let own = addresses();
        let socks: Vec<UdpSocket> = own.iter().filter_map(|a| bind(*a).ok()).collect();
        for d in HELLOS {
            std::thread::sleep(Duration::from_millis(d));
            hello(&inner, socks.iter());
        }
        drop(socks);
        if thorough {
            // The 254 neighbors of each private address, 32 at a time.
            let mut all: Vec<SocketAddr> = own
                .iter()
                .filter(|a| a.is_private())
                .take(4)
                .flat_map(|a| {
                    let o = a.octets();
                    (1..255u8).map(move |k| Ipv4Addr::new(o[0], o[1], o[2], k))
                })
                .filter(|a| !own.contains(a))
                .map(|a| SocketAddr::from((a, PORT)))
                .collect();
            all.sort();
            all.dedup();
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..32 {
                    s.spawn(|| {
                        while let Some(a) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                            let _ = register(&inner, *a, None, Duration::from_millis(600));
                        }
                    });
                }
            });
        }
        lock(&inner.shared).searching = false;
        (inner.wake)();
    });
}

pub(super) fn find(inner: &Arc<Inner>, address: String) {
    let addr = address
        .parse::<SocketAddr>()
        .ok()
        .or_else(|| address.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, PORT)));
    let Some(addr) = addr else {
        inner.notice(tr!("Type an address such as 192.168.1.20").to_owned(), true);
        return;
    };
    let inner = inner.clone();
    std::thread::spawn(move || match register(&inner, addr, None, Duration::from_secs(4)) {
        Ok(()) => inner.notice(trf!("Found the device at {address}"), false),
        Err(e) => inner.notice(trf!("No device at {address}: {e}"), true),
    });
}
