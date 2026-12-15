//! Opt-in LAN sharing (اشتراک‌گذاری در شبکه).
//!
//! A small HTTP server bound to all interfaces *only while sharing is
//! on*, off by default, never exposed beyond the LAN. When the
//! auto-stop option is on (the default) it stops by itself after
//! 30 minutes; with it off it stays on until stopped manually.
//! Every `/api/*` call needs the per-session
//! 6-digit PIN (`?pin=`); 5 wrong attempts from one IP lock it out for
//! 30 seconds. Plain HTTP on the LAN is a documented limitation (the
//! threat model is casual classmates, not attackers).
//!
//! Endpoints mirror the Python app's `web/server.py`, plus the mobile
//! sync endpoints its client speaks (`/api/sync-manifest`,
//! `/api/sync-upload`, `/api/sync-meta` — see `core/sync.rs`):
//!
//! - `GET /` — the phone browser client (single embedded page)
//! - `GET /api/manifest` — `{sha256: {name, size}}`
//! - `GET /api/search?q=&subject_id=&kind=&unclassified=` — paged rows + total
//! - `GET /api/subjects` — subject chips with counts + unclassified count
//! - `GET /api/file/<id>` — inline whitelist or download; `download=1` forces
//!   download, `Range` allows resume (206 / 416)
//! - `POST /api/upload?name=&kind=&lesson=&subject=` — raw body; kind/lesson
//!   are the uploader's explicit choice and stored, subject never is
//!   (it returns as `prefill`, the file lands in «بدون درس»)
//! - `GET /api/sync-manifest`, `POST /api/sync-upload`, `POST /api/sync-meta`
//!
//! API answers always carry `Cache-Control: no-store` with an exact
//! Content-Length (the keep-alive invariant: a phone reuses one
//! connection for a whole browse-download-upload round).

use rusqlite::params;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::core::db;
use crate::core::library::{is_plain_stored_name, Library};
use crate::core::normalize::{latin_digits, match_key};
use crate::core::search;
use crate::core::sync::{self, SyncMeta};

const MAX_UPLOAD: usize = 200 * 1024 * 1024;
const MAX_SYNC_META: usize = 1024 * 1024;
const MAX_FAILS: usize = 5;
const MAX_GLOBAL_FAILS: usize = 20;
const LOCKOUT: Duration = Duration::from_secs(30);
const MAX_HANDLERS: usize = 8;
const STREAM_CHUNK: usize = 16 * 1024;
const SHARE_TTL: Duration = Duration::from_secs(30 * 60);
const SEARCH_LIMIT: i64 = 300;

const BLOCKED_UPLOAD_EXTS: &[&str] = &[
    ".exe", ".dll", ".sys", ".drv", ".com", ".scr", ".cpl", ".ocx", ".bat", ".cmd", ".ps1",
    ".psm1", ".psd1", ".vbs", ".vbe", ".js", ".jse", ".wsf", ".wsh", ".hta", ".msi", ".msp",
    ".msm", ".apk", ".appx", ".appxbundle", ".msix", ".msixbundle", ".gadget", ".jar", ".py",
    ".pyw", ".pyc", ".sh", ".bash", ".zsh", ".pl", ".rb", ".php", ".reg", ".inf", ".lnk",
    ".pif", ".application", ".scf", ".sct",
];

// Extensions served inline (the phone browser shows them in place),
// with a fixed Content-Type — never guessed from thelocal registry.
const INLINE_TYPES: [(&str, &str); 6] = [
    (".pdf", "application/pdf"),
    (".png", "image/png"),
    (".jpg", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".gif", "image/gif"),
    (".txt", "text/plain; charset=utf-8"),
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanInfo {
    pub running: bool,
    pub pin: String,
    pub port: u16,
    pub urls: Vec<String>,
    pub qr_svg: String,
    /// Whether the 30-minute auto-stop is armed for this session.
    pub auto_stop: bool,
    /// Unix seconds when the 30-minute auto-stop fires; null while off
    /// or when `auto_stop` is false, so the UI can count down instead
    /// of just saying "on".
    pub expires_at: Option<u64>,
}

struct Inner {
    running: bool,
    pin: String,
    port: u16,
    root: PathBuf,
    failures: HashMap<String, Vec<Instant>>,
    global_failures: Vec<Instant>,
    global_lockout_until: Option<Instant>,
    /// When the auto-stop fires; `None` while off or when the
    /// auto-stop option is disabled for this session.
    deadline: Option<Instant>,
    stop: Option<Arc<AtomicBool>>,
}

impl Default for Inner {
    fn default() -> Self {
        Inner {
            running: false,
            pin: String::new(),
            port: 0,
            root: PathBuf::new(),
            failures: HashMap::new(),
            global_failures: Vec::new(),
            global_lockout_until: None,
            deadline: None,
            stop: None,
        }
    }
}

#[derive(Default)]
pub struct LanShared {
    inner: Arc<Mutex<Inner>>,
}

static PIN_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Mix clock nanoseconds, the process id, and a process-wide counter
/// into one value. Used only when the OS random source is not
/// reachable; the counter keeps back-to-back draws apart even on a
/// coarse clock.
fn fallback_random_u64() -> u64 {
    let counter = PIN_COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let mut x = nanos
        ^ ((std::process::id() as u64) << 32)
        ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    x
}

/// Fill `buf` from the OS random source. Returns false when no OS
/// source answered, leaving the caller on the fallback above.
#[cfg(not(windows))]
fn os_random_bytes(buf: &mut [u8]) -> bool {
    match std::fs::File::open("/dev/urandom") {
        Ok(mut file) => file.read_exact(buf).is_ok(),
        Err(_) => false,
    }
}

#[cfg(windows)]
fn os_random_bytes(buf: &mut [u8]) -> bool {
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(
            alg: *mut std::ffi::c_void,
            buffer: *mut u8,
            length: u32,
            flags: u32,
        ) -> i32;
    }
    // NTSTATUS 0 is success; flag 0x2 picks the system-preferred
    // random generator with a null algorithm handle.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            0x0000_0002,
        )
    };
    status == 0
}

fn gen_pin() -> String {
    let mut buf = [0u8; 8];
    let v = if os_random_bytes(&mut buf) {
        u64::from_le_bytes(buf)
    } else {
        fallback_random_u64()
    };
    format!("{:06}", v % 1_000_000)
}

/// One session's liveness handle, handed to each handler thread so
/// checks read the same running flag, deadline, and stop flag from
/// any point of a request.
#[derive(Clone)]
struct LiveGate {
    inner: Arc<Mutex<Inner>>,
    stop: Arc<AtomicBool>,
}

impl LiveGate {
    fn new(inner: Arc<Mutex<Inner>>, stop: Arc<AtomicBool>) -> Self {
        LiveGate { inner, stop }
    }

    fn is_live(&self) -> bool {
        session_live(&self.inner, &self.stop)
    }
}

/// Body reader for streamed files: each read re-checks the gate, so
/// a stop or an expired deadline ends the body instead of letting
/// the rest of the file go out.
struct GateReader<R> {
    inner: R,
    gate: LiveGate,
}

impl<R: Read> Read for GateReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.gate.is_live() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "sharing stopped",
            ));
        }
        let end = buf.len().min(STREAM_CHUNK);
        self.inner.read(&mut buf[..end])
    }
}

fn expire_locked(g: &mut Inner) {
    g.running = false;
    g.deadline = None;
    if let Some(flag) = &g.stop {
        flag.store(true, Ordering::SeqCst);
    }
    g.stop = None;
}

/// True only while the session runs and its deadline has not passed.
/// An expired deadline ends the session in place, whatever traffic
/// is in flight.
fn session_live(inner: &Arc<Mutex<Inner>>, stop: &Arc<AtomicBool>) -> bool {
    if stop.load(Ordering::SeqCst) {
        return false;
    }
    let mut g = inner.lock().unwrap();
    if !g.running {
        return false;
    }
    if let Some(deadline) = g.deadline {
        if Instant::now() >= deadline {
            expire_locked(&mut g);
            return false;
        }
    }
    true
}

/// Fixed bound on concurrent handler threads. The accept loop waits
/// for a slot (queued excess waits in the listener backlog) instead
/// of growing one thread per request.
struct HandlerSemaphore {
    active: Mutex<usize>,
    freed: Condvar,
    max: usize,
}

struct HandlerPermit {
    sem: Arc<HandlerSemaphore>,
}

impl HandlerSemaphore {
    fn new(max: usize) -> Self {
        HandlerSemaphore {
            active: Mutex::new(0),
            freed: Condvar::new(),
            max,
        }
    }

    #[cfg(test)]
    fn try_acquire(self: &Arc<Self>) -> Option<HandlerPermit> {
        let mut active = self.active.lock().unwrap();
        if *active >= self.max {
            return None;
        }
        *active += 1;
        Some(HandlerPermit { sem: self.clone() })
    }

