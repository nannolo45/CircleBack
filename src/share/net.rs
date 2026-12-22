//! TLS connections and the small part of HTTP/1.1 that the transfer needs,
//! on plain threads and blocking sockets.
//!
//! Every device has a self-signed certificate; its SHA-256 is the device's
//! fingerprint. Both sides present theirs, so each knows for certain which
//! fingerprint it talks to. Whether that fingerprint is welcome is decided
//! elsewhere (trusted devices, or asking the user).

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use sha2::{Digest, Sha256};

/// Longest request or response head accepted.
const MAX_HEAD: usize = 64 * 1024;
/// How long a silent connection is kept.
pub const IDLE: Duration = Duration::from_secs(60);

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Random bytes from the operating system, as hex.
pub fn random_hex(bytes: usize) -> String {
    use ring::rand::SecureRandom;
    let mut b = vec![0u8; bytes];
    // Fails only when the system has no random source at all; tokens made
    // from anything else would be guessable.
    ring::rand::SystemRandom::new().fill(&mut b).expect("system random source");
    hex(&b)
}

fn fingerprint(cert: &CertificateDer<'_>) -> String {
    hex(&Sha256::digest(cert.as_ref())).to_uppercase()
}

/// This device's certificate and key, made on first use and then kept.
pub struct Identity {
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
    pub fingerprint: String,
    provider: Arc<CryptoProvider>,
}

impl Identity {
    pub fn load_or_create(file: &Path) -> Result<Self, String> {
        if let Ok(pem) = std::fs::read(file)
            && let Some(id) = Self::from_pem(&pem)
        {
            return Ok(id);
        }
        let key = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
        let mut params = rcgen::CertificateParams::default();
        params.distinguished_name = rcgen::DistinguishedName::new();
        params.distinguished_name.push(rcgen::DnType::CommonName, "LocalSend User");
        let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
        let pem = format!("{}{}", cert.pem(), key.serialize_pem());
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        write_private(file, pem.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
        Self::from_pem(pem.as_bytes()).ok_or_else(|| "the new certificate can't be read".to_owned())
    }

    fn from_pem(pem: &[u8]) -> Option<Self> {
        let cert = CertificateDer::from_pem_slice(pem).ok()?;
        let key = PrivateKeyDer::from_pem_slice(pem).ok()?;
        let fingerprint = fingerprint(&cert);
        Some(Self {
            cert,
            key,
            fingerprint,
            // As LocalSend does. The suggested replacement needs CMake and an
            // assembler to build for Windows.
            #[allow(deprecated)]
            provider: Arc::new(rustls::crypto::ring::default_provider()),
        })
    }

    pub fn server_config(&self) -> Result<Arc<rustls::ServerConfig>, String> {
        let v = Arc::new(Peers { provider: self.provider.clone(), expected: None });
        let c = rustls::ServerConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_client_cert_verifier(v)
            .with_single_cert(vec![self.cert.clone()], self.key.clone_key())
            .map_err(|e| e.to_string())?;
        Ok(Arc::new(c))
    }

    fn client_config(&self, expected: Option<String>) -> Result<Arc<rustls::ClientConfig>, String> {
        let v = Arc::new(Peers { provider: self.provider.clone(), expected });
        let c = rustls::ClientConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(v)
            .with_client_auth_cert(vec![self.cert.clone()], self.key.clone_key())
            .map_err(|e| e.to_string())?;
        Ok(Arc::new(c))
    }
}

/// Writes a file only this user can read.
pub fn write_private(file: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = file.with_extension("new");
    let _ = std::fs::remove_file(&tmp);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, file)
}

/// Accepts any certificate whose owner proves to hold its key (the handshake
/// signature is checked), or only the one with the expected fingerprint.
#[derive(Debug)]
struct Peers {
    provider: Arc<CryptoProvider>,
    expected: Option<String>,
}

impl Peers {
    fn schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
    fn tls12(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }
    fn tls13(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }
}

