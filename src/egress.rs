// SPDX-License-Identifier: MIT OR Apache-2.0
//! The egress filtering proxy's core (`docs/RUNNER-NETWORK.md`, ROADMAP row 38): an HTTP `CONNECT` proxy that
//! allows named hosts on port 443 and nothing else. It never looks inside the tunnel (no TLS interception),
//! resolves the name itself, refuses a name that resolves to a loopback, private or link-local address (an
//! allowed name must not reach the host's own services), and fails closed: any request it cannot read in full
//! is refused. The decision is a pure function ([`decide`]) so each rule has a test with a known-bad control;
//! [`serve`] only adds sockets.
//!
//! Not yet wired to a launcher, a switch or a firewall rule (rows 39 and 40): this is the proxy process's logic.

use std::fmt;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The only port a tunnel may reach.
pub const ALLOWED_PORT: u16 = 443;
/// A request head longer than this is refused (a `CONNECT` line is far shorter).
pub const MAX_HEAD: usize = 8 * 1024;
/// A ClientHello record longer than this is refused when the SNI check is on.
pub const MAX_HELLO: usize = 16 * 1024;

/// One allowlist entry: an exact host name, or `*.suffix` (any host under `suffix`, not `suffix` itself).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pattern {
    Exact(String),
    Under(String),
}

impl Pattern {
    /// Parse `host` or `*.suffix`. A bare `*`, an IP literal, a port, a path or any other wildcard shape is refused.
    pub fn parse(text: &str) -> Result<Pattern, String> {
        let t = text.trim().to_ascii_lowercase();
        if let Some(rest) = t.strip_prefix("*.") {
            if !valid_name(rest) || !rest.contains('.') {
                return Err(format!("`{text}`: a wildcard needs a full domain under it"));
            }
            return Ok(Pattern::Under(rest.to_string()));
        }
        if !valid_name(&t) {
            return Err(format!("`{text}`: not a host name"));
        }
        Ok(Pattern::Exact(t))
    }

    fn matches(&self, host: &str) -> bool {
        match self {
            Pattern::Exact(h) => h == host,
            Pattern::Under(s) => {
                host.len() > s.len() + 1
                    && host.ends_with(s.as_str())
                    && host.as_bytes()[host.len() - s.len() - 1] == b'.'
            }
        }
    }
}

/// A DNS name: dot-separated labels of letters, digits and hyphens, at least two labels, not all-numeric
/// (so no IPv4 literal), 253 bytes at most.
fn valid_name(h: &str) -> bool {
    if h.is_empty() || h.len() > 253 || !h.contains('.') {
        return false;
    }
    let mut all_numeric = true;
    for label in h.split('.') {
        if label.is_empty() || label.len() > 63 || label.starts_with('-') || label.ends_with('-') {
            return false;
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
        if !label.bytes().all(|b| b.is_ascii_digit()) {
            all_numeric = false;
        }
    }
    !all_numeric
}

/// Why a request was refused. `as_str` is the word the deny log carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Not a request we could read in full, or not `CONNECT host:port HTTP/1.x`.
    BadRequest,
    /// Any method but `CONNECT`.
    BadMethod,
    /// Any port but 443.
    BadPort,
    /// The host is not on the group's list (an IP literal is never on it).
    NotListed,
    /// The name resolved only to loopback, private or link-local addresses.
    BadAddress,
    /// The name did not resolve, or nothing answered.
    Unreachable,
    /// Too many tunnels open.
    Busy,
    /// The TLS ClientHello names a different host than the `CONNECT` (or none): domain fronting through an allowed name.
    SniMismatch,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::BadRequest => "bad-request",
            Reason::BadMethod => "bad-method",
            Reason::BadPort => "bad-port",
            Reason::NotListed => "not-listed",
            Reason::BadAddress => "bad-address",
            Reason::Unreachable => "unreachable",
            Reason::Busy => "busy",
            Reason::SniMismatch => "sni-mismatch",
        }
    }
}

/// A group's policy: the names it may reach.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    patterns: Vec<Pattern>,
    /// Tests only: accept loopback and private resolved addresses (a local upstream stands in for the internet).
    pub allow_private_addresses: bool,
}

impl Policy {
    pub fn new(patterns: Vec<Pattern>) -> Policy {
        Policy {
            patterns,
            allow_private_addresses: false,
        }
    }

    /// Parse a list of `host` / `*.suffix` entries.
    pub fn parse_list<S: AsRef<str>>(entries: &[S]) -> Result<Policy, String> {
        let mut v = Vec::new();
        for e in entries {
            v.push(Pattern::parse(e.as_ref())?);
        }
        Ok(Policy::new(v))
    }

    pub fn allows(&self, host: &str) -> bool {
        self.patterns.iter().any(|p| p.matches(host))
    }

    pub fn patterns(&self) -> &[Pattern] {
        &self.patterns
    }
}

/// The outcome of reading one request head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow {
        host: String,
    },
    Deny {
        reason: Reason,
        host: String,
        port: u16,
    },
}