    fn acquire(
        self: &Arc<Self>,
        inner: &Arc<Mutex<Inner>>,
        stop: &Arc<AtomicBool>,
    ) -> Option<HandlerPermit> {
        loop {
            if !session_live(inner, stop) {
                return None;
            }
            let mut active = self.active.lock().unwrap();
            if *active < self.max {
                *active += 1;
                return Some(HandlerPermit {
                    sem: self.clone(),
                });
            }
            let _ = self
                .freed
                .wait_timeout(active, Duration::from_millis(50))
                .unwrap();
        }
    }
}

impl Drop for HandlerPermit {
    fn drop(&mut self) {
        let mut active = self.sem.active.lock().unwrap();
        *active = active.saturating_sub(1);
        self.sem.freed.notify_one();
    }
}

fn local_ips() -> Vec<String> {
    let mut ips = vec!["127.0.0.1".to_string()];
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                let ip = addr.ip().to_string();
                if !ips.contains(&ip) {
                    ips.insert(0, ip);
                }
            }
        }
    }
    ips
}

fn urls_for(port: u16) -> Vec<String> {
    local_ips()
        .iter()
        .map(|ip| format!("http://{ip}:{port}/"))
        .collect()
}

fn make_qr(url: &str) -> String {
    match qrcode::QrCode::new(url.as_bytes()) {
        Ok(code) => code.render::<qrcode::render::svg::Color>().build(),
        Err(_) => String::new(),
    }
}

fn info_locked(g: &Inner) -> LanInfo {
    let urls = if g.running { urls_for(g.port) } else { Vec::new() };
    let qr_svg = if g.running {
        urls.first().map(|u| make_qr(u)).unwrap_or_default()
    } else {
        String::new()
    };
    let expires_at = if g.running {
        g.deadline.and_then(|deadline| {
            let now_unix = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_secs();
            let now = Instant::now();
            let remaining = if deadline > now {
                deadline.duration_since(now).as_secs()
            } else {
                0
            };
            Some(now_unix + remaining)
        })
    } else {
        None
    };
    LanInfo {
        running: g.running,
        pin: g.pin.clone(),
        port: g.port,
        urls,
        qr_svg,
        auto_stop: g.deadline.is_some(),
        expires_at,
    }
}

/// Start sharing on the configured library root. A fresh PIN is
/// generated per start; starting while already running is a no-op
/// that returns the current info. When `auto_stop` is true the
/// session stops by itself after 30 minutes; when false it stays
/// on until [`stop`] is called.
pub fn start(shared: &LanShared, root: PathBuf, auto_stop: bool) -> Result<LanInfo, String> {
    let mut g = shared.inner.lock().unwrap();
    if g.running {
        return Ok(info_locked(&g));
    }
    // Learn an ephemeral port from a throwaway std listener first
    // (tiny_http does not expose its bound port).
    let listener = std::net::TcpListener::bind(("0.0.0.0", 0))
        .map_err(|e| format!("خطا در روشن کردن اشتراک‌گذاری: {e}"))?;
    let port = listener
        .local_addr()
        .map(|a| a.port())
        .map_err(|e| format!("خطا در روشن کردن اشتراک‌گذاری: {e}"))?;
    drop(listener);
    let server = Server::http(("0.0.0.0", port))
        .map_err(|e| format!("خطا در روشن کردن اشتراک‌گذاری: {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    g.running = true;
    g.pin = gen_pin();
    g.port = port;
    g.root = root;
    g.failures.clear();
    g.global_failures.clear();
    g.global_lockout_until = None;
    g.deadline = if auto_stop {
        Some(Instant::now() + SHARE_TTL)
    } else {
        None
    };
    g.stop = Some(stop.clone());
    let inner = shared.inner.clone();
    std::thread::spawn(move || serve_loop(server, inner, stop));
    Ok(info_locked(&g))
}

pub fn stop(shared: &LanShared) -> LanInfo {
    let mut g = shared.inner.lock().unwrap();
    if let Some(flag) = &g.stop {
        flag.store(true, Ordering::SeqCst);
    }
    g.running = false;
    g.deadline = None;
    g.stop = None;
    info_locked(&g)
}

/// Turn the 30-minute auto-stop on or off for the running session,
/// without restarting the server (PIN and port stay the same).
/// Turning it on arms a fresh 30-minute deadline from now; setting
/// the value it already has leaves the current deadline untouched.
pub fn set_auto_stop(shared: &LanShared, auto_stop: bool) -> LanInfo {
    let mut g = shared.inner.lock().unwrap();
    if g.running {
        let armed = g.deadline.is_some();
        if auto_stop && !armed {
            g.deadline = Some(Instant::now() + SHARE_TTL);
        } else if !auto_stop && armed {
            g.deadline = None;
        }
    }
    info_locked(&g)
}

pub fn status(shared: &LanShared) -> LanInfo {
    let g = shared.inner.lock().unwrap();
    info_locked(&g)
}

fn serve_loop(server: Server, inner: Arc<Mutex<Inner>>, stop: Arc<AtomicBool>) {
    let semaphore = Arc::new(HandlerSemaphore::new(MAX_HANDLERS));
    loop {
        match server.recv_timeout(Duration::from_millis(200)) {
            Ok(Some(req)) => {
                if !session_live(&inner, &stop) {
                    break;
                }
                let Some(permit) = semaphore.acquire(&inner, &stop) else {
                    break;
                };
                let inner2 = inner.clone();
                let stop2 = stop.clone();
                std::thread::spawn(move || {
                    let _permit = permit;
                    handle(req, inner2, stop2);
                });
            }
            Ok(None) => {
                if !session_live(&inner, &stop) {
                    break;
                }
            }
            Err(_) => break,
        }
        if stop.load(Ordering::SeqCst) {
            break;
        }
    }
}

// --- request plumbing ---------------------------------------------------------

fn pct_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(qs: &str) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    if qs.is_empty() {
        return map;
    }
    for pair in qs.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        map.entry(pct_decode(k)).or_default().push(pct_decode(v));
    }
    map
}

fn param(params: &HashMap<String, Vec<String>>, key: &str) -> Option<String> {
    params.get(key).and_then(|vs| vs.first()).cloned()
}

fn flag_param(params: &HashMap<String, Vec<String>>, key: &str) -> bool {
    match param(params, key) {
        Some(v) => matches!(v.to_lowercase().as_str(), "1" | "true"),
        None => false,
    }
}

/// Persian/Latin digits only, SQLite-range safe (port of `_safe_pos_int`).
fn parse_pos_int(raw: &str) -> Option<i64> {
    let digits = latin_digits(raw);
    let digits = digits.trim();
    if digits.is_empty() || digits.len() > 19 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse::<i64>().ok()
}

fn int_param(params: &HashMap<String, Vec<String>>, key: &str) -> Option<i64> {
    let raw = param(params, key)?;
    parse_pos_int(&raw)
}

fn header(req: &Request, name: &str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.to_string().eq_ignore_ascii_case(name))
        .map(|h| h.value.to_string())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn send_bytes(
    req: Request,
    gate: &LiveGate,
    code: u16,
    data: Vec<u8>,
    ctype: &str,
    cache: Option<&str>,
) {
    if !gate.is_live() {
        return;
    }
    let mut resp = Response::from_data(data).with_status_code(code);
    if let Ok(h) = Header::from_bytes(&b"Content-Type"[..], ctype.as_bytes()) {
        resp = resp.with_header(h);
    }
    if let Some(c) = cache {
        if let Ok(h) = Header::from_bytes(&b"Cache-Control"[..], c.as_bytes()) {
            resp = resp.with_header(h);
        }
    }
    let _ = req.respond(resp);
}

fn send_text(req: Request, gate: &LiveGate, code: u16, text: &str) {
    send_bytes(req, gate, code, text.as_bytes().to_vec(), "text/plain", None);
}

fn send_json(req: Request, gate: &LiveGate, code: u16, value: &serde_json::Value) {
    let body = serde_json::to_string(value).unwrap_or_default().into_bytes();
    send_bytes(
        req,
        gate,
        code,
        body,
        "application/json; charset=utf-8",
        Some("no-store"),
    );
}

fn send_error(req: Request, gate: &LiveGate, code: u16, error: &str) {
    send_json(req, gate, code, &serde_json::json!({ "error": error }));
}

enum PinVerdict {
    Ok,
    Wrong,
    Locked,
}

