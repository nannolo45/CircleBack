//! Sending files to other devices on the same network, and receiving them.
//!
//! The transfer is LocalSend's protocol (see `proto`), so it works with the
//! LocalSend app on phones and computers as well as between two CircleBacks.
//! Everything is encrypted, and both sides prove their fingerprint (`net`).
//!
//! Between CircleBacks there is more, after RustyFiles' Ferry
//! (github.com/gelenmedya/rustyfiles, MIT): broken transfers go on where
//! they stopped, and two devices can be paired by comparing a six-digit
//! code. Files from a trusted device are taken without asking.
//!
//! Nothing listens until the Nearby window is open or "always receive" is
//! on. The UI calls the methods of [`Share`] and draws [`Share::view`].

mod client;
mod discovery;
mod net;
mod proto;
mod server;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use net::Identity;
use proto::{Info, clean_label};

/// Port and multicast group of LocalSend.
pub const PORT: u16 = 53317;
const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 167);
/// Files of a transfer collect here, inside the destination folder, until
/// they are complete.
const STAGING: &str = ".circleback-incoming";
/// A device not heard from for this long is no longer listed.
const PEER_TTL: Duration = Duration::from_secs(70);
/// How long a question (accept these files? same code?) stays open.
const ANSWER_TIME: Duration = Duration::from_secs(300);

/// What is kept between runs, in the CircleBack settings folder.
#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    /// The name other devices see.
    pub name: String,
    /// Receive whenever CircleBack is open, not only in the Nearby window.
    pub always: bool,
    /// Where files go (None: Downloads).
    pub inbox: Option<PathBuf>,
    /// Ask about files from trusted devices too.
    pub ask_trusted: bool,
    pub trusted: Vec<Trusted>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Trusted {
    pub fingerprint: String,
    pub name: String,
}

impl Default for Config {
    fn default() -> Self {
        Self { name: device_name(), always: false, inbox: None, ask_trusted: false, trusted: Vec::new() }
    }
}

impl Config {
    pub fn inbox(&self) -> PathBuf {
        self.inbox
            .clone()
            .or_else(|| crate::shell::known_folder(crate::shell::Special::Downloads))
            .unwrap_or_else(std::env::temp_dir)
    }
    pub fn trusts(&self, fp: &str) -> bool {
        self.trusted.iter().any(|t| t.fingerprint.eq_ignore_ascii_case(fp))
    }
}

/// This computer's name.
fn device_name() -> String {
    let n = std::env::var("COMPUTERNAME").ok().or_else(|| std::fs::read_to_string("/etc/hostname").ok());
    clean_label(n.as_deref().map(str::trim).filter(|n| !n.is_empty()).unwrap_or("My computer"), 40)
}

/// Another device on the network.
#[derive(Clone, Debug)]
pub struct Peer {
    pub fingerprint: String,
    pub name: String,
    pub model: String,
    pub phone: bool,
    pub circleback: bool,
    pub trusted: bool,
    pub addr: SocketAddr,
    seen: Instant,
}

/// Files offered to us, waiting for an answer.
#[derive(Clone, Debug)]
pub struct Incoming {
    pub id: u64,
    pub from: String,
    /// None for a sender that didn't identify itself: it can't be trusted.
    pub fingerprint: Option<String>,
    pub names: Vec<String>,
    pub files: usize,
    pub bytes: u64,
    /// A text message rather than files.
    pub message: Option<String>,
    pub at: Instant,
    answer: crossbeam_channel::Sender<Answer>,
}

#[derive(Clone, Debug)]
pub enum Answer {
    Accept(PathBuf),
    /// The message was read; no file needs to be sent.
    Read,
    Decline,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Preparing,
    /// The other side is being asked.
    Asking,
    /// The other device wants a PIN; true after a wrong one.
    Pin(bool),
    Running,
    /// The connection broke; trying again by itself.
    Reconnecting,
    /// The sender went away; it can go on from here for a while.
    Interrupted,
    Done,
    Cancelled,
    Failed(String),
}

impl State {
    pub fn over(&self) -> bool {
        matches!(self, State::Done | State::Cancelled | State::Failed(_))
    }
}