/// Decide on a request head (everything up to the blank line). Only the first line is read.
pub fn decide(policy: &Policy, head: &str) -> Decision {
    let deny = |reason: Reason, host: &str, port: u16| Decision::Deny {
        reason,
        host: sanitize(host),
        port,
    };
    let line = head.split("\r\n").next().unwrap_or("");
    let mut parts = line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return deny(Reason::BadRequest, "", 0);
    };
    if !(version == "HTTP/1.1" || version == "HTTP/1.0") {
        return deny(Reason::BadRequest, "", 0);
    }
    if method != "CONNECT" {
        return deny(Reason::BadMethod, target, 0);
    }
    // The target is `host:port` only: no scheme, no userinfo, no path, no brackets.
    let Some((host, port_text)) = target.rsplit_once(':') else {
        return deny(Reason::BadRequest, target, 0);
    };
    // digits only and no leading zero, so `0443` cannot read as 443 to one parser and differ to another
    if port_text.is_empty()
        || port_text.starts_with('0')
        || !port_text.bytes().all(|b| b.is_ascii_digit())
    {
        return deny(Reason::BadRequest, target, 0);
    }
    let Ok(port) = port_text.parse::<u16>() else {
        return deny(Reason::BadRequest, target, 0);
    };
    if port != ALLOWED_PORT {
        return deny(Reason::BadPort, host, port);
    }
    let host = host.to_ascii_lowercase();
    if !valid_name(&host) || !policy.allows(&host) {
        return deny(Reason::NotListed, &host, port);
    }
    Decision::Allow { host }
}

/// Keep a logged host name to printable, space-free ASCII and 253 bytes, so a hostile request cannot forge a log line.
fn sanitize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_graphic())
        .take(253)
        .collect()
}

/// A resolved address is usable only if it is not the host's own or a private network.
pub fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            !(a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_broadcast()
                || a.is_multicast()
                || a.octets()[0] == 0
                || (a.octets()[0] == 100 && (a.octets()[1] & 0xc0) == 64))
        }
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return public_address(IpAddr::V4(v4));
            }
            let s = a.segments();
            !(a.is_loopback()
                || a.is_unspecified()
                || a.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80)
        }
    }
}

/// One line of the deny log: time, group, host, port, reason, guest address. Never a payload or a header.
pub fn deny_line(
    unix_secs: u64,
    group: &str,
    host: &str,
    port: u16,
    reason: Reason,
    peer: &str,
) -> String {
    format!(
        "{unix_secs} deny group={} host={} port={port} reason={} peer={}",
        sanitize(group),
        sanitize(host),
        reason.as_str(),
        sanitize(peer)
    )
}

/// One line for a closed tunnel: host and bytes each way.
pub fn close_line(
    unix_secs: u64,
    group: &str,
    host: &str,
    up: u64,
    down: u64,
    peer: &str,
) -> String {
    format!(
        "{unix_secs} close group={} host={} up={up} down={down} peer={}",
        sanitize(group),
        sanitize(host),
        sanitize(peer)
    )
}

/// Where log lines go. `Fn` so a test can collect them; the real one appends to a file the runner accounts cannot read.
pub type Log = Arc<dyn Fn(String) + Send + Sync>;

/// How one proxy listener is set up.
#[derive(Clone)]
pub struct Listener {
    pub group: String,
    pub policy: Policy,
    pub log: Log,
    /// Tunnels open at once (further requests are refused `busy`).
    pub max_tunnels: usize,
    /// A connection that sends nothing for this long is dropped.
    pub idle: Duration,
    /// Read the first TLS record and refuse the tunnel unless its SNI is the `CONNECT` host. Off by default: a client using
    /// Encrypted Client Hello sends no usable SNI and would be refused.
    pub check_sni: bool,
}

impl fmt::Debug for Listener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Listener")
            .field("group", &self.group)
            .field("policy", &self.policy)
            .field("max_tunnels", &self.max_tunnels)
            .finish()
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Read until the blank line that ends the head. `None` when it is too long, closes early or times out.
fn read_head(s: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while buf.len() < MAX_HEAD {
        match s.read(&mut byte) {
            Ok(1) => buf.push(byte[0]),
            _ => return None,
        }
        if buf.ends_with(b"\r\n\r\n") {
            return String::from_utf8(buf).ok();
        }
    }
    None
}

/// The server name in a TLS ClientHello record (`record` starts at the record header), or `None` if it is not a ClientHello,
/// is cut short, or carries no `server_name`. Reads only what the protocol defines; never indexes past the buffer.
pub fn parse_sni(record: &[u8]) -> Option<String> {
    struct Cur<'a>(&'a [u8]);
    impl<'a> Cur<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            if self.0.len() < n {
                return None;
            }
            let (a, b) = self.0.split_at(n);
            self.0 = b;
            Some(a)
        }
        fn u8(&mut self) -> Option<usize> {
            self.take(1).map(|b| usize::from(b[0]))
        }
        fn u16(&mut self) -> Option<usize> {
            self.take(2)
                .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
        }
        fn u24(&mut self) -> Option<usize> {
            self.take(3)
                .map(|b| (usize::from(b[0]) << 16) | (usize::from(b[1]) << 8) | usize::from(b[2]))
        }
    }
    let mut c = Cur(record);
    if c.u8()? != 0x16 {
        return None; // not a handshake record
    }
    c.take(2)?; // record version
    let rec_len = c.u16()?;
    let mut h = Cur(c.take(rec_len)?);
    if h.u8()? != 1 {
        return None; // not a ClientHello
    }
    let hs_len = h.u24()?;
    let mut b = Cur(h.take(hs_len)?);
    b.take(2 + 32)?; // client version, random
    let sid = b.u8()?;
    b.take(sid)?;
    let cs = b.u16()?;
    b.take(cs)?;
    let comp = b.u8()?;
    b.take(comp)?;
    let ext_len = b.u16()?;
    let mut e = Cur(b.take(ext_len)?);
    while let (Some(kind), Some(len)) = (e.u16(), e.u16()) {
        let body = e.take(len)?;
        if kind == 0 {
            let mut n = Cur(body);
            let list = n.u16()?;
            let mut l = Cur(n.take(list)?);
            while let (Some(t), Some(nl)) = (l.u8(), l.u16()) {
                let name = l.take(nl)?;
                if t == 0 {
                    return String::from_utf8(name.to_vec())
                        .ok()
                        .map(|s| s.to_ascii_lowercase());
                }
            }
            return None;
        }
    }
    None
}