fn check_pin(inner: &Arc<Mutex<Inner>>, ip: &str, given: &str) -> PinVerdict {
    let mut g = inner.lock().unwrap();
    let now = Instant::now();
    // Session-wide budget in addition to the per-address one: wrong
    // guesses spread across addresses still trip a lockout.
    g.global_failures
        .retain(|t| now.duration_since(*t) < LOCKOUT);
    if let Some(until) = g.global_lockout_until {
        if now < until {
            return PinVerdict::Locked;
        }
        g.global_lockout_until = None;
    }
    if g.global_failures.len() >= MAX_GLOBAL_FAILS {
        g.global_lockout_until = Some(now + LOCKOUT);
        return PinVerdict::Locked;
    }
    let per_ip_locked = {
        let fails = g.failures.entry(ip.to_string()).or_default();
        fails.retain(|t| now.duration_since(*t) < LOCKOUT);
        fails.len() >= MAX_FAILS
    };
    if per_ip_locked {
        return PinVerdict::Locked;
    }
    // Compare as bytes: any percent-decoded oddity is simply a wrong PIN.
    let given_bytes: Vec<u8> = given.bytes().filter(|b| b.is_ascii()).collect();
    if constant_time_eq(&given_bytes, g.pin.as_bytes()) {
        g.failures.remove(ip);
        PinVerdict::Ok
    } else {
        g.global_failures.push(now);
        let global_tripped = g.global_failures.len() >= MAX_GLOBAL_FAILS;
        if global_tripped {
            g.global_lockout_until = Some(now + LOCKOUT);
        }
        let fails = g.failures.entry(ip.to_string()).or_default();
        fails.push(now);
        if global_tripped || fails.len() >= MAX_FAILS {
            PinVerdict::Locked
        } else {
            PinVerdict::Wrong
        }
    }
}

/// Gate for `/api/*`: checks the PIN exactly once (recording failures
/// for the lockout) and answers 403 itself on rejection, returning the
/// request only when the PIN is accepted.
fn pin_gate(
    req: Request,
    gate: &LiveGate,
    inner: &Arc<Mutex<Inner>>,
    params: &HashMap<String, Vec<String>>,
) -> Option<Request> {
    if !gate.is_live() {
        return None;
    }
    let ip = req
        .remote_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let given = param(params, "pin").unwrap_or_default();
    match check_pin(inner, &ip, &given) {
        PinVerdict::Ok => Some(req),
        PinVerdict::Wrong => {
            send_error(req, gate, 403, "pin");
            None
        }
        PinVerdict::Locked => {
            send_error(req, gate, 403, "lockout");
            None
        }
    }
}

fn root_of(inner: &Arc<Mutex<Inner>>) -> PathBuf {
    inner.lock().unwrap().root.clone()
}

fn open_lib(root: &Path) -> Result<(Library, rusqlite::Connection), String> {
    let lib = Library::new(root.to_path_buf());
    // Serving paths open an existing catalog only: a folder without
    // one errors instead of gaining a fresh empty library.
    // Opening alone does not refresh availability flags; endpoints
    // that report them refresh explicitly (the sync manifest) or
    // for their own result rows (search).
    let conn = lib.connect_existing()?;
    Ok((lib, conn))
}

/// Refresh the availability flag for just the rows a search is
/// about to return: stat each returned row's stored file and
/// persist only stale flags. Rows outside the result keep their
/// stored flags until a listing refreshes them.
fn refresh_search_availability(
    lib: &Library,
    conn: &rusqlite::Connection,
    rows: &mut [search::SearchRow],
) {
    let files_dir = lib.root().join("files");
    for row in rows.iter_mut() {
        let stored_name: Option<String> = conn
            .query_row(
                "SELECT stored_name FROM files WHERE id = ?1",
                params![row.id],
                |r| r.get(0),
            )
            .ok();
        let Some(stored_name) = stored_name else {
            continue;
        };
        let present = is_plain_stored_name(&stored_name)
            && files_dir.join(&stored_name).is_file();
        if present != row.available {
            row.available = present;
            let _ = conn.execute(
                "UPDATE files SET available = ?1 WHERE id = ?2",
                params![if present { 1 } else { 0 }, row.id],
            );
        }
    }
}

fn handle(req: Request, inner: Arc<Mutex<Inner>>, stop: Arc<AtomicBool>) {
    let gate = LiveGate::new(inner.clone(), stop);
    if !gate.is_live() {
        return;
    }
    let url = req.url().to_string();
    let (path, query_str) = match url.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (url.clone(), String::new()),
    };
    let params = parse_query(&query_str);

    match req.method() {
        Method::Get => handle_get(req, &path, &params, &inner, &gate),
        Method::Post => handle_post(req, &path, &params, &inner, &gate),
        _ => send_text(req, &gate, 404, "not found"),
    }
}

fn handle_get(
    req: Request,
    path: &str,
    params: &HashMap<String, Vec<String>>,
    inner: &Arc<Mutex<Inner>>,
    gate: &LiveGate,
) {
    match path {
        "/" | "/index.html" => {
            send_bytes(
                req,
                gate,
                200,
                CLIENT_HTML.as_bytes().to_vec(),
                "text/html; charset=utf-8",
                Some("no-store"),
            );
        }
        "/favicon.ico" => {
            send_bytes(req, gate, 200, FAVICON_SVG.as_bytes().to_vec(), "image/svg+xml", None);
        }
        "/manifest.webmanifest" => {
            send_bytes(
                req,
                gate,
                200,
                WEBMANIFEST.as_bytes().to_vec(),
                "application/manifest+json",
                Some("public, max-age=3600"),
            );
        }
        "/api/manifest" => {
            let Some(req) = pin_gate(req, gate, inner, params) else {
                return;
            };
            let root = root_of(inner);
            match open_lib(&root) {
                Ok((_, conn)) => match sync::catalog_manifest(&conn) {
                    Ok(v) => send_json(req, gate, 200, &v),
                    Err(_) => send_error(req, gate, 500, "db"),
                },
                Err(_) => send_error(req, gate, 500, "db"),
            }
        }
        "/api/sync-manifest" => {
            let Some(req) = pin_gate(req, gate, inner, params) else {
                return;
            };
            let root = root_of(inner);
            match open_lib(&root) {
                Ok((lib, conn)) => {
                    // This endpoint reports availability for every
                    // row and stats every stored file in any case,
                    // so refresh the flags explicitly here instead
                    // of paying for the pass on every open.
                    match lib
                        .reconcile_available(&conn)
                        .and_then(|()| sync::sync_manifest(&conn, &lib))
                    {
                        Ok(v) => send_json(req, gate, 200, &v),
                        Err(_) => send_error(req, gate, 500, "db"),
                    }
                }
                Err(_) => send_error(req, gate, 500, "db"),
            }
        }
        "/api/subjects" => {
            let Some(req) = pin_gate(req, gate, inner, params) else {
                return;
            };
            let root = root_of(inner);
            match open_lib(&root) {
                Ok((_, conn)) => {
                    let rows = conn
                        .prepare(
                            "SELECT s.id, s.name, COUNT(f.id) FROM subjects s \
                             LEFT JOIN files f ON f.subject_id = s.id \
                             GROUP BY s.id ORDER BY s.name",
                        )
                        .and_then(|mut stmt| {
                            stmt.query_map([], |r| {
                                Ok((
                                    r.get::<_, i64>(0)?,
                                    r.get::<_, String>(1)?,
                                    r.get::<_, i64>(2)?,
                                ))
                            })?
                            .collect::<Result<Vec<_>, _>>()
                        });
                    match (rows, search::unclassified_count(&conn)) {
                        (Ok(rows), Ok(unclassified)) => {
                            let subjects: Vec<serde_json::Value> = rows
                                .into_iter()
                                .map(|(id, name, count)| {
                                    serde_json::json!({"id": id, "name": name, "count": count})
                                })
                                .collect();
                            send_json(
                                req,
                                gate,
                                200,
                                &serde_json::json!({
                                    "subjects": subjects,
                                    "unclassified": unclassified,
                                }),
                            );
                        }
                        _ => send_error(req, gate, 500, "db"),
                    }
                }
                Err(_) => send_error(req, gate, 500, "db"),
            }
        }
        "/api/search" => {
            let Some(req) = pin_gate(req, gate, inner, params) else {
                return;
            };
            let root = root_of(inner);
            match open_lib(&root) {
                Ok((lib, conn)) => {
                    let q = param(params, "q").unwrap_or_default();
                    let subject_id = int_param(params, "subject_id");
                    let kind = param(params, "kind").filter(|k| !k.is_empty());
                    let unclassified = flag_param(params, "unclassified");
                    let rows = search::search(
                        &conn,
                        &q,
                        subject_id,
                        kind.as_deref(),
                        unclassified,
                        SEARCH_LIMIT,
                    )
                    .map(|mut found| {
                        refresh_search_availability(&lib, &conn, &mut found);
                        found
                    });
                    let total = search::search_total(
                        &conn,
                        &q,
                        subject_id,
                        kind.as_deref(),
                        unclassified,
                    );
                    match (rows, total) {
                        (Ok(rows), Ok(total)) => {
                            let truncated = total > rows.len() as i64;
                            let files: Vec<serde_json::Value> = rows
                                .into_iter()
                                .map(|r| {
                                    serde_json::json!({
                                        "id": r.id,
                                        "name": r.name,
                                        "subject": r.subject,
                                        "chapter": r.chapter,
                                        "lesson": r.lesson,
                                        "kind": r.kind,
                                        "size": r.size,
                                        "available": r.available,
                                    })
                                })
                                .collect();
                            send_json(
                                req,
                                gate,
                                200,
                                &serde_json::json!({
                                    "files": files,
                                    "total": total,
                                    "truncated": truncated,
                                }),
                            );
                        }
                        _ => send_error(req, gate, 500, "db"),
                    }
                }
                Err(_) => send_error(req, gate, 500, "db"),
            }
        }
        _ if path.starts_with("/api/file/") => {
            let Some(req) = pin_gate(req, gate, inner, params) else {
                return;
            };
            let root = root_of(inner);
            let file_id = path.rsplit('/').next().unwrap_or("");
            serve_file(req, &root, file_id, params, gate);
        }
        _ => send_text(req, gate, 404, "not found"),
    }
}