/// One transfer, shared between its threads and the UI.
pub struct Transfer {
    pub id: u64,
    pub outgoing: bool,
    pub peer: String,
    pub title: String,
    speed: Mutex<Speed>,
    pub total: AtomicU64,
    pub done: AtomicU64,
    /// Bytes that were there already when it (re)started.
    base: AtomicU64,
    state: Mutex<State>,
    cancel: AtomicBool,
    /// Open connections, closed on cancel so nothing waits for a timeout.
    socks: Mutex<Vec<(u64, TcpStream)>>,
    /// What arrived, at its final place.
    pub results: Mutex<Vec<PathBuf>>,
    /// Said at the end ("2 links were left out").
    note: Mutex<String>,
    pin: Mutex<Option<String>>,
    /// To send the same again.
    again: Option<(Vec<PathBuf>, String)>,
}

struct Speed {
    at: Instant,
    done: u64,
    rate: Option<f64>,
}

impl Speed {
    /// Follows the speed of the last few seconds; the first bytes start it,
    /// so waiting for the sender doesn't count.
    fn update(&mut self, now: Instant, done: u64) -> Option<f64> {
        let dt = now.duration_since(self.at).as_secs_f64();
        if dt >= 0.5 {
            let moved = done.saturating_sub(self.done) as f64 / dt;
            self.rate = match self.rate {
                None => (moved > 0.0).then_some(moved),
                Some(r) => Some(r + (moved - r) * (1.0 - (-dt / 4.0).exp())),
            };
            (self.at, self.done) = (now, done);
        }
        self.rate
    }
}

