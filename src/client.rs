//! Talks to Pocket Server on an Android phone: HTTP over the local network with a pairing
//! token, UDP to find phones, and the paired phones in the ini ([Phones]).
//! Copied from TidyTag (src-tauri/core/src/phone/client.rs); protocol: docs/phone-protocol.md there.

use crate::ini::Ini;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const SECTION: &str = "Phones";
/// after a failure, fail at once instead of waiting 15 s for every file
const DOWN_FOR: Duration = Duration::from_secs(30);
const TIMEOUT: Duration = Duration::from_secs(15);

pub static DISCOVERY_PORT: AtomicU16 = AtomicU16::new(47101);
static INI_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
static INI_LOCK: Mutex<()> = Mutex::new(());

/// A panic elsewhere must not make every later call fail.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_ini_path(path: PathBuf) {
    *lock(&INI_PATH) = Some(path);
}
pub fn ini_path() -> Option<PathBuf> {
    lock(&INI_PATH).clone()
}

/// Reads the ini. One at a time: a transfer on another thread may be saving a new address.
pub fn read_ini<T: Default>(f: impl FnOnce(&Ini) -> T) -> T {
    let _l = lock(&INI_LOCK);
    ini_path().and_then(|p| Ini::load(&p).ok()).map(|i| f(&i)).unwrap_or_default()
}
/// Changes and saves the ini.
pub fn edit_ini(f: impl FnOnce(&mut Ini)) -> Result<(), String> {
    let _l = lock(&INI_LOCK);
    let path = ini_path().ok_or("no settings file")?;
    let save = || -> std::io::Result<()> {
        let mut ini = Ini::load(&path)?;
        f(&mut ini);
        ini.save()
    };
    save().map_err(|e| format!("{}: {e}", path.display()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct PhoneEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: i64,
    /// ms since 1970
    pub mtime: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PhoneInfo {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
}

// UTF-8 bytes; '/' stays
fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn entry_from(v: &Value) -> PhoneEntry {
    PhoneEntry {
        name: v["name"].as_str().unwrap_or("").into(),
        is_dir: v["dir"].as_bool().unwrap_or(false),
        size: v["size"].as_i64().unwrap_or(0),
        mtime: v["mtime"].as_i64().unwrap_or(0),
    }
}

fn silent(why: &str) -> String {
    format!("The phone does not answer ({why}). Is Pocket Server switched on, and is the phone on the same Wi-Fi?")
}
fn answered(what: impl std::fmt::Display) -> String {
    format!("The phone answered: {what}")
}

/// For an app that answers 404 on an endpoint the plugin needs.
pub fn too_old_message(version: &str) -> String {
    let v = if version.is_empty() { "version unknown".to_string() } else { format!("version {version}") };
    format!("Pocket Server on the phone is too old ({v}): 2.0.2 or newer is needed.")
}

fn parse(b: &[u8]) -> Result<Value, String> {
    serde_json::from_slice(b).map_err(answered)
}

type Conn = BufReader<TcpStream>;

struct Reply {
    status: u16,
    body: Vec<u8>,
    /// the connection can be used again
    keep: bool,
    /// X-TidyTag-Version (Pocket Server 2.1.6 and newer)
    version: Option<String>,
}

struct Inner {
    info: PhoneInfo,
    down_until: Option<Instant>,
    last_probe: Instant,
    /// the connection the phone kept open after the last request
    conn: Option<Conn>,
    app_version: String,
}

/// One phone. Its requests are serialised, so it can be shared by threads.
pub struct Phone {
    inner: Mutex<Inner>,
    token: String,
}

/// The phone's answer on `c`. Err's flag: nothing came back because the connection was already
/// closed (the phone closes idle ones after a few seconds), so the request never arrived and
/// may be sent again.
fn exchange(c: &mut Conn, head: &str, body: &[u8]) -> Result<Reply, (Error, bool)> {
    let closed = |e: &Error| {
        matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof)
    };
    let w = c.get_mut();
    w.write_all(head.as_bytes()).and_then(|_| w.write_all(body)).map_err(|e| (e, true))?;
    let mut line = String::new();
    match c.read_line(&mut line) {
        Ok(0) => return Err((ErrorKind::UnexpectedEof.into(), true)),
        Ok(_) => {}
        Err(e) => {
            let again = closed(&e);
            return Err((e, again));
        }
    }
    // "HTTP/1.1 200 OK"
    let status: u16 = line.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or((ErrorKind::InvalidData.into(), false))?;
    let mut len: Option<usize> = None;
    let mut close = false;
    let mut version = None;
    loop {
        line.clear();
        if c.read_line(&mut line).map_err(|e| (e, false))? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => len = v.trim().parse().ok(),
                "connection" => close = v.to_ascii_lowercase().contains("close"),
                "x-tidytag-version" => version = Some(v.trim().to_string()),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    match len {
        Some(n) => {
            out.resize(n, 0);
            c.read_exact(&mut out).map_err(|e| (e, false))?;
        }
        None => {
            c.read_to_end(&mut out).map_err(|e| (e, false))?;
        }
    }
    // a refusal may come before the phone read the body: what is left of it would spoil the next request
    let keep = len.is_some() && !close && (status == 200 || body.is_empty());
    Ok(Reply { status, body: out, keep, version })
}

/// One HTTP/1.1 request, on `conn` when the last one left it open. Never through a proxy.
fn http(conn: &mut Option<Conn>, host: &str, port: u16, head: &str, body: &[u8]) -> Result<Reply, String> {
    let down = |e: Error| {
        silent(match e.kind() {
            ErrorKind::TimedOut | ErrorKind::WouldBlock => "timeout",
            ErrorKind::ConnectionRefused => "no connection",
            _ => "connection lost",
        })
    };
    if let Some(mut c) = conn.take() {
        match exchange(&mut c, head, body) {
            Ok(r) => {
                if r.keep {
                    *conn = Some(c);
                }
                return Ok(r);
            }
            Err((e, false)) => return Err(down(e)),
            Err(_) => {} // closed while idle: once more on a new connection
        }
    }
    let addr = (host, port).to_socket_addrs().map_err(down)?.next().ok_or_else(|| silent("no address"))?;
    let tcp = TcpStream::connect_timeout(&addr, TIMEOUT).map_err(down)?;
    tcp.set_read_timeout(Some(TIMEOUT)).map_err(down)?;
    tcp.set_write_timeout(Some(TIMEOUT)).map_err(down)?;
    let mut c = BufReader::new(tcp);
    let r = exchange(&mut c, head, body).map_err(|(e, _)| down(e))?;
    if r.keep {
        *conn = Some(c);
    }
    Ok(r)
}

impl Phone {
    pub fn new(info: PhoneInfo, token: &str) -> Phone {
        Phone {
            inner: Mutex::new(Inner { info, down_until: None, last_probe: Instant::now(), conn: None, app_version: String::new() }),
            token: token.into(),
        }
    }

    /// The app's version from its last answer; empty before one, and from apps older than 2.1.6.
    pub fn app_version(&self) -> String {
        lock(&self.inner).app_version.clone()
    }

    fn send(&self, inner: &mut Inner, method: &str, path: &str, query: &[(&str, String)], body: &[u8]) -> Result<(u16, Vec<u8>), String> {
        let mut target = path.to_string();
        for (i, (k, v)) in query.iter().enumerate() {
            target += &format!("{}{k}={}", if i == 0 { '?' } else { '&' }, url_encode(v));
        }
        let (host, port) = (inner.info.host.clone(), inner.info.port);
        let auth = if self.token.is_empty() { "Content-Type: application/json".to_string() } else { format!("X-TidyTag-Token: {}", self.token) };
        let head = format!("{method} {target} HTTP/1.1\r\nHost: {host}:{port}\r\n{auth}\r\nContent-Length: {}\r\n\r\n", body.len());
        let r = http(&mut inner.conn, &host, port, &head, body)?;
        inner.app_version = r.version.unwrap_or_default();
        Ok((r.status, r.body))
    }

    /// While a phone is down, a short search every 2 s tells whether its app is back.
    fn back_again(&self, inner: &mut Inner) -> bool {
        if inner.last_probe.elapsed() < Duration::from_secs(2) {
            return false;
        }
        inner.last_probe = Instant::now();
        let Some(f) = discover(300).into_iter().find(|f| f.id == inner.info.id) else { return false };
        self.moved(inner, f);
        inner.down_until = None;
        true
    }

    fn moved(&self, inner: &mut Inner, found: PhoneInfo) {
        if found.host != inner.info.host || found.port != inner.info.port {
            inner.info = found;
            inner.conn = None;
            if !self.token.is_empty() {
                let _ = save_paired(&inner.info, &self.token); // not saved: found again next time
            }
        }
    }

    fn request(&self, method: &str, path: &str, query: &[(&str, String)], body: &[u8]) -> Result<(u16, Vec<u8>), String> {
        let mut inner = lock(&self.inner);
        if inner.down_until.is_some_and(|t| Instant::now() < t) && !self.back_again(&mut inner) {
            return Err(silent("still away"));
        }
        self.send(&mut inner, method, path, query, body).or_else(|e| {
            // the app may be back on another address (DHCP, restarted): retry there once.
            // The old address never got the request, so even a rename is safe to repeat.
            let (id, host, port) = (inner.info.id.clone(), inner.info.host.clone(), inner.info.port);
            if let Some(f) = discover(1500).into_iter().find(|f| f.id == id && (f.host != host || f.port != port)) {
                self.moved(&mut inner, f);
                if let Ok(r) = self.send(&mut inner, method, path, query, body) {
                    return Ok(r);
                }
            }
            inner.down_until = Some(Instant::now() + DOWN_FOR);
            inner.last_probe = Instant::now();
            Err(e)
        })
    }

    fn call(&self, method: &str, path: &str, query: &[(&str, String)], body: &[u8]) -> Result<Vec<u8>, String> {
        let (status, b) = self.request(method, path, query, body)?;
        match status {
            200 => Ok(b),
            401 => Err("The phone no longer knows this PC. Forget it (F8) and pair again with \"Add phone...\".".into()),
            _ => {
                let msg = serde_json::from_slice::<Value>(&b).ok().and_then(|j| j["error"].as_str().map(str::to_string));
                Err(answered(msg.unwrap_or(status.to_string())))
            }
        }
    }

    fn post(&self, path: &str, query: &[(&str, String)]) -> Result<(), String> {
        self.call("POST", path, query, &[]).map(drop)
    }

    pub fn list(&self, rel: &str) -> Result<Vec<PhoneEntry>, String> {
        let j = parse(&self.call("GET", "/v1/list", &[("path", rel.into())], &[])?)?;
        Ok(j.as_array().map(|a| a.iter().map(entry_from).collect()).unwrap_or_default())
    }
    pub fn read(&self, rel: &str, offset: i64, len: usize) -> Result<Vec<u8>, String> {
        self.call("GET", "/v1/read", &[("path", rel.into()), ("offset", offset.to_string()), ("len", len.to_string())], &[])
    }
    pub fn write(&self, rel: &str, offset: i64, data: &[u8]) -> Result<(), String> {
        self.call("POST", "/v1/write", &[("path", rel.into()), ("offset", offset.to_string())], data).map(drop)
    }
    pub fn create_file(&self, rel: &str) -> Result<(), String> {
        self.post("/v1/create", &[("path", rel.into())])
    }
    pub fn rename(&self, from: &str, to: &str, replace: bool) -> Result<(), String> {
        self.post("/v1/rename", &[("from", from.into()), ("to", to.into()), ("replace", if replace { "1" } else { "0" }.into())])
    }
    pub fn mkdir(&self, rel: &str) -> Result<(), String> {
        self.post("/v1/mkdir", &[("path", rel.into())])
    }
    /// Empty folders only.
    pub fn rmdir(&self, rel: &str) -> Result<(), String> {
        self.post("/v1/rmdir", &[("path", rel.into())])
    }
    /// One file, never a folder.
    pub fn delete(&self, rel: &str) -> Result<(), String> {
        self.post("/v1/delete", &[("path", rel.into())])
    }

    /// None when it does not exist.
    pub fn stat(&self, rel: &str) -> Result<Option<PhoneEntry>, String> {
        let (status, b) = self.request("GET", "/v1/stat", &[("path", rel.into())], &[])?;
        if status == 404 {
            return Ok(None);
        }
        let b = if status == 200 { b } else { self.call("GET", "/v1/stat", &[("path", rel.into())], &[])? };
        Ok(Some(entry_from(&parse(&b)?)))
    }

    pub fn copy_file(&self, src: &str, len: i64, dst: &str) -> Result<(), String> {
        self.post("/v1/copy", &[("src", src.into()), ("srcOffset", "0".into()), ("len", len.to_string()), ("dst", dst.into()), ("dstOffset", "0".into())])
    }

    /// Moves a file to Android's trash; false when the phone refused it.
    pub fn trash(&self, rel: &str) -> Result<bool, String> {
        let j = parse(&self.call("POST", "/v1/trash", &[], json!({ "paths": [rel] }).to_string().as_bytes())?)?;
        Ok(j["refused"].as_array().is_none_or(|a| a.is_empty()))
    }

    pub fn set_mtime(&self, rel: &str, ms: i64) -> Result<(), String> {
        self.post("/v1/mtime", &[("path", rel.into()), ("ms", ms.to_string())])
    }
}

/// The other addresses of the PC's /24 net, for routers that do not pass broadcasts between
/// Wi-Fi devices. Private nets only; none for link-local.
// shortcut: assumes a /24 net (home routers); read the adapter's mask if larger nets matter
fn sweep_targets(local: Ipv4Addr) -> Vec<Ipv4Addr> {
    if !local.is_private() {
        return Vec::new();
    }
    let [a, b, c, own] = local.octets();
    (1..=254u8).filter(|&d| d != own).map(|d| Ipv4Addr::new(a, b, c, d)).collect()
}

/// The PC's address on the route out (no packet is sent by connecting a UDP socket).
fn local_ipv4() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(v) => Some(v),
        _ => None,
    }
}

/// The phones that answer TIDYTAG? within `timeout_ms`: asked by broadcast, on the loopback
/// address (the tests' server) and on each address of the local net. The question is repeated
/// every 300 ms, because a phone with a sleeping Wi-Fi radio misses the first one.
pub fn discover(timeout_ms: u64) -> Vec<PhoneInfo> {
    let port = DISCOVERY_PORT.load(Ordering::SeqCst);
    let mut out: Vec<PhoneInfo> = Vec::new();
    let Ok(s) = UdpSocket::bind("0.0.0.0:0") else { return out };
    let _ = s.set_broadcast(true);
    let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
    let mut targets = vec![Ipv4Addr::BROADCAST, Ipv4Addr::LOCALHOST];
    targets.extend(local_ipv4().map(sweep_targets).unwrap_or_default());
    let start = Instant::now();
    let mut asked: Option<Instant> = None;
    let mut buf = [0u8; 1024];
    while start.elapsed() < Duration::from_millis(timeout_ms) {
        if asked.is_none_or(|t| t.elapsed() >= Duration::from_millis(300)) {
            for ip in &targets {
                let _ = s.send_to(b"TIDYTAG?", (*ip, port));
            }
            asked = Some(Instant::now());
        }
        let Ok((n, from)) = s.recv_from(&mut buf) else { continue };
        let Ok(j) = serde_json::from_slice::<Value>(&buf[..n]) else { continue }; // not ours
        let (Some(name), Some(p), Some(id)) = (j["name"].as_str(), j["port"].as_u64(), j["id"].as_str()) else { continue };
        if !out.iter().any(|i| i.id == id) {
            out.push(PhoneInfo { id: id.into(), name: name.into(), host: from.ip().to_string(), port: p as u16 });
        }
    }
    out
}

/// What the phone lists this pairing as: the program, then the PC.
fn pair_name(computer: &str) -> String {
    if computer.is_empty() { "Total Commander".into() } else { format!("Total Commander ({computer})") }
}

/// The token, or None for a wrong code (or a closed pairing).
pub fn pair(info: &PhoneInfo, code: &str) -> Result<Option<String>, String> {
    let pc = pair_name(&std::env::var("COMPUTERNAME").unwrap_or_default());
    let body = json!({ "code": code, "pcName": pc }).to_string();
    let (status, b) = Phone::new(info.clone(), "").request("POST", "/v1/pair", &[], body.as_bytes())?;
    if status != 200 {
        return Ok(None);
    }
    Ok(parse(&b)?["token"].as_str().map(str::to_string))
}

fn name_of(value: &str) -> &str {
    value.split('|').next().unwrap_or("")
}

/// Rewrites [Phones] with the entries `keep` accepts.
fn keep_phones(ini: &mut Ini, keep: impl Fn(&str, &str) -> bool) {
    let all = ini.section(SECTION);
    ini.erase_section(SECTION);
    for (k, v) in all.iter().filter(|(k, v)| keep(k, v)) {
        ini.set(SECTION, k, v);
    }
}

/// [Phones] <id>=<name>|<host>|<port>|<token>
pub fn save_paired(info: &PhoneInfo, token: &str) -> Result<(), String> {
    edit_ini(|ini| {
        // a phone is found by name: an older entry with this name (another id) goes
        keep_phones(ini, |k, v| k == info.id || !name_of(v).eq_ignore_ascii_case(&info.name));
        ini.set(SECTION, &info.id, &format!("{}|{}|{}|{token}", info.name, info.host, info.port));
    })
}

fn read_paired() -> Vec<(PhoneInfo, String)> {
    read_ini(|ini| {
        ini.section(SECTION)
            .into_iter()
            .filter_map(|(id, v)| {
                let p: Vec<&str> = v.split('|').collect();
                (p.len() >= 4).then(|| (PhoneInfo { id, name: p[0].into(), host: p[1].into(), port: p[2].parse().unwrap_or(0) }, p[3].to_string()))
            })
            .collect()
    })
}

pub fn paired_names() -> Vec<String> {
    read_paired().into_iter().map(|(i, _)| i.name).collect()
}

pub fn forget(name: &str) -> Result<(), String> {
    edit_ini(|ini| keep_phones(ini, |_, v| !name_of(v).eq_ignore_ascii_case(name)))
}

/// A paired phone from the ini, searched for if its address changed; None if it is not paired
/// or cannot be reached.
pub fn phone_by_name(name: &str) -> Option<Phone> {
    let (info, token) = read_paired().into_iter().find(|(i, _)| i.name.eq_ignore_ascii_case(name))?;
    // the first request searches for the phone itself when the old address does not answer
    let p = Phone::new(info, &token);
    p.stat("").is_ok().then_some(p)
}

/// For tests that change the shared port and ini path.
#[cfg(test)]
pub static GLOBALS: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_covers_the_local_net() {
        let t = sweep_targets(Ipv4Addr::new(192, 168, 1, 23));
        assert_eq!(t.len(), 253);
        assert!(!t.contains(&Ipv4Addr::new(192, 168, 1, 23)), "not the PC itself");
        assert!(sweep_targets(Ipv4Addr::new(169, 254, 83, 107)).is_empty(), "no sweep on link-local");
        assert!(sweep_targets(Ipv4Addr::new(8, 8, 8, 8)).is_empty(), "only private nets");
    }

    #[test]
    fn a_phone_that_misses_the_first_questions_is_found() {
        let _g = lock(&GLOBALS);
        let phone = UdpSocket::bind("127.0.0.1:0").unwrap();
        DISCOVERY_PORT.store(phone.local_addr().unwrap().port(), Ordering::SeqCst);
        let t = std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            phone.recv_from(&mut buf).unwrap(); // asleep: missed
            phone.recv_from(&mut buf).unwrap();
            let (_, from) = phone.recv_from(&mut buf).unwrap();
            phone.send_to(br#"{"name":"Sleepy","port":1,"id":"s"}"#, from).unwrap();
        });
        assert_eq!(discover(1500).into_iter().map(|p| p.name).collect::<Vec<_>>(), ["Sleepy"]);
        t.join().unwrap();
    }

    #[test]
    fn pairing_again_replaces_a_same_name_phone() {
        let _g = lock(&GLOBALS);
        let path = std::env::temp_dir().join(format!("pocketserver-paired-{}.ini", std::process::id()));
        let _ = std::fs::remove_file(&path);
        set_ini_path(path.clone());
        let at = |id: &str, name: &str| PhoneInfo { id: id.into(), name: name.into(), host: "10.0.0.5".into(), port: 47100 };
        save_paired(&at("old", "Pixel"), "t1").unwrap();
        save_paired(&at("new", "pixel"), "t2").unwrap();
        save_paired(&at("x", "Other"), "t3").unwrap();
        let ids = || read_paired().into_iter().map(|(i, _)| i.id).collect::<Vec<_>>();
        assert_eq!(ids(), ["new", "x"]);
        forget("PIXEL").unwrap();
        assert_eq!(ids(), ["x"], "forgetting one leaves the others");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn messages() {
        assert_eq!(pair_name("LAPTOP"), "Total Commander (LAPTOP)");
        assert_eq!(pair_name(""), "Total Commander");
        assert_eq!(too_old_message(""), "Pocket Server on the phone is too old (version unknown): 2.0.2 or newer is needed.");
        assert_eq!(too_old_message("2.0.1"), "Pocket Server on the phone is too old (version 2.0.1): 2.0.2 or newer is needed.");
    }
}