/// Does the first TLS record name `host`? With the check on, a missing or different name is a mismatch.
pub fn sni_matches(host: &str, record: &[u8]) -> bool {
    parse_sni(record).is_some_and(|n| n == host)
}

/// Read one whole TLS record (header plus body) from the guest, at most `MAX_HELLO` bytes.
fn read_record(s: &mut TcpStream) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 5];
    s.read_exact(&mut buf).ok()?;
    let len = usize::from(u16::from_be_bytes([buf[3], buf[4]]));
    if buf[0] != 0x16 || len == 0 || len > MAX_HELLO {
        return Some(buf); // not a handshake record we can judge: the caller refuses it
    }
    buf.resize(5 + len, 0);
    s.read_exact(&mut buf[5..]).ok()?;
    Some(buf)
}

fn relay(mut from: TcpStream, mut to: TcpStream, counter: Arc<Mutex<u64>>) {
    let mut buf = [0u8; 16 * 1024];
    loop {
        match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
                if let Ok(mut c) = counter.lock() {
                    *c += n as u64;
                }
            }
        }
    }
    let _ = to.shutdown(std::net::Shutdown::Write);
}

fn connect_upstream(host: &str, policy: &Policy) -> Result<TcpStream, Reason> {
    let addrs: Vec<SocketAddr> = (host, ALLOWED_PORT)
        .to_socket_addrs()
        .map_err(|_| Reason::Unreachable)?
        .collect();
    if addrs.is_empty() {
        return Err(Reason::Unreachable);
    }
    let usable: Vec<SocketAddr> = addrs
        .into_iter()
        .filter(|a| policy.allow_private_addresses || public_address(a.ip()))
        .collect();
    if usable.is_empty() {
        return Err(Reason::BadAddress);
    }
    for a in usable {
        if let Ok(s) = TcpStream::connect_timeout(&a, Duration::from_secs(10)) {
            return Ok(s);
        }
    }
    Err(Reason::Unreachable)
}

/// Count one more open tunnel unless `max` are already open; `true` when it was admitted (the caller later subtracts it).
fn admit(open: &AtomicUsize, max: usize) -> bool {
    if open.fetch_add(1, Ordering::SeqCst) >= max {
        open.fetch_sub(1, Ordering::SeqCst);
        return false;
    }
    true
}

/// The guest's first TLS record, when it names `host` (the SNI check); `None` when it is missing, cut short or names another host.
fn first_record_for(guest: &mut TcpStream, host: &str) -> Option<Vec<u8>> {
    read_record(guest).filter(|rec| sni_matches(host, rec))
}

fn handle(mut guest: TcpStream, cfg: &Listener, open: &AtomicUsize) {
    let peer = guest
        .peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let _ = guest.set_read_timeout(Some(cfg.idle));
    let refuse = |guest: &mut TcpStream, reason: Reason, host: &str, port: u16| {
        (cfg.log)(deny_line(now(), &cfg.group, host, port, reason, &peer));
        let _ = guest
            .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    };
    let Some(head) = read_head(&mut guest) else {
        refuse(&mut guest, Reason::BadRequest, "", 0);
        return;
    };
    let host = match decide(&cfg.policy, &head) {
        Decision::Allow { host } => host,
        Decision::Deny { reason, host, port } => {
            refuse(&mut guest, reason, &host, port);
            return;
        }
    };
    if !admit(open, cfg.max_tunnels) {
        refuse(&mut guest, Reason::Busy, &host, ALLOWED_PORT);
        return;
    }
    let upstream = connect_upstream(&host, &cfg.policy);
    let Ok(up) = upstream else {
        open.fetch_sub(1, Ordering::SeqCst);
        refuse(
            &mut guest,
            upstream.err().unwrap_or(Reason::Unreachable),
            &host,
            ALLOWED_PORT,
        );
        return;
    };
    let mut up = up;
    let first = if cfg.check_sni {
        // the client speaks only after the 200: answer, read its first record, and judge it before one byte goes upstream
        if guest
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .is_err()
        {
            open.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        match first_record_for(&mut guest, &host) {
            Some(rec) => Some(rec),
            None => {
                (cfg.log)(deny_line(
                    now(),
                    &cfg.group,
                    &host,
                    ALLOWED_PORT,
                    Reason::SniMismatch,
                    &peer,
                ));
                open.fetch_sub(1, Ordering::SeqCst);
                return;
            }
        }
    } else {
        None
    };
    let _ = guest.set_read_timeout(None);
    let said = match &first {
        Some(rec) => up.write_all(rec).is_ok(),
        None => guest
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .is_ok(),
    };
    if said {
        let (up_bytes, down_bytes) = (Arc::new(Mutex::new(0u64)), Arc::new(Mutex::new(0u64)));
        if let (Ok(g2), Ok(u2)) = (guest.try_clone(), up.try_clone()) {
            let c = up_bytes.clone();
            let t = std::thread::spawn(move || relay(g2, u2, c));
            relay(up, guest, down_bytes.clone());
            let _ = t.join();
        }
        let u = up_bytes.lock().map(|g| *g).unwrap_or(0);
        let d = down_bytes.lock().map(|g| *g).unwrap_or(0);
        (cfg.log)(close_line(now(), &cfg.group, &host, u, d, &peer));
    }
    open.fetch_sub(1, Ordering::SeqCst);
}

/// Accept connections on `listener` forever (one thread per connection). The caller binds the listener to the pool
/// switch's host address, never `0.0.0.0`.
pub fn serve(listener: TcpListener, cfg: Listener) {
    let open = Arc::new(AtomicUsize::new(0));
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        let (cfg, open) = (cfg.clone(), open.clone());
        std::thread::spawn(move || handle(conn, &cfg, &open));
    }
}