fn parse_range(header_value: &str, size: u64) -> Option<(u64, u64)> {
    if header_value.contains(',') || size == 0 {
        return None;
    }
    let rest = header_value.trim().strip_prefix("bytes=")?;
    let (first, last) = rest.split_once('-')?;
    if last.contains('-') {
        return None;
    }
    let digits_ok = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    if !digits_ok(first) || !digits_ok(last) {
        return None;
    }
    if first.is_empty() && last.is_empty() {
        return None;
    }
    // Checked u64 parsing: a number past u64::MAX fails instead of
    // wrapping into a plausible-looking slice.
    let parse_num = |s: &str| -> Option<u64> { s.parse::<u64>().ok() };
    let (start, end): (u64, u64) = if first.is_empty() {
        let n = parse_num(last)?;
        if n == 0 {
            return None;
        }
        (size.saturating_sub(n), size - 1)
    } else if last.is_empty() {
        (parse_num(first)?, size - 1)
    } else {
        let s = parse_num(first)?;
        let e = parse_num(last)?;
        if e < s {
            return None;
        }
        (s, e)
    };
    if start >= size {
        return None;
    }
    Some((start, end.min(size - 1)))
}

fn pct_encode_segment(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn apply_headers<R: Read>(mut resp: Response<R>, headers: Vec<Header>) -> Response<R> {
    for h in headers {
        resp = resp.with_header(h);
    }
    resp
}

fn serve_file(
    req: Request,
    root: &Path,
    file_id: &str,
    params: &HashMap<String, Vec<String>>,
    gate: &LiveGate,
) {
    if !gate.is_live() {
        return;
    }
    let Some(id) = parse_pos_int(file_id) else {
        return send_error(req, gate, 400, "id");
    };
    let Ok((lib, conn)) = open_lib(root) else {
        return send_error(req, gate, 500, "db");
    };
    let row = conn
        .query_row(
            "SELECT stored_name, original_name FROM files WHERE id = ?1",
            params![id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .ok();
    let Some((stored_name, original_name)) = row else {
        return send_error(req, gate, 404, "not found");
    };
    if !is_plain_stored_name(&stored_name) {
        return send_error(req, gate, 404, "file missing");
    }
    let path = lib.root().join("files").join(&stored_name);
    let Ok(metadata) = std::fs::metadata(&path) else {
        return send_error(req, gate, 404, "file missing");
    };
    if !metadata.is_file() {
        return send_error(req, gate, 404, "file missing");
    }
    let size = metadata.len();

    let mut start: u64 = 0;
    let mut end: u64 = size.saturating_sub(1);
    let mut status: u16 = 200;
    if let Some(range_header) = header(&req, "Range") {
        match parse_range(&range_header, size) {
            Some((s, e)) => {
                start = s;
                end = e;
                status = 206;
            }
            None => {
                if !gate.is_live() {
                    return;
                }
                let mut resp = Response::empty(416);
                if let Ok(h) = Header::from_bytes(
                    &b"Content-Range"[..],
                    format!("bytes */{size}").as_bytes(),
                ) {
                    resp = resp.with_header(h);
                }
                if let Ok(h) = Header::from_bytes(&b"Content-Length"[..], &b"0"[..]) {
                    resp = resp.with_header(h);
                }
                let _ = req.respond(resp);
                return;
            }
        }
    }
    let length: u64 = if size == 0 { 0 } else { end - start + 1 };

    let ext = original_name
        .rsplit('.')
        .next()
        .filter(|_| original_name.contains('.'))
        .map(|e| format!(".{}", e.to_lowercase()))
        .unwrap_or_default();
    let ctype = INLINE_TYPES
        .iter()
        .find(|(suffix, _)| *suffix == ext)
        .map(|(_, t)| *t)
        .unwrap_or("application/octet-stream");
    let whitelisted = INLINE_TYPES.iter().any(|(_, t)| *t == ctype);
    let disposition = if flag_param(params, "download") {
        "attachment"
    } else if flag_param(params, "inline") && whitelisted {
        "inline"
    } else if whitelisted {
        "inline"
    } else {
        "attachment"
    };

    let Ok(mut file) = std::fs::File::open(&path) else {
        return send_error(req, gate, 404, "file missing");
    };
    if file.seek(SeekFrom::Start(start)).is_err() {
        return send_error(req, gate, 500, "db");
    }

    let mut headers: Vec<Header> = Vec::new();
    let mut push_header = |name: &[u8], value: &[u8]| {
        if let Ok(h) = Header::from_bytes(name, value) {
            headers.push(h);
        }
    };
    push_header(&b"Content-Type"[..], ctype.as_bytes());
    let disposition_value =
        format!("{disposition}; filename*=UTF-8''{}", pct_encode_segment(&original_name));
    push_header(
        &b"Content-Disposition"[..],
        disposition_value.as_bytes(),
    );
    push_header(&b"Accept-Ranges"[..], &b"bytes"[..]);
    if status == 206 {
        let range_value = format!("bytes {start}-{end}/{size}");
        push_header(&b"Content-Range"[..], range_value.as_bytes());
    }

    // Stream the slice (full file or range) from disk, never loading
    // it whole: the reader re-checks the gate per chunk, so a stop
    // or an expired deadline ends the body mid-flight.
    if !gate.is_live() {
        return;
    }
    let reader = GateReader {
        inner: file.take(length),
        gate: gate.clone(),
    };
    let data_len = Some(usize::try_from(length).unwrap_or(usize::MAX));
    let resp = apply_headers(
        Response::empty(status).with_data(reader, data_len),
        headers,
    );
    let _ = req.respond(resp);
}

fn handle_post(
    req: Request,
    path: &str,
    params: &HashMap<String, Vec<String>>,
    inner: &Arc<Mutex<Inner>>,
    gate: &LiveGate,
) {
    match path {
        "/api/upload" => {
            let Some(req) = pin_gate(req, gate, inner, params) else {
                return;
            };
            let root = root_of(inner);
            handle_browser_upload(req, &root, params, gate);
        }
        "/api/sync-upload" => {
            let Some(req) = pin_gate(req, gate, inner, params) else {
                return;
            };
            let root = root_of(inner);
            handle_sync_upload(req, &root, params, gate);
        }
        "/api/sync-meta" => {
            let Some(req) = pin_gate(req, gate, inner, params) else {
                return;
            };
            let root = root_of(inner);
            handle_sync_meta(req, &root, gate);
        }
        _ => send_text(req, gate, 404, "not found"),
    }
}

fn upload_basename(name: &str) -> String {
    let cleaned: String = name
        .split(['/', '\\'])
        .last()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let base = cleaned.trim().to_string();
    if base.is_empty() {
        "upload.bin".to_string()
    } else {
        base
    }
}

/// The on-disk name for a staged upload. The sender's name with the
/// characters the local filesystem cannot hold (Windows-reserved or
/// control characters) replaced, and no trailing dots/spaces — the
/// catalog row still gets the exact sender name afterwards (see
/// `set_original_name`), this only shapes the temp file.
fn staging_file_name(name: &str) -> String {
    let replaced: String = upload_basename(name)
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = replaced.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        "upload.bin".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Unique staging path for one upload: a fresh directory per upload
/// holding the file under its (filesystem-safe) sender name, so the
/// import sees the real name — not a generated temp name.
fn staging_path(name: &str, unique: u64) -> PathBuf {
    std::env::temp_dir()
        .join(format!("darspack-upload-{}-{unique}", std::process::id()))
        .join(staging_file_name(name))
}

/// Remove a staged upload file and its staging directory.
fn remove_stage(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let Some(dir) = path.parent() {
        let ours = dir
            .file_name()
            .map(|n| n.to_string_lossy().starts_with("darspack-upload-"))
            .unwrap_or(false);
        if ours {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Store the sender's exact original name on the imported row. The
/// staging file's on-disk name is filesystem-safe but may differ in
/// reserved characters; the catalog name must be the sender's, byte
/// for byte (mirrors the Python server's `display_name` on import).
fn set_original_name(conn: &rusqlite::Connection, file_id: i64, name: &str) {
    let _ = conn.execute(
        "UPDATE files SET original_name = ?1, name_norm = ?2 WHERE id = ?3",
        params![name, match_key(name), file_id],
    );
}

fn extension_of(name: &str) -> String {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot..].to_lowercase(),
        _ => String::new(),
    }
}

fn stage_upload(
    req: &mut Request,
    name: &str,
    declared_len: usize,
    gate: &LiveGate,
) -> Result<(PathBuf, String), String> {
    use std::sync::atomic::AtomicU64;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp = staging_path(name, n);
    if let Some(dir) = tmp.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut out = match std::fs::File::create(&tmp) {
        Ok(f) => f,
        Err(e) => {
            remove_stage(&tmp);
            return Err(e.to_string());
        }
    };
    let mut hasher = Sha256::new();
    let mut written: usize = 0;
    let reader = req.as_reader();
    let mut buffer = [0u8; 64 * 1024];
    let result = loop {
        if !gate.is_live() {
            break Err("stopped".to_string());
        }
        match reader.read(&mut buffer) {
            Ok(0) => break Ok(()),
            Ok(read) => {
                hasher.update(&buffer[..read]);
                if out.write_all(&buffer[..read]).is_err() {
                    break Err("space".to_string());
                }
                written += read;
            }
            Err(_) => break Err("incomplete".to_string()),
        }
    };
    match result {
        Ok(()) if written == declared_len => {
            let digest = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            Ok((tmp, digest))
        }
        Ok(()) => {
            remove_stage(&tmp);
            Err("incomplete".to_string())
        }
        Err(e) => {
            remove_stage(&tmp);
            Err(e)
        }
    }
}

fn content_length(req: &Request) -> Option<usize> {
    let raw = header(req, "Content-Length")?;
    raw.trim().parse::<usize>().ok()
}

fn duplicate_message(name: &str, existing: &str) -> String {
    format!("«{name}» تکرارِ «{existing}» است")
}

fn handle_browser_upload(
    mut req: Request,
    root: &Path,
    params: &HashMap<String, Vec<String>>,
    gate: &LiveGate,
) {
    let name = upload_basename(&param(params, "name").unwrap_or_default());
    if BLOCKED_UPLOAD_EXTS.contains(&extension_of(&name).as_str()) {
        return send_error(req, gate, 415, "type");
    }
    let Some(length) = content_length(&req) else {
        return send_error(req, gate, 413, "size");
    };
    if length == 0 || length > MAX_UPLOAD {
        return send_error(req, gate, 413, "size");
    }
    let kind_hint = param(params, "kind").filter(|k| !k.is_empty());
    let resolved_kind = match &kind_hint {
        Some(k) => match db::resolve_kind(k) {
            Some(r) => Some(r.to_string()),
            None => return send_error(req, gate, 400, "kind"),
        },
        None => None,
    };
    let lesson_hint = int_param(params, "lesson").filter(|n| *n > 0);
    let subject_hint = param(params, "subject").filter(|s| !s.is_empty());

    let (tmp_path, _digest) = match stage_upload(&mut req, &name, length, gate) {
        Ok(v) => v,
        Err(e) if e == "incomplete" || e == "stopped" => {
            return send_error(req, gate, 400, "incomplete")
        }
        Err(_) => return send_error(req, gate, 507, "space"),
    };

    let lib = Library::new(root.to_path_buf());
    let mut conn = match lib.connect() {
        Ok(c) => c,
        Err(_) => {
            remove_stage(&tmp_path);
            return send_error(req, gate, 500, "db");
        }
    };
    let report = lib.import_paths(
        &mut conn,
        &[tmp_path.to_string_lossy().into_owned()],
        None,
        false,
        false,
    );
    remove_stage(&tmp_path);
    let report = match report {
        Ok(r) => r,
        Err(_) => return send_error(req, gate, 500, "import"),
    };

    let (status, message) = if let Some(imported) = report.imported.first() {
        set_original_name(&conn, imported.file_id, &name);
        if let Some(kind) = &resolved_kind {
            let _ = conn.execute(
                "UPDATE files SET kind = ?1 WHERE id = ?2",
                params![kind, imported.file_id],
            );
        }
        if let Some(lesson) = lesson_hint {
            let _ = conn.execute(
                "UPDATE files SET lesson = ?1 WHERE id = ?2",
                params![lesson, imported.file_id],
            );
        }
        ("imported", format!("«{name}» افزوده شد"))
    } else if let Some(skipped) = report.skipped.first() {
        (
            "duplicate",
            duplicate_message(&name, &skipped.duplicate_of),
        )
    } else {
        return send_error(req, gate, 500, "import");
    };

    let _ = db::log(&conn, "web_upload", &name);
    let mut reply = serde_json::json!({ "status": status, "message": message });
    if let Some(subject) = &subject_hint {
        reply["prefill"] = serde_json::json!({ "subject": subject, "tags": [] });
    }
    send_json(req, gate, 200, &reply);
}

fn handle_sync_upload(
    mut req: Request,
    root: &Path,
    params: &HashMap<String, Vec<String>>,
    gate: &LiveGate,
) {
    let name = upload_basename(&param(params, "name").unwrap_or_default());
    if BLOCKED_UPLOAD_EXTS.contains(&extension_of(&name).as_str()) {
        return send_error(req, gate, 415, "type");
    }
    let Some(length) = content_length(&req) else {
        return send_error(req, gate, 413, "size");
    };
    if length == 0 || length > MAX_UPLOAD {
        return send_error(req, gate, 413, "size");
    }
    let expected_sha = param(params, "sha256")
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    let sha_valid = expected_sha.len() == 64
        && expected_sha
            .chars()
            .all(|c| c.is_ascii_hexdigit());
    if !sha_valid {
        return send_error(req, gate, 400, "sha");
    }

    let (tmp_path, computed_sha) = match stage_upload(&mut req, &name, length, gate) {
        Ok(v) => v,
        Err(e) if e == "incomplete" || e == "stopped" => {
            return send_error(req, gate, 400, "incomplete")
        }
        Err(_) => return send_error(req, gate, 507, "space"),
    };
    if computed_sha != expected_sha {
        remove_stage(&tmp_path);
        return send_error(req, gate, 400, "sha mismatch");
    }

    let meta = SyncMeta {
        subject: param(params, "subject").filter(|s| !s.trim().is_empty()),
        chapter: int_param(params, "chapter"),
        lesson: int_param(params, "lesson"),
        kind: param(params, "kind").filter(|k| !k.is_empty()),
        school_year: param(params, "school_year").filter(|s| !s.trim().is_empty()),
        note: param(params, "note").filter(|n| !n.is_empty()),
        tags: params
            .get("tag")
            .cloned()
            .unwrap_or_default(),
    };

    let lib = Library::new(root.to_path_buf());
    let mut conn = match lib.connect() {
        Ok(c) => c,
        Err(_) => {
            remove_stage(&tmp_path);
            return send_error(req, gate, 500, "db");
        }
    };

    let existing_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM files WHERE sha256 = ?1",
            params![computed_sha],
            |r| r.get(0),
        )
        .unwrap_or(0);

    let (status, message, applied, conflicts, rows) = if existing_count == 0 {
        let report = lib.import_paths(
            &mut conn,
            &[tmp_path.to_string_lossy().into_owned()],
            None,
            false,
            false,
        );
        remove_stage(&tmp_path);
        match report {
            Ok(r) if !r.imported.is_empty() => {
                let file_id = r.imported[0].file_id;
                set_original_name(&conn, file_id, &name);
                // Same fill-blanks merge as the duplicate path: the
                // fresh row is blank, so the merge decides which
                // fields land, and only a successful merge reports
                // any of them as applied.
                match sync::apply_meta_fill_blanks(&mut conn, &computed_sha, &meta) {
                    Ok((_merged_rows, applied_fields, conflicts)) => (
                        "imported",
                        format!("«{name}» افزوده شد"),
                        applied_fields,
                        conflicts,
                        1usize,
                    ),
                    Err(_) => (
                        "imported",
                        format!("«{name}» افزوده شد"),
                        Vec::new(),
                        Vec::new(),
                        1usize,
                    ),
                }
            }
            Ok(r) if !r.skipped.is_empty() => {
                // Raced with a concurrent import of the same content.
                let dup = r.skipped[0].duplicate_of.clone();
                match sync::apply_meta_fill_blanks(&mut conn, &computed_sha, &meta) {
                    Ok((rows, applied, conflicts)) => {
                        ("duplicate", duplicate_message(&name, &dup), applied, conflicts, rows)
                    }
                    Err(_) => return send_error(req, gate, 500, "db"),
                }
            }
            _ => return send_error(req, gate, 500, "import"),
        }
    } else {
        remove_stage(&tmp_path);
        let existing_name: String = conn
            .query_row(
                "SELECT original_name FROM files WHERE sha256 = ?1 LIMIT 1",
                params![computed_sha],
                |r| r.get(0),
            )
            .unwrap_or_default();
        match sync::apply_meta_fill_blanks(&mut conn, &computed_sha, &meta) {
            Ok((rows, applied, conflicts)) => (
                "duplicate",
                duplicate_message(&name, &existing_name),
                applied,
                conflicts,
                rows,
            ),
            Err(_) => return send_error(req, gate, 500, "db"),
        }
    };

    send_json(
        req,
        gate,
        200,
        &serde_json::json!({
            "status": status,
            "message": message,
            "sha256": computed_sha,
            "meta_applied": applied,
            "meta_conflicts": conflicts,
            "rows": rows,
        }),
    );
}

fn handle_sync_meta(mut req: Request, root: &Path, gate: &LiveGate) {
    if !gate.is_live() {
        return;
    }
    let mut body: Vec<u8> = Vec::new();
    let read_result = {
        let reader = req.as_reader();
        let mut limited = reader.take(MAX_SYNC_META as u64 + 1);
        limited.read_to_end(&mut body)
    };
    if read_result.is_err() {
        return send_error(req, gate, 400, "incomplete");
    }
    if body.len() > MAX_SYNC_META {
        return send_error(req, gate, 413, "size");
    }
    let value: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return send_error(req, gate, 400, "sha"),
    };
    let sha = value
        .get("sha256")
        .and_then(|s| s.as_str())
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    let sha_valid = sha.len() == 64 && sha.chars().all(|c| c.is_ascii_hexdigit());
    if !sha_valid {
        return send_error(req, gate, 400, "sha");
    }
    let meta = SyncMeta {
        subject: value.get("subject").and_then(|s| s.as_str()).map(str::to_string),
        chapter: value.get("chapter").and_then(|s| s.as_i64()),
        lesson: value.get("lesson").and_then(|s| s.as_i64()),
        kind: value.get("kind").and_then(|s| s.as_str()).map(str::to_string),
        school_year: value
            .get("school_year")
            .and_then(|s| s.as_str())
            .map(str::to_string),
        note: value.get("note").and_then(|s| s.as_str()).map(str::to_string),
        tags: value
            .get("tags")
            .and_then(|t| t.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
    };

    let lib = Library::new(root.to_path_buf());
    let mut conn = match lib.connect() {
        Ok(c) => c,
        Err(_) => return send_error(req, gate, 500, "db"),
    };
    match sync::apply_meta_fill_blanks(&mut conn, &sha, &meta) {
        Ok((rows, applied, conflicts)) => send_json(
            req,
            gate,
            200,
            &serde_json::json!({
                "sha256": sha,
                "rows": rows,
                "applied": applied,
                "conflicts": conflicts,
            }),
        ),
        Err(_) => send_error(req, gate, 500, "db"),
    }
}

const FAVICON_SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 64 64'><rect width='64' height='64' rx='14' fill='#e0a83c'/></svg>";

const WEBMANIFEST: &str = r##"{"name":"درس‌پک","short_name":"درس‌پک","display":"standalone","start_url":"/","background_color":"#0b0f1c","theme_color":"#e5ac3b","icons":[{"src":"/favicon.ico","sizes":"64x64","type":"image/svg+xml"}]}"##;

/// The phone browser client: one embedded RTL page (PIN, search with
/// subject chips, inline view/download, multi-file upload). Names are
/// rendered with textContent — never innerHTML — so library filenames
/// cannot inject markup into the phone page.
const CLIENT_HTML: &str = r###"<!doctype html>
<html lang="fa" dir="rtl">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>درس‌پک</title>
<link rel="manifest" href="/manifest.webmanifest">
<style>
  :root { color-scheme: dark light; }
  body { font-family: Tahoma, sans-serif; margin: 0; padding: 1rem; line-height: 1.8; }
  @media (prefers-color-scheme: dark) {
    body { background: #121826; color: #f2ecdd; }
    .card { background: #1a2236; border-color: #2e3a55; }
    input, select, button { background: #232e47; color: #f2ecdd; border-color: #2e3a55; }
    .chip { background: #232e47; }
    .chip.on { background: #3d2f16; border-color: #e0a83c; }
  }
  @media (prefers-color-scheme: light) {
    body { background: #f5efe3; color: #22304a; }
    .card { background: #fffdf7; border-color: #d9cdb2; }
    input, select, button { background: #fffdf7; color: #22304a; border-color: #d9cdb2; }
    .chip { background: #ece3d0; }
    .chip.on { background: #f3e3bc; border-color: #d99a26; }
  }
  .card { border: 1px solid; border-radius: 0.9rem; padding: 0.9rem 1rem; margin-bottom: 1rem; }
  input, select, button { border: 1px solid; border-radius: 0.6rem; padding: 0.5rem 0.7rem; font-family: inherit; }
  button { cursor: pointer; font-weight: bold; }
  .chip { border-radius: 999px; padding: 0.3rem 0.8rem; margin: 0.15rem; font-size: 0.85rem; }
  .file { display: flex; align-items: center; gap: 0.6rem; padding: 0.6rem 0; border-bottom: 1px solid rgba(128,128,128,0.3); }
  .file .meta { font-size: 0.8rem; opacity: 0.75; }
  .grow { flex: 1; min-width: 0; }
  .err { color: #e08a84; }
  .ok { color: #93c98f; }
  .row { display: flex; gap: 0.5rem; flex-wrap: wrap; align-items: center; }
</style>
</head>
<body>
<h1>درس‌پک</h1>

<div class="card" id="pin-card">
  <div class="row">
    <input id="pin" inputmode="numeric" placeholder="رمز ورود (PIN)" style="flex:1">
    <button id="pin-btn">ورود</button>
  </div>
  <p id="pin-msg" class="err"></p>
</div>

<div id="main" hidden>
  <div class="card">
    <div class="row">
      <input id="q" placeholder="جستجو…" style="flex:1">
      <select id="kind">
        <option value="">همه‌ی نوع‌ها</option>
        <option>جزوه</option><option>نمونه‌سوال</option><option>کاربرگ</option>
        <option>تکلیف</option><option>سایر</option>
      </select>
    </div>
    <div id="chips" style="margin-top:0.6rem"></div>
    <p id="total" style="margin:0.6rem 0 0;font-size:0.85rem;opacity:0.8"></p>
    <div id="files"></div>
  </div>

  <div class="card">
    <h3 style="margin-top:0">افزودن فایل</h3>
    <div class="row">
      <input type="file" id="up-files" multiple>
    </div>
    <div class="row" style="margin-top:0.5rem">
      <input id="up-subject" placeholder="درس (پیشنهاد — ذخیره نمی‌شود)" style="flex:1">
      <input id="up-lesson" inputmode="numeric" placeholder="درس (شماره)">
    </div>
    <div class="row" style="margin-top:0.5rem">
      <select id="up-kind">
        <option value="">نوع فایل…</option>
        <option>جزوه</option><option>نمونه‌سوال</option><option>کاربرگ</option>
        <option>تکلیف</option><option>سایر</option>
      </select>
      <button id="up-btn">آپلود</button>
    </div>
    <div id="up-result"></div>
  </div>
</div>

<script>
const $ = (id) => document.getElementById(id);
let subjectId = 'all';
let timer = null;

function pin() { return localStorage.getItem('dp-pin') || ''; }
function setPin(v) { localStorage.setItem('dp-pin', v); }
function url(path) { return path + (path.includes('?') ? '&' : '?') + 'pin=' + encodeURIComponent(pin()); }
function faNum(n) { return Number(n).toLocaleString('fa-IR'); }
function faSize(b) {
  if (b < 1024) return faNum(b) + ' B';
  if (b < 1024*1024) return faNum(Math.round(b/1024)) + ' KB';
  return faNum(Math.round(b/(1024*1024)*10)/10) + ' MB';
}

async function api(path) {
  const res = await fetch(url(path));
  if (res.status === 403) { $('main').hidden = true; $('pin-card').hidden = false; $('pin-msg').textContent = 'رمز درست نیست.'; throw new Error('pin'); }
  if (!res.ok) throw new Error('http ' + res.status);
  return res.json();
}

async function loadSubjects() {
  const data = await api('/api/subjects');
  const chips = $('chips');
  chips.replaceChildren();
  const mk = (value, label) => {
    const b = document.createElement('button');
    b.className = 'chip' + (subjectId === value ? ' on' : '');
    b.textContent = label;
    b.onclick = () => { subjectId = value; loadSubjects(); loadFiles(); };
    chips.appendChild(b);
  };
  mk('all', 'همه');
  mk('unclassified', 'بدون درس (' + faNum(data.unclassified) + ')');
  for (const s of data.subjects) mk(String(s.id), s.name + ' (' + faNum(s.count) + ')');
}

async function loadFiles() {
  const q = $('q').value.trim();
  const kind = $('kind').value;
  let path = '/api/search?q=' + encodeURIComponent(q);
  if (subjectId === 'unclassified') path += '&unclassified=1';
  else if (subjectId !== 'all') path += '&subject_id=' + encodeURIComponent(subjectId);
  if (kind) path += '&kind=' + encodeURIComponent(kind);
  const data = await api(path);
  $('total').textContent = 'نمایش ' + faNum(data.files.length) + ' از ' + faNum(data.total);
  const box = $('files');
  box.replaceChildren();
  for (const f of data.files) {
    const row = document.createElement('div');
    row.className = 'file';
    const grow = document.createElement('div');
    grow.className = 'grow';
    const name = document.createElement('div');
    name.textContent = f.name;
    const meta = document.createElement('div');
    meta.className = 'meta';
    meta.textContent = [f.subject || 'بدون درس', f.kind || '', f.chapter ? 'فصل ' + faNum(f.chapter) : '', f.lesson ? 'درس ' + faNum(f.lesson) : '', faSize(f.size)].filter(Boolean).join(' · ');
    grow.append(name, meta);
    const view = document.createElement('a');
    view.textContent = 'مشاهده';
    view.target = '_blank';
    view.href = url('/api/file/' + f.id);
    const dl = document.createElement('a');
    dl.textContent = 'دانلود';
    dl.download = f.name;
    dl.href = url('/api/file/' + f.id + '?download=1');
    row.append(grow, view, dl);
    box.appendChild(row);
  }
}

async function enter() {
  $('main').hidden = false;
  $('pin-card').hidden = true;
  await loadSubjects();
  await loadFiles();
}

$('pin-btn').onclick = async () => {
  const v = $('pin').value.trim().replace(/[۰-۹]/g, (d) => '۰۱۲۳۴۵۶۷۸۹'.indexOf(d));
  setPin(v);
  try { await enter(); } catch (e) { /* api() already showed the message */ }
};
$('q').addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(loadFiles, 300); });
$('kind').onchange = loadFiles;
$('up-btn').onclick = async () => {
  const files = $('up-files').files;
  const out = $('up-result');
  out.replaceChildren();
  for (const file of files) {
    const params = new URLSearchParams({ pin: pin(), name: file.name });
    const kind = $('up-kind').value;
    if (kind) params.set('kind', kind);
    const lesson = $('up-lesson').value.trim();
    if (lesson) params.set('lesson', lesson);
    const subject = $('up-subject').value.trim();
    if (subject) params.set('subject', subject);
    const line = document.createElement('div');
    try {
      const res = await fetch('/api/upload?' + params.toString(), { method: 'POST', body: file });
      const data = await res.json();
      line.className = res.ok ? 'ok' : 'err';
      line.textContent = file.name + ': ' + (data.message || data.error || res.status);
    } catch (e) {
      line.className = 'err';
      line.textContent = file.name + ': خطای شبکه';
    }
    out.appendChild(line);
  }
  loadFiles();
};

if (pin()) { enter().catch(() => {}); }
</script>
</body>
</html>
"###;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::library::Library;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn raw_http(port: u16, request: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut body = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&buf[..n]),
                Err(_) => break, // timeout after full response is fine
            }
        }
        String::from_utf8_lossy(&body).into_owned()
    }

    fn status_of(response: &str) -> u16 {
        response
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0)
    }

    #[test]
    fn lan_pin_gate_and_sync_endpoints() {
        let base = std::env::temp_dir().join(format!(
            "darspack-lantest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        {
            let mut conn = lib.connect().unwrap();
            lib.seed_sample(&mut conn).unwrap();
        }
        let root = lib.root().to_path_buf();

        let shared = LanShared::default();
        let info = start(&shared, root.clone(), true).unwrap();
        assert!(info.running);
        assert!(info.auto_stop);
        assert!(info.expires_at.is_some());
        assert_eq!(info.pin.len(), 6);
        assert!(info.port > 0);
        assert!(!info.urls.is_empty());
        assert!(!info.qr_svg.is_empty());

        // Wrong PIN → 403 pin.
        let resp = raw_http(
            info.port,
            "GET /api/manifest HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status_of(&resp), 403);
        assert!(resp.contains("\"pin\""));

        // Right PIN → manifest with seeded hashes.
        let resp = raw_http(
            info.port,
            &format!(
                "GET /api/manifest?pin={} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
                info.pin
            ),
        );
        assert_eq!(status_of(&resp), 200);
        assert!(resp.contains("ریاضی"));

        // Sync manifest shape.
        let resp = raw_http(
            info.port,
            &format!(
                "GET /api/sync-manifest?pin={} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
                info.pin
            ),
        );
        assert_eq!(status_of(&resp), 200);
        assert!(resp.contains("\"files\""));
        assert!(resp.contains("\"trashed\""));

        // Search endpoint.
        let resp = raw_http(
            info.port,
            &format!(
                "GET /api/search?q=%D8%B1%DB%8C%D8%A7%D8%B6%DB%8C&pin={} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
                info.pin
            ),
        );
        assert_eq!(status_of(&resp), 200);
        assert!(resp.contains("\"total\""));

        // Sync-meta fills a blank subject, then conflicts on a different one.
        let (sha, _id) = {
            let conn = lib.connect().unwrap();
            conn.query_row(
                "SELECT sha256, id FROM files WHERE subject_id IS NULL",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap()
        };
        let meta_body = format!(
            "{{\"sha256\":\"{sha}\",\"subject\":\"هنر\",\"chapter\":2,\"lesson\":null,\"kind\":\"جزوه\",\"school_year\":\"1405-1406\",\"note\":\"\",\"tags\":[\"مهم\"]}}"
        );
        let resp = raw_http(
            info.port,
            &format!(
                "POST /api/sync-meta?pin={} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                info.pin,
                meta_body.len(),
                meta_body
            ),
        );
        assert_eq!(status_of(&resp), 200);
        assert!(resp.contains("\"subject\""), "resp: {resp}");
        assert!(resp.contains("\"applied\""));

        let info_after = stop(&shared);
        assert!(!info_after.running);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn search_availability_refresh_only_touches_given_rows() {
        let base = std::env::temp_dir().join(format!(
            "darspack-lansearchrefresh-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        {
            let mut conn = lib.connect().unwrap();
            lib.seed_sample(&mut conn).unwrap();
        }
        let conn = lib.connect().unwrap();
        let mut rows = crate::core::search::search(
            &conn,
            "",
            None,
            None,
            false,
            SEARCH_LIMIT,
        )
        .unwrap();
        assert!(rows.len() >= 2);
        assert!(rows.iter().all(|r| r.available));

        let stored_of = |id: i64| -> String {
            conn.query_row(
                "SELECT stored_name FROM files WHERE id = ?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .unwrap()
        };
        let first_id = rows[0].id;
        let second_id = rows[1].id;
        let first_path = lib.root().join("files").join(stored_of(first_id));
        let second_path = lib.root().join("files").join(stored_of(second_id));
        std::fs::remove_file(&first_path).unwrap();
        std::fs::remove_file(&second_path).unwrap();

        // Refreshing only the first row in memory leaves the
        // second row's flag alone, in memory and in the catalog.
        refresh_search_availability(&lib, &conn, &mut rows[..1]);
        assert!(!rows[0].available);
        assert!(rows[1].available, "row outside the slice stays untouched");
        let second_flag: i64 = conn
            .query_row(
                "SELECT available FROM files WHERE id = ?1",
                rusqlite::params![second_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(second_flag, 1);

        refresh_search_availability(&lib, &conn, &mut rows);
        assert!(!rows[1].available);

        std::fs::write(&first_path, "back again\n").unwrap();
        refresh_search_availability(&lib, &conn, &mut rows);
        assert!(rows[0].available, "returned file reads available again");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sync_manifest_reports_a_file_that_came_back_available() {
        let base = std::env::temp_dir().join(format!(
            "darspack-lansyncback-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        {
            let mut conn = lib.connect().unwrap();
            lib.seed_sample(&mut conn).unwrap();
        }
        let root = lib.root().to_path_buf();
        let (victim_id, stored_name): (i64, String) = {
            let conn = lib.connect().unwrap();
            conn.query_row(
                "SELECT id, stored_name FROM files ORDER BY id LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        let stored_path = root.join("files").join(&stored_name);

        // The file vanishes and a listing persists the cleared
        // flag; then the file comes back on disk.
        std::fs::remove_file(&stored_path).unwrap();
        {
            let conn = lib.connect().unwrap();
            let rows = lib.list_files(&conn).unwrap();
            assert!(
                !rows.iter().find(|f| f.id == victim_id).unwrap().available
            );
        }
        std::fs::write(&stored_path, "back again\n").unwrap();

        let shared = LanShared::default();
        let info = start(&shared, root.clone(), true).unwrap();
        let resp = raw_http(
            info.port,
            &format!(
                "GET /api/sync-manifest?pin={} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
                info.pin
            ),
        );
        assert_eq!(status_of(&resp), 200, "resp: {resp}");
        let body = resp.split("\r\n\r\n").nth(1).expect("response body");
        let manifest: serde_json::Value = serde_json::from_str(body).unwrap();
        let entry = manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == victim_id)
            .expect("row still listed");
        assert_eq!(
            entry["available"],
            serde_json::Value::Bool(true),
            "manifest entry: {entry}"
        );

        let _ = stop(&shared);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn auto_stop_can_be_turned_off_and_on_without_restarting() {
        let base = std::env::temp_dir().join(format!(
            "darspack-lanauto-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        {
            let _conn = lib.connect().unwrap();
        }
        let shared = LanShared::default();

        // Started with the auto-stop off: no deadline is reported.
        let info = start(&shared, lib.root().to_path_buf(), false).unwrap();
        assert!(info.running);
        assert!(!info.auto_stop);
        assert_eq!(info.expires_at, None);

        // Turning it on arms a fresh deadline; PIN and port stay put.
        let armed = set_auto_stop(&shared, true);
        assert!(armed.running);
        assert!(armed.auto_stop);
        let expires = armed.expires_at.expect("armed session has a deadline");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(
            expires > now && expires <= now + 30 * 60,
            "expires: {expires}"
        );
        assert_eq!(armed.pin, info.pin);
        assert_eq!(armed.port, info.port);

        // Setting the same value again keeps the existing deadline
        // (the reported second may wobble by one as time passes).
        let rearmed = set_auto_stop(&shared, true);
        let rearmed_expires = rearmed.expires_at.expect("still armed");
        assert!(rearmed_expires.abs_diff(expires) <= 1);

        // Turning it off clears the deadline without stopping.
        let disarmed = set_auto_stop(&shared, false);
        assert!(disarmed.running);
        assert!(!disarmed.auto_stop);
        assert_eq!(disarmed.expires_at, None);
        assert_eq!(disarmed.pin, info.pin);
        assert_eq!(disarmed.port, info.port);

        let stopped = stop(&shared);
        assert!(!stopped.running);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn upload_name_helpers() {
        assert_eq!(
            upload_basename("C:\\dir\\جزوه ریاضی.pdf"),
            "جزوه ریاضی.pdf"
        );
        assert_eq!(upload_basename("a/b/c.txt"), "c.txt");
        assert_eq!(upload_basename(""), "upload.bin");
        assert_eq!(upload_basename("a\u{0007}b.txt"), "ab.txt");
        assert_eq!(staging_file_name("a:b*c?.txt"), "a_b_c_.txt");
        assert_eq!(staging_file_name("x/y.txt "), "y.txt");
        // Each upload stages into its own directory.
        assert_ne!(staging_path("a.txt", 1), staging_path("a.txt", 2));
        assert_ne!(staging_path("a.txt", 1), staging_path("b.txt", 1));
    }

    #[test]
    fn uploads_keep_the_senders_original_name() {
        let base = std::env::temp_dir().join(format!(
            "darspack-lannames-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        {
            let _conn = lib.connect().unwrap();
        }
        let shared = LanShared::default();
        let info = start(&shared, lib.root().to_path_buf(), true).unwrap();

        // Browser upload (phone page) with a Persian name carrying
        // spaces and parentheses.
        let name1 = "جزوه ریاضی فصل ۲ (جدید).txt";
        let body1 = "browser upload body";
        let resp = raw_http(
            info.port,
            &format!(
                "POST /api/upload?pin={}&name={} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                info.pin,
                pct_encode_segment(name1),
                body1.len(),
                body1
            ),
        );
        assert_eq!(status_of(&resp), 200, "resp: {resp}");
        assert!(resp.contains("\"imported\""), "resp: {resp}");

        // Mobile sync upload with a multi-dot name.
        use sha2::Digest as _;
        let name2 = "نمونه سوال علوم.final v2.txt";
        let body2 = b"sync upload body";
        let sha2_hex: String = sha2::Sha256::digest(body2)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let resp = raw_http(
            info.port,
            &format!(
                "POST /api/sync-upload?pin={}&name={}&sha256={} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                info.pin,
                pct_encode_segment(name2),
                sha2_hex,
                body2.len(),
                std::str::from_utf8(body2).unwrap()
            ),
        );
        assert_eq!(status_of(&resp), 200, "resp: {resp}");
        assert!(resp.contains("\"imported\""), "resp: {resp}");

        let _ = stop(&shared);

        let conn = lib.connect().unwrap();
        let files = lib.list_files(&conn).unwrap();
        assert_eq!(files.len(), 2);
        let names: Vec<&str> = files.iter().map(|f| f.original_name.as_str()).collect();
        assert!(names.contains(&name1), "names: {names:?}");
        assert!(names.contains(&name2), "names: {names:?}");
        assert!(
            names.iter().all(|n| !n.starts_with("darspack-upload")),
            "no row may carry a staging temp name: {names:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn pin_format_and_consecutive_pins_differ() {
        let first = gen_pin();
        assert_eq!(first.len(), 6);
        assert!(first.chars().all(|c| c.is_ascii_digit()), "pin: {first}");
        let second = gen_pin();
        assert_eq!(second.len(), 6);
        assert_ne!(first, second);
    }

    #[test]
    fn global_pin_budget_trips_across_addresses() {
        let inner = Arc::new(Mutex::new(Inner {
            pin: "123456".to_string(),
            ..Default::default()
        }));
        for i in 0..MAX_GLOBAL_FAILS {
            let verdict = check_pin(&inner, &format!("10.0.0.{i}"), "000000");
            if i + 1 < MAX_GLOBAL_FAILS {
                assert!(
                    matches!(verdict, PinVerdict::Wrong),
                    "attempt {i} must stay Wrong"
                );
            } else {
                assert!(matches!(verdict, PinVerdict::Locked), "attempt {i} locks");
            }
        }
        // Even the right PIN is refused while the budget lockout runs.
        let verdict = check_pin(&inner, "10.9.9.9", "123456");
        assert!(matches!(verdict, PinVerdict::Locked));
    }

    #[test]
    fn gate_expires_at_deadline_and_after_stop() {
        // Deadline already reached: liveness ends the session in place.
        let inner = Arc::new(Mutex::new(Inner {
            running: true,
            deadline: Some(Instant::now()),
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        assert!(!session_live(&inner, &stop));
        assert!(!inner.lock().unwrap().running);

        // Open deadline: traffic keeps the session live until stopped.
        let inner = Arc::new(Mutex::new(Inner {
            running: true,
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let gate = LiveGate::new(inner.clone(), stop.clone());
        assert!(gate.is_live());
        stop.store(true, Ordering::SeqCst);
        assert!(!gate.is_live());
    }

    #[test]
    fn handler_semaphore_bounds_concurrency() {
        let sem = Arc::new(HandlerSemaphore::new(2));
        let first = sem.try_acquire().expect("first slot");
        let _second = sem.try_acquire().expect("second slot");
        assert!(sem.try_acquire().is_none());
        drop(first);
        assert!(sem.try_acquire().is_some());
    }

    #[test]
    fn range_parser_rejects_numbers_past_u64() {
        assert_eq!(parse_range("bytes=99999999999999999999-", 100), None);
        assert_eq!(parse_range("bytes=-99999999999999999999", 100), None);
        assert_eq!(parse_range("bytes=0-99999999999999999999", 100), None);
        assert_eq!(
            parse_range("bytes=0-18446744073709551615", 100),
            Some((0, 99))
        );
        assert_eq!(parse_range("bytes=18446744073709551615-", 100), None);
        assert_eq!(parse_range("bytes=-5", 100), Some((95, 99)));
        assert_eq!(parse_range("bytes=5-3", 100), None);
        assert_eq!(parse_range("bytes=90-", 100), Some((90, 99)));
    }

    #[test]
    fn gated_reader_streams_a_slice_then_stops() {
        use std::io::{Seek, SeekFrom};
        let path = std::env::temp_dir().join(format!(
            "darspack-rangetest-{}.txt",
            std::process::id()
        ));
        std::fs::write(&path, b"abcdefghij").unwrap();
        let inner = Arc::new(Mutex::new(Inner {
            running: true,
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let gate = LiveGate::new(inner, stop.clone());

        let mut file = std::fs::File::open(&path).unwrap();
        file.seek(SeekFrom::Start(2)).unwrap();
        let mut reader = GateReader {
            inner: file.take(3),
            gate: gate.clone(),
        };
        let mut slice = Vec::new();
        reader.read_to_end(&mut slice).unwrap();
        assert_eq!(slice, b"cde");

        stop.store(true, Ordering::SeqCst);
        let mut buf = [0u8; 4];
        assert!(reader.read(&mut buf).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sync_meta_body_over_the_cap_is_rejected() {
        let base = std::env::temp_dir().join(format!(
            "darspack-lansyncmeta-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        {
            let _conn = lib.connect().unwrap();
        }
        let shared = LanShared::default();
        let info = start(&shared, lib.root().to_path_buf(), true).unwrap();

        let body = "x".repeat(MAX_SYNC_META + 1);
        let resp = raw_http(
            info.port,
            &format!(
                "POST /api/sync-meta?pin={} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                info.pin,
                body.len(),
                body
            ),
        );
        assert_eq!(status_of(&resp), 413, "resp: {resp}");

        let _ = stop(&shared);
        let _ = std::fs::remove_dir_all(&base);
    }
}