impl ServerCertVerifier for Peers {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match &self.expected {
            Some(e) if !e.eq_ignore_ascii_case(&fingerprint(cert)) => Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            )),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls12(m, c, d)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls13(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

impl ClientCertVerifier for Peers {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    /// A sender without a certificate stays anonymous: it is always asked
    /// about and can't be trusted.
    fn client_auth_mandatory(&self) -> bool {
        false
    }
    fn verify_client_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls12(m, c, d)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls13(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

trait Io: Read + Write + Send {
    /// The socket that is read and written.
    fn socket(&self) -> &TcpStream;
}

impl Io for rustls::StreamOwned<rustls::ServerConnection, TcpStream> {
    fn socket(&self) -> &TcpStream {
        &self.sock
    }
}

impl Io for rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
    fn socket(&self) -> &TcpStream {
        &self.sock
    }
}

/// An encrypted connection with a read buffer.
pub struct Conn {
    io: Box<dyn Io>,
    /// A second handle, to hang up from elsewhere. Timeouts set on it don't
    /// reach reads on Windows: use [`Self::read_timeout`].
    pub tcp: TcpStream,
    /// The other side's proven fingerprint.
    pub peer: Option<String>,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
}

fn bad(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m)
}

impl Conn {
    fn new(io: Box<dyn Io>, tcp: TcpStream, peer: Option<String>) -> Self {
        Self { io, tcp, peer, buf: vec![0; 64 * 1024], pos: 0, len: 0 }
    }

    pub fn accept(mut tcp: TcpStream, config: Arc<rustls::ServerConfig>) -> io::Result<Self> {
        prepare(&tcp)?;
        let mut c = rustls::ServerConnection::new(config).map_err(io::Error::other)?;
        while c.is_handshaking() {
            c.complete_io(&mut tcp)?;
        }
        let peer = c.peer_certificates().and_then(|v| v.first()).map(fingerprint);
        let other = tcp.try_clone()?;
        Ok(Self::new(Box::new(rustls::StreamOwned::new(c, tcp)), other, peer))
    }

    pub fn connect(addr: SocketAddr, me: &Identity, expected: Option<String>, timeout: Duration) -> io::Result<Self> {
        let mut tcp = TcpStream::connect_timeout(&addr, timeout)?;
        prepare(&tcp)?;
        tcp.set_read_timeout(Some(timeout.max(Duration::from_secs(5))))?;
        let config = me.client_config(expected).map_err(io::Error::other)?;
        let mut c = rustls::ClientConnection::new(config, ServerName::IpAddress(addr.ip().into())).map_err(io::Error::other)?;
        while c.is_handshaking() {
            c.complete_io(&mut tcp)?;
        }
        tcp.set_read_timeout(Some(IDLE))?;
        let peer = c.peer_certificates().and_then(|v| v.first()).map(fingerprint);
        let other = tcp.try_clone()?;
        Ok(Self::new(Box::new(rustls::StreamOwned::new(c, tcp)), other, peer))
    }

    fn fill(&mut self) -> io::Result<usize> {
        if self.pos == self.len {
            self.pos = 0;
            self.len = 0;
        }
        if self.len == self.buf.len() {
            // Only while reading a head: make room by moving or growing.
            if self.pos > 0 {
                self.buf.copy_within(self.pos..self.len, 0);
                self.len -= self.pos;
                self.pos = 0;
            } else if self.buf.len() < 2 * MAX_HEAD {
                self.buf.resize(2 * MAX_HEAD, 0);
            } else {
                return Err(bad("head too long"));
            }
        }
        let n = self.io.read(&mut self.buf[self.len..])?;
        self.len += n;
        Ok(n)
    }

    /// How long one read may wait. On Windows this belongs to the handle, not
    /// to the connection, so it has to be set on the one that reads.
    pub fn read_timeout(&self, d: Duration) {
        let _ = self.io.socket().set_read_timeout(Some(d));
    }

    pub fn write_timeout(&self, d: Duration) {
        let _ = self.io.socket().set_write_timeout(Some(d));
    }

    /// Whether the other side is still there, checked while it waits for our
    /// answer (it sends nothing then, so only a hang-up can arrive).
    pub fn still_there(&mut self) -> bool {
        self.read_timeout(Duration::from_millis(100));
        let r = self.fill();
        self.read_timeout(IDLE);
        match r {
            Ok(0) => false,
            Ok(_) => true,
            Err(e) => matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted),
        }
    }

    /// The next message head, without the empty line. None: closed cleanly.
    fn head(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut from = 0;
        loop {
            let have = &self.buf[self.pos..self.len];
            if let Some(k) = have[from..].windows(4).position(|w| w == b"\r\n\r\n") {
                let end = from + k + 4;
                let h = have[..end].to_vec();
                self.pos += end;
                return Ok(Some(h));
            }
            if have.len() > MAX_HEAD {
                return Err(bad("head too long"));
            }
            from = have.len().saturating_sub(3);
            let empty = have.is_empty();
            if self.fill()? == 0 {
                return if empty { Ok(None) } else { Err(io::ErrorKind::UnexpectedEof.into()) };
            }
        }
    }

    fn line(&mut self) -> io::Result<String> {
        let mut out = Vec::new();
        loop {
            if self.pos == self.len && self.fill()? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let b = self.buf[self.pos];
            self.pos += 1;
            if b == b'\n' {
                break;
            }
            out.push(b);
            if out.len() > 4096 {
                return Err(bad("line too long"));
            }
        }
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    pub fn request(&mut self) -> io::Result<Option<Request>> {
        let Some(h) = self.head()? else { return Ok(None) };
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut r = httparse::Request::new(&mut headers);
        r.parse(&h).map_err(|_| bad("not HTTP"))?;
        let target = r.path.unwrap_or("/");
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let body = Body::of(r.headers, false)?;
        let get = |n: &str| header(r.headers, n);
        if get("expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
            self.io.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
            self.io.flush()?;
        }
        Ok(Some(Request {
            method: r.method.unwrap_or("").to_owned(),
            path: path.to_owned(),
            query: query
                .split('&')
                .filter_map(|p| p.split_once('='))
                .map(|(k, v)| (unescape(k), unescape(v)))
                .collect(),
            prefix: get("x-circleback-prefix"),
            close: get("connection").is_some_and(|v| v.eq_ignore_ascii_case("close")) || r.version == Some(0),
            body,
        }))
    }

    pub fn respond(&mut self, status: u16, json: &[u8], close: bool) -> io::Result<()> {
        let head = format!(
            "HTTP/1.1 {status} {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n{}\r\n",
            reason(status),
            json.len(),
            if close { "Connection: close\r\n" } else { "" }
        );
        let mut out = head.into_bytes();
        out.extend_from_slice(json);
        self.io.write_all(&out)?;
        self.io.flush()
    }

    /// Sends a POST whose body is `len` bytes from `body`.
    pub fn post(&mut self, target: &str, extra: &str, kind: &str, len: u64, body: &mut dyn FnMut(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
        let host = self.tcp.peer_addr()?;
        let head = format!("POST {target} HTTP/1.1\r\nHost: {host}\r\nContent-Type: {kind}\r\nContent-Length: {len}\r\n{extra}\r\n");
        self.io.write_all(head.as_bytes())?;
        body(&mut self.io)?;
        self.io.flush()
    }

    #[cfg(test)]
    pub fn raw(&mut self, b: &[u8]) -> io::Result<()> {
        self.io.write_all(b)?;
        self.io.flush()
    }

    /// The answer to our request: status and (short) body.
    pub fn response(&mut self) -> io::Result<(u16, Vec<u8>)> {
        loop {
            let h = self.head()?.ok_or(io::ErrorKind::UnexpectedEof)?;
            let mut headers = [httparse::EMPTY_HEADER; 64];
            let mut r = httparse::Response::new(&mut headers);
            r.parse(&h).map_err(|_| bad("not HTTP"))?;
            let code = r.code.unwrap_or(0);
            if (100..200).contains(&code) {
                continue;
            }
            let mut body = if code == 204 || code == 304 { Body::Len(0) } else { Body::of(r.headers, true)? };
            let v = self.read_all(&mut body, 32 << 20)?;
            return Ok((code, v));
        }
    }

    pub fn post_json(&mut self, target: &str, value: &impl serde::Serialize) -> io::Result<(u16, Vec<u8>)> {
        let v = serde_json::to_vec(value).map_err(io::Error::other)?;
        self.post(target, "", "application/json", v.len() as u64, &mut |w| w.write_all(&v))?;
        self.response()
    }

    /// Some bytes of the body; 0 at its end.
    pub fn read_body(&mut self, body: &mut Body, out: &mut [u8]) -> io::Result<usize> {
        let want = match body {
            Body::Len(0) => return Ok(0),
            Body::Len(n) => *n,
            Body::Close => u64::MAX,
            Body::Chunked { left: 0, .. } => {
                let Body::Chunked { first, .. } = body else { return Ok(0) };
                if !std::mem::replace(first, false) {
                    self.line()?;
                }
                let l = self.line()?;
                let n = u64::from_str_radix(l.split(';').next().unwrap_or("").trim(), 16).map_err(|_| bad("bad chunk"))?;
                if n == 0 {
                    // Trailers, up to the empty line.
                    while !self.line()?.is_empty() {}
                    *body = Body::Len(0);
                    return Ok(0);
                }
                *body = Body::Chunked { left: n, first: false };
                n
            }
            Body::Chunked { left, .. } => *left,
        };
        let cap = (out.len() as u64).min(want) as usize;
        let n = if self.pos < self.len {
            let n = cap.min(self.len - self.pos);
            out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
            self.pos += n;
            n
        } else {
            self.io.read(&mut out[..cap])?
        };
        if n == 0 && cap > 0 {
            if matches!(body, Body::Close) {
                *body = Body::Len(0);
                return Ok(0);
            }
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        match body {
            Body::Len(l) => *l -= n as u64,
            Body::Chunked { left, .. } => *left -= n as u64,
            Body::Close => {}
        }
        Ok(n)
    }

    pub fn read_all(&mut self, body: &mut Body, max: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut b = [0u8; 16 * 1024];
        loop {
            let n = self.read_body(body, &mut b)?;
            if n == 0 {
                return Ok(out);
            }
            if out.len() + n > max {
                return Err(bad("body too long"));
            }
            out.extend_from_slice(&b[..n]);
        }
    }
}

fn prepare(tcp: &TcpStream) -> io::Result<()> {
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(IDLE))?;
    tcp.set_write_timeout(Some(IDLE))
}

pub struct Request {
    pub method: String,
    pub path: String,
    query: Vec<(String, String)>,
    /// SHA-256 of the part of a file sent earlier (resuming).
    pub prefix: Option<String>,
    pub close: bool,
    pub body: Body,
}

impl Request {
    pub fn arg(&self, name: &str) -> Option<&str> {
        self.query.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// How much of a message body is still to come.
pub enum Body {
    Len(u64),
    Chunked { left: u64, first: bool },
    /// Until the connection closes (responses only).
    Close,
}

impl Body {
    fn of(headers: &[httparse::Header<'_>], response: bool) -> io::Result<Self> {
        if header(headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
            return Ok(Body::Chunked { left: 0, first: true });
        }
        match header(headers, "content-length") {
            Some(v) => v.trim().parse().map(Body::Len).map_err(|_| bad("bad length")),
            None if response => Ok(Body::Close),
            None => Ok(Body::Len(0)),
        }
    }

    pub fn finished(&self) -> bool {
        matches!(self, Body::Len(0))
    }
}

fn header(headers: &[httparse::Header<'_>], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case(name))
        .map(|h| String::from_utf8_lossy(h.value).into_owned())
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        422 => "Unprocessable Content",
        _ => "Error",
    }
}

/// Percent-encodes a query value.
pub fn escape(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let code = (b[i] == b'%')
            .then(|| b.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match code {
            Some(c) => {
                out.push(c);
                i += 3;
            }
            None => {
                out.push(if b[i] == b'+' { b' ' } else { b[i] });
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