/// May a listener bind to `ip`? Only a private IPv4 address (a pool switch's host address, `10.77.x.1`) or loopback:
/// never `0.0.0.0`, `::`, a public or a link-local address, so the proxy cannot be reached from the LAN by accident.
pub fn bindable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => !a.is_unspecified() && (a.is_private() || a.is_loopback()),
        IpAddr::V6(_) => false,
    }
}

/// What probing a group's listener found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// Answered `403` to a `CONNECT` for a name no list holds, as a filtering listener must.
    Filtering,
    /// Nothing answered at the address (the proxy is not running).
    Down(String),
    /// Something answered, but not with the refusal: not our proxy, or one that does not filter.
    Wrong(String),
}

/// Probe the listener at `addr`: send `CONNECT` for a name on no list and expect the `403` refusal. Sends no byte
/// upstream (the refusal comes before any connection), so it needs no network beyond the listener.
pub fn probe(addr: SocketAddr, timeout: Duration) -> Probe {
    let mut s = match TcpStream::connect_timeout(&addr, timeout) {
        Ok(s) => s,
        Err(e) => return Probe::Down(e.to_string()),
    };
    let _ = s.set_read_timeout(Some(timeout));
    let req = b"CONNECT probe.not-on-any-list.invalid:443 HTTP/1.1\r\nHost: probe.not-on-any-list.invalid:443\r\n\r\n";
    if let Err(e) = s.write_all(req) {
        return Probe::Wrong(format!("write failed: {e}"));
    }
    let mut buf = [0u8; 64];
    match s.read(&mut buf) {
        Ok(n) if buf[..n].starts_with(b"HTTP/1.1 403") => Probe::Filtering,
        Ok(n) => Probe::Wrong(format!(
            "answered `{}`",
            String::from_utf8_lossy(&buf[..n.min(24)]).trim()
        )),
        Err(e) => Probe::Wrong(format!("no answer: {e}")),
    }
}