impl Transfer {
    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }
    pub fn note(&self) -> String {
        lock(&self.note).clone()
    }
    pub fn can_retry(&self) -> bool {
        self.outgoing && matches!(self.state(), State::Failed(_) | State::Cancelled)
    }
    /// Accepted, but nothing has come (or gone) yet.
    pub fn untouched(&self) -> bool {
        self.done.load(Ordering::Relaxed) <= self.base.load(Ordering::Relaxed)
    }

    /// Bytes a second just now, and the seconds left at that speed.
    pub fn pace(&self) -> Option<(f64, f64)> {
        let done = self.done.load(Ordering::Relaxed);
        let rate = lock(&self.speed).update(Instant::now(), done)?;
        let left = self.total.load(Ordering::Relaxed).saturating_sub(done);
        (rate >= 1.0).then(|| (rate, left as f64 / rate))
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    /// Keeps a handle on a connection until the guard is dropped.
    fn hold(self: &Arc<Self>, tcp: &TcpStream) -> std::io::Result<Hold> {
        let id = next_id();
        lock(&self.socks).push((id, tcp.try_clone()?));
        // Cancelled in between: the cancel didn't see this one.
        if self.cancelled() {
            let _ = tcp.shutdown(std::net::Shutdown::Both);
        }
        Ok(Hold { t: self.clone(), id })
    }
    fn hang_up(&self) {
        for (_, s) in lock(&self.socks).iter() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

struct Hold {
    t: Arc<Transfer>,
    id: u64,
}

impl Drop for Hold {
    fn drop(&mut self) {
        lock(&self.t.socks).retain(|(i, _)| *i != self.id);
    }
}

/// A pairing in progress: both screens show the same code.
#[derive(Clone, Debug)]
pub struct Pairing {
    id: u64,
    /// Started on this device.
    pub ours: bool,
    pub name: String,
    fingerprint: String,
    /// None until both sides have exchanged their numbers.
    pub code: Option<String>,
    /// Our user's answer.
    pub mine: Option<bool>,
    at: Instant,
    commit: String,
    nonce: String,
}

#[derive(Default)]
struct Shared {
    peers: HashMap<String, Peer>,
    incoming: Vec<Incoming>,
    transfers: Vec<Arc<Transfer>>,
    pairing: Option<Pairing>,
    notice: Option<(String, bool)>,
    /// Port we listen on while receiving.
    port: Option<u16>,
    problem: Option<String>,
    searching: bool,
}

/// What the UI draws, copied once a frame.
pub struct View {
    pub peers: Vec<Peer>,
    pub incoming: Vec<Incoming>,
    pub transfers: Vec<Arc<Transfer>>,
    pub pairing: Option<Pairing>,
    pub port: Option<u16>,
    pub problem: Option<String>,
    pub searching: bool,
}

/// How the network is used; tests stay on this machine.
#[derive(Clone)]
struct Net {
    port: u16,
    local_only: bool,
}

struct Inner {
    me: Identity,
    dir: PathBuf,
    net: Net,
    config: Mutex<Config>,
    shared: Mutex<Shared>,
    sessions: Mutex<HashMap<String, server::Session>>,
    /// Transfers that may go on without asking again.
    resumable: Mutex<HashMap<String, server::Resumable>>,
    /// Our own transfers by the receiver's session id: its fingerprint and ours.
    sending: Mutex<HashMap<String, (String, Arc<Transfer>)>>,
    /// Set when receiving stops; a new one is made for each start.
    stop: Mutex<Option<Arc<AtomicBool>>>,
    /// The Nearby window is open: keep the device list fresh.
    looking: AtomicBool,
    wake: Box<dyn Fn() + Send + Sync>,
}

/// Never fails: a panic elsewhere must not take the transfers down.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn next_id() -> u64 {
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

impl Inner {
    fn info(&self) -> Info {
        let alias = lock(&self.config).name.clone();
        let port = lock(&self.shared).port;
        Info {
            alias,
            version: proto::VERSION.to_owned(),
            device_model: Some(if cfg!(windows) { "Windows" } else { "Linux" }.to_owned()),
            device_type: Some("desktop".to_owned()),
            fingerprint: self.me.fingerprint.clone(),
            port: port.unwrap_or(PORT),
            protocol: "https".to_owned(),
            download: false,
            announce: None,
            circleback: Some(proto::EXT),
        }
    }

    fn set(&self, t: &Transfer, s: State) {
        *lock(&t.state) = s;
        (self.wake)();
    }

    fn notice(&self, text: String, error: bool) {
        lock(&self.shared).notice = Some((text, error));
        (self.wake)();
    }

    fn save_config(&self) {
        let c = lock(&self.config).clone();
        let ok = std::fs::create_dir_all(&self.dir)
            .and_then(|_| net::write_private(&self.dir.join("nearby.json"), &serde_json::to_vec_pretty(&c).unwrap_or_default()));
        if let Err(e) = ok {
            self.notice(format!("Could not save the Nearby settings: {e}"), true);
        }
    }

    fn trust(&self, fingerprint: &str, name: &str) {
        {
            let mut c = lock(&self.config);
            c.trusted.retain(|t| !t.fingerprint.eq_ignore_ascii_case(fingerprint));
            c.trusted.push(Trusted { fingerprint: fingerprint.to_owned(), name: name.to_owned() });
        }
        self.save_config();
        (self.wake)();
    }

    /// A device answered or registered over a connection that proved its
    /// fingerprint.
    fn met(&self, info: &Info, fingerprint: &str, addr: SocketAddr) {
        if fingerprint.eq_ignore_ascii_case(&self.me.fingerprint) {
            return;
        }
        let peer = Peer {
            fingerprint: fingerprint.to_owned(),
            name: clean_label(&info.alias, 40),
            model: info.device_model.as_deref().map(|m| clean_label(m, 40)).unwrap_or_default(),
            phone: info.device_type.as_deref() == Some("mobile"),
            circleback: info.circleback.is_some(),
            trusted: false,
            addr,
            seen: Instant::now(),
        };
        let mut s = lock(&self.shared);
        if s.peers.len() < 200 || s.peers.contains_key(fingerprint) {
            s.peers.insert(fingerprint.to_owned(), peer);
        }
        drop(s);
        (self.wake)();
    }

    fn add_transfer(&self, t: Transfer) -> Arc<Transfer> {
        let t = Arc::new(t);
        let mut s = lock(&self.shared);
        s.transfers.push(t.clone());
        // Keep a short history.
        while s.transfers.len() > 30 {
            let Some(k) = s.transfers.iter().position(|t| t.state().over()) else { break };
            s.transfers.remove(k);
        }
        drop(s);
        (self.wake)();
        t
    }
}

fn new_transfer(outgoing: bool, peer: String, title: String, total: u64, again: Option<(Vec<PathBuf>, String)>) -> Transfer {
    Transfer {
        id: next_id(),
        outgoing,
        peer,
        title,
        speed: Mutex::new(Speed { at: Instant::now(), done: 0, rate: None }),
        total: AtomicU64::new(total),
        done: AtomicU64::new(0),
        base: AtomicU64::new(0),
        state: Mutex::new(State::Preparing),
        cancel: AtomicBool::new(false),
        socks: Mutex::new(Vec::new()),
        results: Mutex::new(Vec::new()),
        note: Mutex::new(String::new()),
        pin: Mutex::new(None),
        again,
    }
}

/// The six digits both screens show. Each side adds a random number; the one
/// who asks commits to theirs before seeing the other, so someone in between
/// can't search for numbers that make two different codes look the same.
fn pair_code(asker: &str, asked: &str, asker_nonce: &str, asked_nonce: &str) -> String {
    let mut h = Sha256::new();
    for p in ["circleback pairing 1", asker, asked, asker_nonce, asked_nonce] {
        h.update((p.len() as u32).to_be_bytes());
        h.update(p.as_bytes());
    }
    let d = h.finalize();
    let n = d[..8].iter().fold(0u64, |a, b| (a << 8) | u64::from(*b));
    format!("{:06}", n % 1_000_000)
}

/// "photo.jpg", or "photo.jpg and 3 more".
fn title_of(names: &[String]) -> String {
    match names {
        [] => tr!("Nothing").to_owned(),
        [one] => one.clone(),
        [first, rest @ ..] => trf!("{first} and {} more", rest.len()),
    }
}

/// A file name from elsewhere, safe to show.
pub fn label(name: &str) -> String {
    clean_label(name, 200)
}

/// The app's handle.
pub struct Share {
    inner: Arc<Inner>,
}

impl Share {
    /// `dir`: where the identity and settings are kept.
    pub fn new(dir: PathBuf, ctx: &egui::Context) -> Result<Self, String> {
        let ctx = ctx.clone();
        let s = Self::with(dir, Net { port: PORT, local_only: false }, Box::new(move || ctx.request_repaint()))?;
        if s.config().always {
            s.start();
        }
        Ok(s)
    }

    fn with(dir: PathBuf, net: Net, wake: Box<dyn Fn() + Send + Sync>) -> Result<Self, String> {
        let me = Identity::load_or_create(&dir.join("nearby-identity.pem"))?;
        let config = std::fs::read(dir.join("nearby.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Ok(Self {
            inner: Arc::new(Inner {
                me,
                dir,
                net,
                config: Mutex::new(config),
                shared: Mutex::default(),
                sessions: Mutex::default(),
                resumable: Mutex::default(),
                sending: Mutex::default(),
                stop: Mutex::new(None),
                looking: AtomicBool::new(false),
                wake,
            }),
        })
    }

    pub fn config(&self) -> Config {
        lock(&self.inner.config).clone()
    }

    pub fn change(&self, f: impl FnOnce(&mut Config)) {
        {
            let mut c = lock(&self.inner.config);
            f(&mut c);
            c.name = clean_label(&c.name, 40);
        }
        self.inner.save_config();
    }

    pub fn receiving(&self) -> bool {
        lock(&self.inner.stop).is_some()
    }

    /// Become visible: listen for files and announce this device.
    pub fn start(&self) {
        let mut stop = lock(&self.inner.stop);
        if stop.is_some() {
            return;
        }
        let flag = Arc::new(AtomicBool::new(false));
        match server::start(&self.inner, flag.clone()) {
            Ok(port) => {
                {
                    let mut s = lock(&self.inner.shared);
                    s.port = Some(port);
                    s.problem = None;
                }
                discovery::start(&self.inner, flag.clone());
                *stop = Some(flag);
            }
            Err(e) => lock(&self.inner.shared).problem = Some(format!("Can't receive files: {e}")),
        }
    }

    /// Stop listening. This breaks off transfers under way: see [`Self::idle`].
    pub fn stop(&self) {
        let Some(flag) = lock(&self.inner.stop).take() else { return };
        flag.store(true, Ordering::Relaxed);
        let port = {
            let mut s = lock(&self.inner.shared);
            s.peers.clear();
            s.incoming.clear();
            s.port.take()
        };
        // Wakes the listener so it sees the flag.
        if let Some(p) = port {
            let _ = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, p).into(), Duration::from_millis(300));
        }
    }

    /// Nothing under way that closing the listener would break.
    pub fn idle(&self) -> bool {
        let s = lock(&self.inner.shared);
        s.incoming.is_empty() && s.pairing.is_none() && s.transfers.iter().all(|t| t.state().over())
    }

    pub fn active(&self) -> bool {
        lock(&self.inner.shared).transfers.iter().any(|t| !t.state().over())
    }

    pub fn view(&self) -> View {
        let (trusted, now) = (lock(&self.inner.config).trusted.clone(), Instant::now());
        let mut s = lock(&self.inner.shared);
        s.peers.retain(|_, p| now.duration_since(p.seen) < PEER_TTL);
        s.incoming.retain(|i| now.duration_since(i.at) < ANSWER_TIME);
        if s.pairing.as_ref().is_some_and(|p| now.duration_since(p.at) > ANSWER_TIME) {
            s.pairing = None;
        }
        let mut peers: Vec<Peer> = s.peers.values().cloned().collect();
        for p in &mut peers {
            p.trusted = trusted.iter().any(|t| t.fingerprint.eq_ignore_ascii_case(&p.fingerprint));
        }
        peers.sort_by_key(|p| (!p.trusted, p.name.to_lowercase(), p.fingerprint.clone()));
        View {
            peers,
            incoming: s.incoming.clone(),
            transfers: s.transfers.clone(),
            pairing: s.pairing.clone(),
            port: s.port,
            problem: s.problem.clone(),
            searching: s.searching,
        }
    }

    pub fn take_notice(&self) -> Option<(String, bool)> {
        lock(&self.inner.shared).notice.take()
    }

    pub fn set_looking(&self, on: bool) {
        self.inner.looking.store(on, Ordering::Relaxed);
    }

    /// Say hello again; `thorough` also asks every address of the network,
    /// for networks that block multicast.
    pub fn search(&self, thorough: bool) {
        discovery::search(&self.inner, thorough);
    }

    /// Look for a device at an address typed by the user.
    pub fn find(&self, address: &str) {
        discovery::find(&self.inner, address.trim().to_owned());
    }

    pub fn send(&self, paths: Vec<PathBuf>, peer: &Peer) {
        client::send(&self.inner, paths, peer.clone());
    }

    pub fn answer(&self, id: u64, a: Answer, trust: bool) {
        let mut s = lock(&self.inner.shared);
        let Some(k) = s.incoming.iter().position(|i| i.id == id) else { return };
        let i = s.incoming.remove(k);
        drop(s);
        if trust && let Some(fp) = &i.fingerprint {
            self.inner.trust(fp, &i.from);
        }
        let _ = i.answer.send(a);
    }

    pub fn untrust(&self, fingerprint: &str) {
        self.change(|c| c.trusted.retain(|t| !t.fingerprint.eq_ignore_ascii_case(fingerprint)));
    }

    pub fn pair(&self, peer: &Peer) {
        client::pair(&self.inner, peer.clone());
    }

    pub fn answer_pairing(&self, ok: bool) {
        let mut s = lock(&self.inner.shared);
        match &mut s.pairing {
            Some(p) if p.mine.is_none() => p.mine = Some(ok),
            // Tired of waiting for the other side.
            _ if !ok => s.pairing = None,
            _ => {}
        }
    }

    fn transfer(&self, id: u64) -> Option<Arc<Transfer>> {
        lock(&self.inner.shared).transfers.iter().find(|t| t.id == id).cloned()
    }

    pub fn cancel(&self, id: u64) {
        let Some(t) = self.transfer(id) else { return };
        if t.state().over() {
            return;
        }
        t.cancel.store(true, Ordering::Relaxed);
        if t.outgoing {
            // The sending thread notices, and tells the other side.
            t.hang_up();
        } else {
            server::cancel(&self.inner, &t);
        }
    }

    pub fn pin(&self, id: u64, pin: String) {
        if let Some(t) = self.transfer(id) {
            *lock(&t.pin) = Some(pin);
        }
    }

    pub fn retry(&self, id: u64) {
        let Some((paths, fp)) = self.transfer(id).and_then(|t| t.again.clone()) else { return };
        let peer = lock(&self.inner.shared).peers.get(&fp).cloned();
        match peer {
            Some(p) => {
                self.clear(Some(id));
                self.send(paths, &p);
            }
            None => self.inner.notice("That device isn't on the network right now".to_owned(), true),
        }
    }

    /// Drop finished transfers (one, or all) from the list.
    pub fn clear(&self, id: Option<u64>) {
        lock(&self.inner.shared).transfers.retain(|t| !t.state().over() || id.is_some_and(|i| i != t.id));
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A name in `dir` that is free: "name (2).ext" when it is taken.
fn free_name(dir: &Path, name: &str, is_dir: bool) -> PathBuf {
    let mut p = dir.join(name);
    let mut n = 2;
    while p.symlink_metadata().is_ok() {
        p = dir.join(proto::numbered(name, n, is_dir));
        n += 1;
    }
    p
}