/// A [`Log`] that appends lines to `path`; when the file passes `cap` bytes it is renamed to `path.1` (replacing the
/// previous one) and a new file starts. Write failures are swallowed: the proxy must not stop because its log did.
pub fn file_log(path: std::path::PathBuf, cap: u64) -> Log {
    let lock = Mutex::new(());
    Arc::new(move |line: String| {
        let _g = lock.lock();
        if std::fs::metadata(&path)
            .map(|m| m.len() >= cap)
            .unwrap_or(false)
        {
            let mut old = path.clone().into_os_string();
            old.push(".1");
            let _ = std::fs::rename(&path, old);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(f, "{line}");
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pol() -> Policy {
        Policy::parse_list(&[
            "github.com",
            "api.github.com",
            "*.actions.githubusercontent.com",
            "index.crates.io",
        ])
        .unwrap()
    }

    fn denied(d: Decision) -> Reason {
        match d {
            Decision::Deny { reason, .. } => reason,
            Decision::Allow { host } => panic!("allowed {host}"),
        }
    }

    #[test]
    fn listed_hosts_on_443_are_allowed() {
        for h in [
            "github.com",
            "API.GitHub.com",
            "pipelines.actions.githubusercontent.com",
            "index.crates.io",
        ] {
            let d = decide(
                &pol(),
                &format!("CONNECT {h}:443 HTTP/1.1\r\nHost: {h}:443\r\n\r\n"),
            );
            assert!(matches!(d, Decision::Allow { .. }), "{h}: {d:?}");
        }
    }

    #[test]
    fn known_bad_unlisted_host_is_refused() {
        assert_eq!(
            denied(decide(&pol(), "CONNECT example.com:443 HTTP/1.1\r\n\r\n")),
            Reason::NotListed
        );
        // a list missing a host refuses it: the same request passes once the host is listed
        let wider = Policy::parse_list(&["example.com"]).unwrap();
        assert!(matches!(
            decide(&wider, "CONNECT example.com:443 HTTP/1.1\r\n\r\n"),
            Decision::Allow { .. }
        ));
    }

    #[test]
    fn wildcard_needs_a_label_and_never_matches_its_own_apex() {
        let p = pol();
        assert_eq!(
            denied(decide(
                &p,
                "CONNECT actions.githubusercontent.com:443 HTTP/1.1\r\n\r\n"
            )),
            Reason::NotListed
        );
        assert_eq!(
            denied(decide(
                &p,
                "CONNECT evilactions.githubusercontent.com:443 HTTP/1.1\r\n\r\n"
            )),
            Reason::NotListed
        );
        assert_eq!(
            denied(decide(
                &p,
                "CONNECT actions.githubusercontent.com.evil.com:443 HTTP/1.1\r\n\r\n"
            )),
            Reason::NotListed
        );
        assert!(Pattern::parse("*").is_err());
        assert!(Pattern::parse("*.com").is_err());
        assert!(Pattern::parse("a.*.com").is_err());
        assert!(Pattern::parse("github.com:443").is_err());
        assert!(Pattern::parse("1.2.3.4").is_err());
        assert!(Pattern::parse("*.github.com").is_ok());
    }

    #[test]
    fn only_port_443() {
        assert_eq!(
            denied(decide(&pol(), "CONNECT github.com:80 HTTP/1.1\r\n\r\n")),
            Reason::BadPort
        );
        assert_eq!(
            denied(decide(&pol(), "CONNECT github.com:22 HTTP/1.1\r\n\r\n")),
            Reason::BadPort
        );
        assert_eq!(
            denied(decide(&pol(), "CONNECT github.com:0443 HTTP/1.1\r\n\r\n")),
            Reason::BadRequest
        );
        assert_eq!(
            denied(decide(&pol(), "CONNECT github.com:+443 HTTP/1.1\r\n\r\n")),
            Reason::BadRequest
        );
    }

    #[test]
    fn only_connect() {
        for m in ["GET", "POST", "HEAD", "connect", "PUT"] {
            assert_eq!(
                denied(decide(
                    &pol(),
                    &format!("{m} github.com:443 HTTP/1.1\r\n\r\n")
                )),
                Reason::BadMethod,
                "{m}"
            );
        }
        assert_eq!(
            denied(decide(&pol(), "GET http://github.com/ HTTP/1.1\r\n\r\n")),
            Reason::BadMethod
        );
    }

    #[test]
    fn malformed_requests_fail_closed() {
        for h in [
            "",
            "\r\n\r\n",
            "CONNECT github.com:443\r\n\r\n",
            "CONNECT github.com:443 HTTP/2\r\n\r\n",
            "CONNECT github.com:443 HTTP/1.1 extra\r\n\r\n",
            "CONNECT  github.com:443 HTTP/1.1\r\n\r\n",
            "CONNECT github.com HTTP/1.1\r\n\r\n",
            "CONNECT github.com:abc HTTP/1.1\r\n\r\n",
            "CONNECT github.com:99999 HTTP/1.1\r\n\r\n",
        ] {
            assert_eq!(denied(decide(&pol(), h)), Reason::BadRequest, "{h:?}");
        }
    }

    #[test]
    fn ip_literals_userinfo_and_odd_names_are_never_listed() {
        for t in [
            "1.1.1.1:443",
            "[::1]:443",
            "127.0.0.1:443",
            "user@github.com:443",
            "github.com.:443",
            "git hub.com:443",
            "-a.github.com:443",
            "github..com:443",
        ] {
            let d = decide(&pol(), &format!("CONNECT {t} HTTP/1.1\r\n\r\n"));
            assert!(matches!(d, Decision::Deny { .. }), "{t}: {d:?}");
        }
    }

    #[test]
    fn log_lines_cannot_be_forged() {
        let d = decide(
            &pol(),
            "CONNECT evil\u{7}.com\r\nforged:443 HTTP/1.1\r\n\r\n",
        );
        if let Decision::Deny { host, .. } = &d {
            assert!(!host.contains('\n') && !host.contains('\r'));
        }
        let line = deny_line(1, "g\nx", "h o\r\nst", 443, Reason::NotListed, "10.0.0.2");
        assert_eq!(line.lines().count(), 1, "{line}");
        assert_eq!(
            line,
            "1 deny group=gx host=host port=443 reason=not-listed peer=10.0.0.2"
        );
    }

    #[test]
    fn host_addresses_are_not_reachable() {
        for ip in [
            "127.0.0.1",
            "10.77.0.1",
            "192.168.1.5",
            "172.16.0.1",
            "169.254.1.1",
            "0.0.0.0",
            "100.64.0.1",
            "::1",
            "fe80::1",
            "fc00::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!public_address(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["140.82.112.3", "1.1.1.1", "2606:4700::1111"] {
            assert!(public_address(ip.parse().unwrap()), "{ip}");
        }
    }

    // ---- sockets: a local upstream stands in for the internet (loopback allowed only in these tests) ----

    fn collect() -> (Log, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let l2 = lines.clone();
        (Arc::new(move |s| l2.lock().unwrap().push(s)), lines)
    }

    fn start(policy: Policy) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
        let (log, lines) = collect();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let cfg = Listener {
            group: "g1".into(),
            policy,
            log,
            max_tunnels: 8,
            idle: Duration::from_secs(5),
            check_sni: false,
        };
        std::thread::spawn(move || serve(l, cfg));
        (addr, lines)
    }

    fn ask(proxy: SocketAddr, request: &str) -> String {
        let mut s = TcpStream::connect(proxy).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(request.as_bytes()).unwrap();
        let mut out = Vec::new();
        let mut b = [0u8; 256];
        loop {
            match s.read(&mut b) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    out.extend_from_slice(&b[..n]);
                    if out.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn refused_request_gets_403_and_one_deny_line() {
        let (proxy, lines) = start(pol());
        let r = ask(proxy, "CONNECT example.com:443 HTTP/1.1\r\n\r\n");
        assert!(r.starts_with("HTTP/1.1 403"), "{r}");
        let r = ask(proxy, "GET / HTTP/1.1\r\n\r\n");
        assert!(r.starts_with("HTTP/1.1 403"), "{r}");
        std::thread::sleep(Duration::from_millis(200));
        let l = lines.lock().unwrap().clone();
        assert_eq!(l.len(), 2, "{l:?}");
        assert!(
            l[0].contains(
                "deny group=g1 host=example.com port=443 reason=not-listed peer=127.0.0.1"
            ),
            "{}",
            l[0]
        );
        assert!(l[1].contains("reason=bad-method"), "{}", l[1]);
    }

    #[test]
    fn a_listener_at_its_tunnel_limit_refuses_a_listed_host_as_busy() {
        // a limit of 0: a listed host is refused `busy` before any upstream connection is tried
        let (log, lines) = collect();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let cfg = Listener {
            group: "g1".into(),
            policy: pol(),
            log,
            max_tunnels: 0,
            idle: Duration::from_secs(5),
            check_sni: false,
        };
        std::thread::spawn(move || serve(l, cfg));
        let r = ask(addr, "CONNECT github.com:443 HTTP/1.1\r\n\r\n");
        assert!(r.starts_with("HTTP/1.1 403"), "{r}");
        std::thread::sleep(Duration::from_millis(200));
        let l = lines.lock().unwrap().clone();
        assert_eq!(l.len(), 1, "{l:?}");
        assert!(
            l[0].contains("host=github.com") && l[0].contains("reason=busy"),
            "{}",
            l[0]
        );
    }

    #[test]
    fn a_name_that_resolves_to_the_host_is_refused() {
        // 127.0.0.1 stands for a listed name whose DNS answer points at the host itself: the address rule refuses it
        let p = Policy::parse_list(&["example.com"]).unwrap();
        assert!(!p.allow_private_addresses);
        assert!(matches!(
            connect_upstream("127.0.0.1", &p),
            Err(Reason::BadAddress)
        ));
        // control: the same call with the test switch on does not refuse on the address (it only fails to connect on :443)
        let mut q = p.clone();
        q.allow_private_addresses = true;
        assert!(!matches!(
            connect_upstream("127.0.0.1", &q),
            Err(Reason::BadAddress)
        ));
    }

    #[test]
    fn a_listed_host_is_tunnelled_and_the_close_line_counts_bytes() {
        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let uaddr = upstream.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut c, _)) = upstream.accept() {
                let mut b = [0u8; 5];
                if c.read_exact(&mut b).is_ok() {
                    let _ = c.write_all(b"pong!");
                }
            }
        });
        // the relay and the close line, on local sockets (`serve` itself resolves a name on :443, which a test cannot stand in for)
        let (log, lines) = collect();
        let (a, b) = (
            TcpListener::bind("127.0.0.1:0").unwrap(),
            TcpStream::connect(uaddr).unwrap(),
        );
        let a_addr = a.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let mut g = TcpStream::connect(a_addr).unwrap();
            g.write_all(b"ping!").unwrap();
            let mut r = [0u8; 5];
            g.read_exact(&mut r).unwrap();
            r
        });
        let (guest_side, _) = a.accept().unwrap();
        let up = Arc::new(Mutex::new(0u64));
        let down = Arc::new(Mutex::new(0u64));
        let (g2, u2) = (guest_side.try_clone().unwrap(), b.try_clone().unwrap());
        let c = up.clone();
        let th = std::thread::spawn(move || relay(g2, u2, c));
        relay(b, guest_side, down.clone());
        th.join().unwrap();
        assert_eq!(&t.join().unwrap(), b"pong!");
        assert_eq!((*up.lock().unwrap(), *down.lock().unwrap()), (5, 5));
        log(close_line(1, "g1", "github.com", 5, 5, "10.0.0.2"));
        assert_eq!(
            lines.lock().unwrap()[0],
            "1 close group=g1 host=github.com up=5 down=5 peer=10.0.0.2"
        );
    }

    #[test]
    fn bindable_addresses_are_the_switch_side_only() {
        for ok in ["10.77.0.1", "192.168.50.1", "127.0.0.1"] {
            assert!(bindable(ok.parse().unwrap()), "{ok}");
        }
        for bad in ["0.0.0.0", "8.8.8.8", "169.254.1.1", "::", "::1", "fe80::1"] {
            assert!(!bindable(bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn the_file_log_appends_and_rotates_at_the_cap() {
        let dir = std::env::temp_dir().join(format!("antspawn-egress-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("deny.log");
        let log = file_log(path.clone(), 40);
        log("first line, long enough to pass the cap".into());
        log("second".into());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "second
"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("deny.log.1")).unwrap(),
            "first line, long enough to pass the cap
"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A minimal TLS 1.2 ClientHello record naming `sni` (or no server_name extension when `None`).
    fn hello(sni: Option<&str>) -> Vec<u8> {
        hello_padded(sni, 0)
    }

    /// As `hello`, with an unrelated extension of `pad` bytes first (so the handshake length needs its second byte).
    fn hello_padded(sni: Option<&str>, pad: usize) -> Vec<u8> {
        let mut ext = Vec::new();
        if pad > 0 {
            ext.extend([0xffu8, 0x01]);
            ext.extend((pad as u16).to_be_bytes());
            ext.extend(vec![0u8; pad]);
        }
        if let Some(n) = sni {
            let mut entry = vec![0u8];
            entry.extend((n.len() as u16).to_be_bytes());
            entry.extend(n.as_bytes());
            let mut list = (entry.len() as u16).to_be_bytes().to_vec();
            list.extend(entry);
            ext.extend([0u8, 0]);
            ext.extend((list.len() as u16).to_be_bytes());
            ext.extend(list);
        }
        ext.extend([0u8, 0x0b, 0, 2, 1, 0]); // an unrelated extension after it
        let mut body = vec![3u8, 3];
        body.extend([7u8; 32]);
        body.push(0); // session id
        body.extend([0u8, 2, 0x13, 0x01]); // one cipher suite
        body.extend([1u8, 0]); // compression
        body.extend((ext.len() as u16).to_be_bytes());
        body.extend(ext);
        let mut hs = vec![1u8];
        hs.extend(&(body.len() as u32).to_be_bytes()[1..]);
        hs.extend(body);
        let mut rec = vec![0x16u8, 3, 1];
        rec.extend((hs.len() as u16).to_be_bytes());
        rec.extend(hs);
        rec
    }

    #[test]
    fn the_sni_is_read_from_a_client_hello_and_compared_with_the_connect_host() {
        let h = hello(Some("API.GitHub.com"));
        assert_eq!(parse_sni(&h).as_deref(), Some("api.github.com"));
        assert!(sni_matches("api.github.com", &h));
        // known-bad controls: a different name (fronting), no name, not a hello, a cut-short record
        assert!(!sni_matches("github.com", &h));
        assert!(!sni_matches("api.github.com", &hello(None)));
        assert!(!sni_matches("api.github.com", b"GET / HTTP/1.1\r\n\r\n"));
        for cut in [0, 1, 4, 5, 9, 20, 60, h.len() - 1] {
            assert_eq!(parse_sni(&h[..cut]), None, "cut at {cut}");
        }
    }

    #[test]
    fn a_hostile_hello_never_panics() {
        let h = hello(Some("a.example.org"));
        for i in 0..h.len() {
            let mut x = h.clone();
            x[i] = 0xff;
            let _ = parse_sni(&x);
            let mut y = h.clone();
            y.truncate(i);
            let _ = parse_sni(&y);
        }
    }

    #[test]
    fn a_hello_whose_name_is_not_the_connect_host_is_the_sni_mismatch_reason() {
        assert_eq!(Reason::SniMismatch.as_str(), "sni-mismatch");
        let line = deny_line(1, "g", "github.com", 443, Reason::SniMismatch, "10.0.0.2");
        assert!(line.contains("reason=sni-mismatch"), "{line}");
    }

    #[test]
    fn probe_finds_a_filtering_listener_and_not_a_dead_or_open_one() {
        let (proxy, _lines) = start(pol());
        assert_eq!(probe(proxy, Duration::from_secs(5)), Probe::Filtering);
        // control: nothing listening is Down
        let dead = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        assert!(matches!(
            probe(dead, Duration::from_secs(2)),
            Probe::Down(_)
        ));
        // known-bad: a "proxy" that lets everything through (answers 200) must not pass as filtering
        let open = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = open.local_addr().unwrap();
        std::thread::spawn(move || {
            for c in open.incoming() {
                let mut c = c.unwrap();
                let mut b = [0u8; 256];
                let _ = c.read(&mut b);
                let _ = c.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n");
            }
        });
        assert!(matches!(
            probe(addr, Duration::from_secs(5)),
            Probe::Wrong(_)
        ));
    }
    // ---- mutation-run additions (egress.rs, cargo-mutants 27.1.0): each pins a case the first run missed ----

    #[test]
    fn the_size_limits_are_what_the_docs_say() {
        assert_eq!(MAX_HEAD, 8192);
        assert_eq!(MAX_HELLO, 16384);
    }

    #[test]
    fn a_wildcard_with_a_bad_name_under_it_is_refused_even_when_it_has_a_dot() {
        for bad in [
            "*.a..com",
            "*.-a.com",
            "*.a-.com",
            "*.bad_name.com",
            "*.localhost",
        ] {
            assert!(Pattern::parse(bad).is_err(), "{bad} was accepted");
        }
        // control: a good one is accepted
        assert_eq!(
            Pattern::parse("*.Example.com").unwrap(),
            Pattern::Under("example.com".into())
        );
    }

    #[test]
    fn a_wildcard_needs_a_whole_label_in_front() {
        let u = Pattern::Under("example.com".into());
        assert!(u.matches("a.example.com"));
        assert!(!u.matches("example.com"));
        assert!(!u.matches(".example.com"), "an empty label matched");
        assert!(!u.matches("xexample.com"));
    }

    #[test]
    fn host_name_limits_are_exact() {
        let long = |last: usize| {
            format!(
                "{}.{}.{}.{}",
                "a".repeat(63),
                "a".repeat(63),
                "a".repeat(63),
                "b".repeat(last)
            )
        };
        assert_eq!(long(61).len(), 253);
        assert!(valid_name(&long(61)), "253 bytes is allowed");
        assert!(!valid_name(&long(62)), "254 bytes is not");
        assert!(
            valid_name(&format!("{}.com", "a".repeat(63))),
            "a 63-byte label is allowed"
        );
        assert!(
            !valid_name(&format!("{}.com", "a".repeat(64))),
            "a 64-byte label is not"
        );
        for bad in [
            "", "nodot", "a..com", ".a.com", "a.com.", "-a.com", "a-.com", "a.-b.com", "a.b-.com",
            "1.2.3.4", "a_b.com", "a b.com",
        ] {
            assert!(!valid_name(bad), "{bad:?} was accepted");
        }
        for good in [
            "a.com",
            "a-b.example.com",
            "1a.com",
            "xn--bcher-kva.example",
        ] {
            assert!(valid_name(good), "{good:?} was refused");
        }
    }

    #[test]
    fn every_private_or_special_address_class_is_refused_on_its_own() {
        for bad in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "0.1.2.3",
            "100.64.0.1",
            "100.127.255.255",
            "::1",
            "::",
            "ff02::1",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
        ] {
            assert!(
                !public_address(bad.parse().unwrap()),
                "{bad} counted as public"
            );
        }
        for good in [
            "8.8.8.8",
            "1.1.1.1",
            "100.63.255.255",
            "100.128.0.0",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
            "fec0::1",
            "fe7f::1",
        ] {
            assert!(
                public_address(good.parse().unwrap()),
                "{good} counted as private"
            );
        }
    }

    #[test]
    fn the_clock_is_the_real_one_and_a_listener_debug_names_its_group() {
        assert!(now() > 1_700_000_000, "now() = {}", now());
        let (log, _) = collect();
        let l = Listener {
            group: "g-debug".into(),
            policy: pol(),
            log,
            max_tunnels: 3,
            idle: Duration::from_secs(1),
            check_sni: false,
        };
        let d = format!("{l:?}");
        assert!(
            d.contains("Listener") && d.contains("g-debug") && d.contains("max_tunnels: 3"),
            "{d}"
        );
    }

    /// A connected pair of local sockets: what the second one reads is what the first one wrote.
    fn pair(write: &[u8]) -> TcpStream {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut w = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (r, _) = l.accept().unwrap();
        r.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        w.write_all(write).unwrap();
        w.shutdown(std::net::Shutdown::Write).unwrap();
        r
    }

    #[test]
    fn a_head_is_read_up_to_exactly_the_limit() {
        let head = |n: usize| {
            let mut v = b"CONNECT a.com:443 HTTP/1.1\r\nX: ".to_vec();
            v.resize(n - 4, b'a');
            v.extend(b"\r\n\r\n");
            v
        };
        assert_eq!(
            read_head(&mut pair(&head(MAX_HEAD))).map(|h| h.len()),
            Some(MAX_HEAD)
        );
        assert_eq!(
            read_head(&mut pair(&head(MAX_HEAD + 1))),
            None,
            "one byte over the limit was read"
        );
        assert_eq!(
            read_head(&mut pair(b"CONNECT a.com:443 HTTP/1.1\r\n")),
            None,
            "a head that never ends"
        );
    }

    #[test]
    fn a_tls_record_is_read_whole_and_a_record_we_cannot_judge_comes_back_as_its_header() {
        let rec = |kind: u8, len: usize, body: usize| {
            let mut v = vec![kind, 3, 1];
            v.extend((len as u16).to_be_bytes());
            v.extend(vec![7u8; body]);
            v
        };
        let whole = rec(0x16, 40, 40);
        assert_eq!(read_record(&mut pair(&whole)), Some(whole.clone()));
        let one = rec(0x16, 1, 1);
        assert_eq!(
            read_record(&mut pair(&one)),
            Some(one.clone()),
            "a one-byte body"
        );
        let at_limit = rec(0x16, MAX_HELLO, MAX_HELLO);
        assert_eq!(
            read_record(&mut pair(&at_limit)),
            Some(at_limit.clone()),
            "exactly MAX_HELLO"
        );
        // judged by the caller as a refusal: only the 5 header bytes come back
        for (what, r) in [
            ("over the limit", rec(0x16, MAX_HELLO + 1, MAX_HELLO + 1)),
            ("a zero length", rec(0x16, 0, 0)),
            ("not a handshake", rec(0x17, 40, 40)),
        ] {
            assert_eq!(read_record(&mut pair(&r)), Some(r[..5].to_vec()), "{what}");
        }
        // cut short: nothing
        assert_eq!(read_record(&mut pair(&whole[..20])), None);
        assert_eq!(read_record(&mut pair(&whole[..3])), None);
    }

    #[test]
    fn a_long_hello_and_a_lying_length_are_read_by_all_three_length_bytes() {
        let big = hello_padded(Some("api.github.com"), 400);
        assert!(big.len() > 256 + 9);
        assert_eq!(
            parse_sni(&big).as_deref(),
            Some("api.github.com"),
            "a handshake over 255 bytes"
        );
        // the handshake length's top byte set: the length overruns the record, so no name
        let mut lying = hello(Some("api.github.com"));
        lying[6] = 1;
        assert_eq!(parse_sni(&lying), None);
        // its middle byte set the same way: far longer than the record
        let mut lying2 = hello(Some("api.github.com"));
        lying2[7] = 0xff;
        assert_eq!(parse_sni(&lying2), None);
    }

    #[test]
    fn the_first_record_must_name_the_connect_host_and_tunnels_stop_at_the_limit() {
        let ok = hello(Some("api.github.com"));
        assert_eq!(
            first_record_for(&mut pair(&ok), "api.github.com"),
            Some(ok.clone())
        );
        assert_eq!(
            first_record_for(&mut pair(&ok), "github.com"),
            None,
            "another host's name"
        );
        assert_eq!(
            first_record_for(&mut pair(&hello(None)), "api.github.com"),
            None,
            "no name"
        );
        assert_eq!(
            first_record_for(&mut pair(b"GET / HTTP/1.1\r\n\r\n"), "api.github.com"),
            None
        );

        let open = AtomicUsize::new(0);
        assert!(admit(&open, 2));
        assert!(admit(&open, 2));
        assert!(!admit(&open, 2), "a third tunnel was admitted");
        assert_eq!(
            open.load(Ordering::SeqCst),
            2,
            "a refused tunnel was counted"
        );
        open.fetch_sub(1, Ordering::SeqCst);
        assert!(admit(&open, 2), "a freed place was not reusable");
        assert!(
            !admit(&AtomicUsize::new(0), 0),
            "a limit of 0 admits nothing"
        );
    }

    #[test]
    fn the_relay_counts_every_chunk_it_moves() {
        let a = TcpListener::bind("127.0.0.1:0").unwrap();
        let b = TcpListener::bind("127.0.0.1:0").unwrap();
        let (aa, ba) = (a.local_addr().unwrap(), b.local_addr().unwrap());
        let payload = vec![9u8; 40_000];
        let p2 = payload.clone();
        let sender = std::thread::spawn(move || {
            let mut g = TcpStream::connect(aa).unwrap();
            g.write_all(&p2).unwrap();
            g.shutdown(std::net::Shutdown::Write).unwrap();
        });
        let sink = std::thread::spawn(move || {
            let (mut c, _) = b.accept().unwrap();
            let mut got = Vec::new();
            c.read_to_end(&mut got).unwrap();
            got.len()
        });
        let (from, _) = a.accept().unwrap();
        let to = TcpStream::connect(ba).unwrap();
        let n = Arc::new(Mutex::new(0u64));
        relay(from, to, n.clone());
        sender.join().unwrap();
        assert_eq!(sink.join().unwrap(), 40_000);
        assert_eq!(
            *n.lock().unwrap(),
            40_000,
            "the counter did not add each chunk"
        );
    }
}
