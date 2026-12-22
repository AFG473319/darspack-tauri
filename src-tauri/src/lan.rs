//! Opt-in LAN sharing (اشتراک‌گذاری در شبکه).
//!
//! A small HTTP server bound to all interfaces *only while sharing is
//! on*, off by default, never exposed beyond the LAN. When the
//! auto-stop option is on (the default) it stops by itself after
//! 30 minutes; with it off it stays on until stopped manually.
//! Every `/api/*` call needs the per-session
//! 6-digit PIN (`?pin=` query parameter, also accepted as the
//! `X-DarsPack-Pin` header); 5 wrong attempts from one address lock
//! that address out, and a burst of wrong attempts across addresses
//! adds a delay instead of locking out a correct PIN. Plain HTTP on
//! the LAN is a documented limitation (the threat model is casual
//! classmates, not attackers).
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

use rusqlite::{params, params_from_iter, TransactionBehavior};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::core::db;
use crate::core::library::{is_plain_stored_name, CommitGate, Library};
use crate::core::normalize::{latin_digits, match_key};
use crate::core::search;
use crate::core::sync::{self, SyncMeta};

const MAX_UPLOAD: usize = 200 * 1024 * 1024;
const MAX_SYNC_META: usize = 1024 * 1024;
const MAX_FAILS: usize = 5;
const MAX_GLOBAL_FAILS: usize = 20;
const LOCKOUT: Duration = Duration::from_secs(30);
const GLOBAL_PIN_DELAY: Duration = Duration::from_secs(1);
const MAX_HANDLERS: usize = 8;
const MAX_PREAUTH_HANDLERS: usize = 4;
const PREAUTH_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);
const UPLOAD_BODY_DEADLINE: Duration = Duration::from_secs(600);
const SYNC_META_BODY_DEADLINE: Duration = Duration::from_secs(60);
/// Per-socket read/write timeout, so a peer that stops sending or
/// stops reading cannot hold a handler thread past this window.
const SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CONNECTIONS: usize = 64;
const MAX_REQUEST_HEAD_BYTES: usize = 64 * 1024;
// Ten per-file caps per session: generous for a phone syncing a whole
// batch, still a hard stop against filling the disk upload by upload.
const SESSION_UPLOAD_CAP_BYTES: u64 = (MAX_UPLOAD as u64) * 10;
const STREAM_CHUNK: usize = 16 * 1024;
const SHARE_TTL: Duration = Duration::from_secs(30 * 60);
const SEARCH_LIMIT: i64 = 300;

const BLOCKED_TYPE_MESSAGE: &str = "این نوع فایل پذیرفته نمی‌شود";

// Active-content types run in a browser when opened, so uploads of
// them are refused outright, on top of the executable/script list.
const ACTIVE_CONTENT_EXTS: &[&str] = &[".html", ".htm", ".xhtml", ".svg", ".xml", ".swf"];

const BLOCKED_UPLOAD_EXTS: &[&str] = &[
    ".exe",
    ".dll",
    ".sys",
    ".drv",
    ".com",
    ".scr",
    ".cpl",
    ".ocx",
    ".bat",
    ".cmd",
    ".ps1",
    ".psm1",
    ".psd1",
    ".vbs",
    ".vbe",
    ".js",
    ".jse",
    ".wsf",
    ".wsh",
    ".hta",
    ".msi",
    ".msp",
    ".msm",
    ".apk",
    ".appx",
    ".appxbundle",
    ".msix",
    ".msixbundle",
    ".gadget",
    ".jar",
    ".py",
    ".pyw",
    ".pyc",
    ".sh",
    ".bash",
    ".zsh",
    ".pl",
    ".rb",
    ".php",
    ".reg",
    ".inf",
    ".lnk",
    ".pif",
    ".application",
    ".scf",
    ".sct",
    ".html",
    ".htm",
    ".xhtml",
    ".svg",
    ".xml",
    ".swf",
    ".url",
    ".webloc",
    ".desktop",
    ".msc",
    ".chm",
    ".jnlp",
    ".appref-ms",
];

/// Longest sender name an upload may carry, matching the bound
/// the catalog applies to stored original names.
const MAX_UPLOAD_NAME_CHARS: usize = 500;

/// Content policy for every response this server sends. The
/// built-in page needs its inline script and style; nothing may
/// load from elsewhere, embed, or navigate the top frame away.
const LAN_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; \
style-src 'self' 'unsafe-inline'; img-src 'self'; connect-src 'self'; \
font-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; \
frame-ancestors 'none'";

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
    /// Session identity, bumped on every start, stop, and expiry.
    /// A handler gate carrying an older value can never validate
    /// again, even after a fresh session starts on the same port.
    generation: u64,
    /// Upload bytes reserved by this session (see
    /// `reserve_upload_bytes`); reset on every start.
    upload_bytes: u64,
    /// Open connection sockets of the running session, shut down on
    /// stop or expiry so blocked reads and writes end immediately.
    streams: Option<Arc<StreamRegistry>>,
    /// Small separate bound for handlers still proving the PIN:
    /// unauthenticated attempts queue here, never ahead of the
    /// authenticated handler slots.
    preauth_gate: Arc<HandlerSemaphore>,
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
            generation: 0,
            upload_bytes: 0,
            streams: None,
            preauth_gate: Arc::new(HandlerSemaphore::new(MAX_PREAUTH_HANDLERS)),
        }
    }
}

#[derive(Default, Clone)]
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
    let mut x =
        nanos ^ ((std::process::id() as u64) << 32) ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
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
/// any point of a request. The generation is captured when the
/// request is accepted: a handler from an earlier session keeps the
/// earlier value and stops validating the moment the session ends,
/// even if a new session has already started.
#[derive(Clone)]
struct LiveGate {
    inner: Arc<Mutex<Inner>>,
    stop: Arc<AtomicBool>,
    generation: u64,
}

impl LiveGate {
    fn new(inner: Arc<Mutex<Inner>>, stop: Arc<AtomicBool>, generation: u64) -> Self {
        LiveGate {
            inner,
            stop,
            generation,
        }
    }

    fn is_live(&self) -> bool {
        session_live(&self.inner, &self.stop, self.generation)
    }
}

/// Serializes commit points against sharing start/stop. A handler
/// that is about to commit holds the read side (through the
/// commit permit below); `start` and `stop` take the write side
/// before touching the shared state, so a stop cannot flip the
/// session underneath a commit that is already landing, and a
/// commit cannot land in a session that has already ended. Lock
/// order is always this lock first, then the inner mutex.
struct CommitLockState {
    readers: usize,
    writer: bool,
}

/// Small reader-preferring gate used to keep session commits and
/// session end/start mutually exclusive. A read permit is `Send` and
/// owns no borrow, so it can travel inside `CommitGate::hold`'s
/// boxed guard across threads.
struct CommitLock {
    state: Mutex<CommitLockState>,
    wake: Condvar,
}

impl CommitLock {
    const fn new() -> Self {
        Self {
            state: Mutex::new(CommitLockState {
                readers: 0,
                writer: false,
            }),
            wake: Condvar::new(),
        }
    }

    fn read(&self) -> CommitReadPermit {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while state.writer {
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        state.readers += 1;
        CommitReadPermit
    }

    fn write(&self) -> CommitWritePermit {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while state.writer || state.readers > 0 {
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        state.writer = true;
        CommitWritePermit
    }

    fn release_read(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.readers -= 1;
        if state.readers == 0 {
            self.wake.notify_all();
        }
    }

    fn release_write(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.writer = false;
        self.wake.notify_all();
    }
}

struct CommitReadPermit;

impl Drop for CommitReadPermit {
    fn drop(&mut self) {
        COMMIT_LOCK.release_read();
    }
}

struct CommitWritePermit;

impl Drop for CommitWritePermit {
    fn drop(&mut self) {
        COMMIT_LOCK.release_write();
    }
}

static COMMIT_LOCK: CommitLock = CommitLock::new();

fn lock_commit_write() -> CommitWritePermit {
    COMMIT_LOCK.write()
}

impl CommitGate for LiveGate {
    /// Take the read side of the commit lock, then verify under
    /// the inner mutex that this gate's own sharing session is
    /// still running, current, and inside its deadline (ending
    /// it in place when the deadline has passed, exactly as the
    /// liveness check does). The returned permit keeps the read
    /// side until dropped, so the caller holds it across the
    /// commit it guards; `None` means nothing may commit.
    fn hold(&self) -> Option<Box<dyn Send + '_>> {
        let read = COMMIT_LOCK.read();
        if self.stop.load(Ordering::SeqCst) {
            return None;
        }
        let mut g = self.inner.lock().unwrap();
        if !g.running || g.generation != self.generation {
            return None;
        }
        if expire_if_passed(&mut g) {
            return None;
        }
        Some(Box::new(read))
    }
}

/// Everything one accepted request may use from the sharing
/// state, captured in a single lock acquisition at accept time:
/// the PIN it must prove, the library root it serves, the
/// generation it belongs to, and the shared bookkeeping handles.
/// A handler therefore keeps addressing its own session even if
/// sharing stops and starts again on the same port meanwhile —
/// and refuses to validate at all once its generation is stale.
struct HandlerSnapshot {
    pin: String,
    root: PathBuf,
    generation: u64,
    inner: Arc<Mutex<Inner>>,
    preauth_gate: Arc<HandlerSemaphore>,
}

fn handler_snapshot(gate: &LiveGate) -> Option<HandlerSnapshot> {
    if gate.stop.load(Ordering::SeqCst) {
        return None;
    }
    let mut g = gate.inner.lock().unwrap();
    if !g.running || g.generation != gate.generation {
        return None;
    }
    if expire_if_passed(&mut g) {
        return None;
    }
    Some(HandlerSnapshot {
        pin: g.pin.clone(),
        root: g.root.clone(),
        generation: g.generation,
        inner: gate.inner.clone(),
        preauth_gate: g.preauth_gate.clone(),
    })
}

#[cfg(test)]
fn test_snapshot(inner: &Arc<Mutex<Inner>>) -> HandlerSnapshot {
    let g = inner.lock().unwrap();
    HandlerSnapshot {
        pin: g.pin.clone(),
        root: g.root.clone(),
        generation: g.generation,
        inner: inner.clone(),
        preauth_gate: g.preauth_gate.clone(),
    }
}

/// Reserve `bytes` against this session's cumulative upload cap.
/// Returns false when the session is no longer the gate's session
/// or the cap would be exceeded. Reserved bytes stay reserved even
/// when the upload then fails, so repeated aborted uploads cannot
/// churn the staging disk without ever tripping the cap.
fn reserve_upload_bytes(gate: &LiveGate, bytes: u64) -> bool {
    let mut g = gate.inner.lock().unwrap();
    if !g.running || g.generation != gate.generation {
        return false;
    }
    if expire_if_passed(&mut g) {
        return false;
    }
    if g.upload_bytes.saturating_add(bytes) > SESSION_UPLOAD_CAP_BYTES {
        return false;
    }
    g.upload_bytes += bytes;
    true
}

/// True when `path` itself is a symbolic link (the final component
/// is the link). Such entries are never followed for stored files:
/// serving, refreshing, or importing through one could reach a
/// file outside the library.
fn path_is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// The on-disk path of a stored file, only when neither the `files`
/// directory entry nor the file itself is a symbolic link.
fn stored_file_path(files_dir: &Path, stored_name: &str) -> Option<PathBuf> {
    if path_is_symlink(files_dir) {
        return None;
    }
    let path = files_dir.join(stored_name);
    if path_is_symlink(&path) {
        return None;
    }
    Some(path)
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

fn next_generation(current: u64) -> u64 {
    let next = current.wrapping_add(1);
    if next == 0 {
        1
    } else {
        next
    }
}

fn expire_locked(g: &mut Inner) {
    if let Some(streams) = g.streams.take() {
        streams.shutdown_all();
    }
    g.running = false;
    g.pin.clear();
    g.deadline = None;
    g.upload_bytes = 0;
    g.generation = next_generation(g.generation);
    if let Some(flag) = &g.stop {
        flag.store(true, Ordering::SeqCst);
    }
    g.stop = None;
}

/// End the session in place when its deadline has passed and report
/// whether it did. Callers holding the lock use this before reading
/// or reporting session state, so an expired session never reads as
/// still running.
fn expire_if_passed(g: &mut Inner) -> bool {
    if g.running {
        if let Some(deadline) = g.deadline {
            if Instant::now() >= deadline {
                expire_locked(g);
                return true;
            }
        }
    }
    false
}

/// True only while the gate's own session runs, its generation is
/// still current, and its deadline has not passed. An expired
/// deadline ends the session in place, whatever traffic is in
/// flight; a generation mismatch simply refuses this gate without
/// touching the newer session.
fn session_live(inner: &Arc<Mutex<Inner>>, stop: &Arc<AtomicBool>, generation: u64) -> bool {
    if stop.load(Ordering::SeqCst) {
        return false;
    }
    let mut g = inner.lock().unwrap();
    if !g.running || g.generation != generation {
        return false;
    }
    if expire_if_passed(&mut g) {
        return false;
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
        generation: u64,
    ) -> Option<HandlerPermit> {
        loop {
            if !session_live(inner, stop, generation) {
                return None;
            }
            let mut active = self.active.lock().unwrap();
            if *active < self.max {
                *active += 1;
                return Some(HandlerPermit { sem: self.clone() });
            }
            let _ = self
                .freed
                .wait_timeout(active, Duration::from_millis(50))
                .unwrap();
        }
    }

    /// Like `acquire`, but gives up once `timeout` passes instead of
    /// waiting for a slot indefinitely: pre-authentication waiters
    /// must never queue without bound behind slow attempts.
    fn acquire_timeout(
        self: &Arc<Self>,
        gate: &LiveGate,
        timeout: Duration,
    ) -> Option<HandlerPermit> {
        let end = Instant::now() + timeout;
        loop {
            if !gate.is_live() {
                return None;
            }
            let mut active = self.active.lock().unwrap();
            if *active < self.max {
                *active += 1;
                return Some(HandlerPermit { sem: self.clone() });
            }
            let now = Instant::now();
            if now >= end {
                return None;
            }
            let wait = (end - now).min(Duration::from_millis(50));
            let _ = self.freed.wait_timeout(active, wait).unwrap();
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

fn info_locked(g: &mut Inner) -> LanInfo {
    expire_if_passed(g);
    let urls = if g.running {
        urls_for(g.port)
    } else {
        Vec::new()
    };
    let qr_svg = if g.running {
        urls.first().map(|u| make_qr(u)).unwrap_or_default()
    } else {
        String::new()
    };
    let expires_at = if g.running {
        g.deadline.and_then(|deadline| {
            let now_unix = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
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
        pin: if g.running {
            g.pin.clone()
        } else {
            String::new()
        },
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
    // The write side is taken before the shared state is touched
    // and held across the whole start, so no commit permit from
    // an earlier session can land while the new one is set up.
    let _commit_guard = lock_commit_write();
    let mut g = shared.inner.lock().unwrap();
    expire_if_passed(&mut g);
    if g.running {
        return Ok(info_locked(&mut g));
    }
    // Bind an ephemeral port on all interfaces, retrying a bounded
    // number of times when another process takes the chosen port.
    // The session only counts as running once a bind has actually
    // succeeded. The server stays bound to all interfaces because
    // phones reach it over the LAN; the advertised URLs list local
    // addresses only, and the PIN plus the session deadline guard
    // every endpoint.
    let mut bound: Option<(TcpListener, u16)> = None;
    for _ in 0..8 {
        let listener = match std::net::TcpListener::bind(("0.0.0.0", 0)) {
            Ok(l) => l,
            Err(_) => continue,
        };
        let port = match listener.local_addr() {
            Ok(addr) => addr.port(),
            Err(_) => continue,
        };
        if listener.set_nonblocking(true).is_err() {
            continue;
        }
        bound = Some((listener, port));
        break;
    }
    let (listener, port) = match bound {
        Some(v) => v,
        None => {
            return Err("خطا در روشن کردن اشتراک‌گذاری: پورت آزاد پیدا نشد".to_string());
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    let streams = Arc::new(StreamRegistry::default());
    g.generation = next_generation(g.generation);
    let generation = g.generation;
    g.running = true;
    g.pin = gen_pin();
    g.port = port;
    g.root = root;
    g.failures.clear();
    g.global_failures.clear();
    g.global_lockout_until = None;
    g.upload_bytes = 0;
    g.deadline = if auto_stop {
        Some(Instant::now() + SHARE_TTL)
    } else {
        None
    };
    g.stop = Some(stop.clone());
    g.streams = Some(streams.clone());
    let inner = shared.inner.clone();
    let info = info_locked(&mut g);
    // The thread is spawned with the shared state released: a spawn
    // failure must not leave the state mutex poisoned for the rest
    // of the process, and the loop takes the lock itself.
    drop(g);
    std::thread::spawn(move || serve_loop(listener, inner, stop, generation, streams));
    Ok(info)
}

pub fn stop(shared: &LanShared) -> LanInfo {
    // Wait for in-flight commit permits to land, then flip the
    // session off under the write side so no new permit for the
    // ending session can be taken afterwards.
    let _commit_guard = lock_commit_write();
    let mut g = shared.inner.lock().unwrap();
    if let Some(flag) = &g.stop {
        flag.store(true, Ordering::SeqCst);
    }
    if let Some(streams) = g.streams.take() {
        streams.shutdown_all();
    }
    g.running = false;
    g.pin.clear();
    g.deadline = None;
    g.upload_bytes = 0;
    g.generation = next_generation(g.generation);
    g.stop = None;
    info_locked(&mut g)
}

/// Turn the 30-minute auto-stop on or off for the running session,
/// without restarting the server (PIN and port stay the same).
/// Turning it on arms a fresh 30-minute deadline from now; setting
/// the value it already has leaves the current deadline untouched.
pub fn set_auto_stop(shared: &LanShared, auto_stop: bool) -> LanInfo {
    let mut g = shared.inner.lock().unwrap();
    // An expired session is ended first: arming a deadline must
    // never bring it back.
    expire_if_passed(&mut g);
    if g.running {
        let armed = g.deadline.is_some();
        if auto_stop && !armed {
            g.deadline = Some(Instant::now() + SHARE_TTL);
        } else if !auto_stop && armed {
            g.deadline = None;
        }
    }
    info_locked(&mut g)
}

pub fn status(shared: &LanShared) -> LanInfo {
    let mut g = shared.inner.lock().unwrap();
    info_locked(&mut g)
}

fn serve_loop(
    listener: TcpListener,
    inner: Arc<Mutex<Inner>>,
    stop: Arc<AtomicBool>,
    generation: u64,
    streams: Arc<StreamRegistry>,
) {
    let semaphore = Arc::new(HandlerSemaphore::new(MAX_HANDLERS));
    let connections = Arc::new(HandlerSemaphore::new(MAX_CONNECTIONS));
    loop {
        if !session_live(&inner, &stop, generation) || stop.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                if !session_live(&inner, &stop, generation) {
                    let _ = stream.shutdown(Shutdown::Both);
                    break;
                }
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(SOCKET_IO_TIMEOUT));
                let _ = stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT));
                let Some(connection_permit) = connections.acquire(&inner, &stop, generation) else {
                    let _ = stream.shutdown(Shutdown::Both);
                    break;
                };
                let Some(stream_guard) = streams.register(&stream) else {
                    let _ = stream.shutdown(Shutdown::Both);
                    continue;
                };
                let inner2 = inner.clone();
                let stop2 = stop.clone();
                let handlers = semaphore.clone();
                std::thread::spawn(move || {
                    serve_connection(
                        stream,
                        ConnectionContext {
                            peer,
                            inner: inner2,
                            stop: stop2,
                            generation,
                            handlers,
                        },
                        stream_guard,
                        connection_permit,
                    );
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Live sockets of one sharing session. A stop or an expired deadline
/// shuts every one down so handler threads stuck in a read or write
/// return immediately instead of waiting out their socket timeout.
#[derive(Default)]
struct StreamRegistry {
    next_id: AtomicU64,
    streams: Mutex<HashMap<u64, TcpStream>>,
}

struct StreamGuard {
    registry: Arc<StreamRegistry>,
    id: u64,
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        if let Ok(mut streams) = self.registry.streams.lock() {
            streams.remove(&self.id);
        }
    }
}

impl StreamRegistry {
    fn register(self: &Arc<Self>, stream: &TcpStream) -> Option<StreamGuard> {
        let clone = stream.try_clone().ok()?;
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.streams.lock().ok()?.insert(id, clone);
        Some(StreamGuard {
            registry: self.clone(),
            id,
        })
    }

    fn shutdown_all(&self) {
        let taken: Vec<TcpStream> = match self.streams.lock() {
            Ok(mut map) => map.drain().map(|(_, stream)| stream).collect(),
            Err(_) => Vec::new(),
        };
        for stream in taken {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

struct ConnectionContext {
    peer: SocketAddr,
    inner: Arc<Mutex<Inner>>,
    stop: Arc<AtomicBool>,
    generation: u64,
    handlers: Arc<HandlerSemaphore>,
}

fn serve_connection(
    stream: TcpStream,
    context: ConnectionContext,
    _stream_guard: StreamGuard,
    _connection_permit: HandlerPermit,
) {
    let ConnectionContext {
        peer,
        inner,
        stop,
        generation,
        handlers,
    } = context;
    let mut stream = stream;
    let mut pending: Vec<u8> = Vec::new();
    loop {
        if !session_live(&inner, &stop, generation) || stop.load(Ordering::SeqCst) {
            break;
        }
        let Some(head) = read_request_head(&mut stream, &mut pending) else {
            break;
        };
        let Some(parsed) = parse_request_head(&head) else {
            let _ = write_plain_error(&mut stream, 400, "Bad Request");
            break;
        };
        let take = pending.len().min(parsed.body_len);
        let body_prefix: Vec<u8> = pending.drain(..take).collect();
        let Some(permit) = handlers.acquire(&inner, &stop, generation) else {
            break;
        };
        let close_flag = Arc::new(AtomicBool::new(!parsed.keep_alive));
        let req = Request {
            method: parsed.method,
            url: parsed.url,
            headers: parsed.headers,
            peer: Some(peer),
            stream: match stream.try_clone() {
                Ok(clone) => clone,
                Err(_) => break,
            },
            buffer: body_prefix,
            body_remaining: parsed.body_len,
            close_flag: close_flag.clone(),
            responded: false,
        };
        handle(req, inner.clone(), stop.clone(), generation);
        drop(permit);
        if close_flag.load(Ordering::SeqCst) {
            break;
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn read_request_head(stream: &mut TcpStream, pending: &mut Vec<u8>) -> Option<Vec<u8>> {
    loop {
        if let Some(end) = find_header_end(pending) {
            let head = pending[..end].to_vec();
            pending.drain(..end);
            return Some(head);
        }
        if pending.len() > MAX_REQUEST_HEAD_BYTES {
            return None;
        }
        let mut buf = [0u8; 4096];
        match stream.read(&mut buf) {
            Ok(0) => return None,
            Ok(n) => pending.extend_from_slice(&buf[..n]),
            Err(_) => return None,
        }
    }
}

struct ParsedHead {
    method: Method,
    url: String,
    headers: Vec<Header>,
    body_len: usize,
    keep_alive: bool,
}

fn parse_request_head(head: &[u8]) -> Option<ParsedHead> {
    let text = std::str::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method_text = parts.next()?;
    let target = parts.next()?;
    let version = parts.next()?;
    let method = match method_text {
        "GET" => Method::Get,
        "POST" => Method::Post,
        _ => Method::Other,
    };
    let mut headers: Vec<Header> = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        let header = Header {
            field: name.trim().to_string(),
            value: value.trim().to_string(),
        };
        if header.field.is_empty()
            || header.field.contains(['\r', '\n'])
            || header.value.contains(['\r', '\n'])
        {
            return None;
        }
        headers.push(header);
    }
    let header_value = |name: &str| -> Option<String> {
        headers
            .iter()
            .find(|h| h.field.eq_ignore_ascii_case(name))
            .map(|h| h.value.clone())
    };
    let body_len = match header_value("Content-Length") {
        Some(raw) => raw.trim().parse::<usize>().ok()?,
        None => 0,
    };
    let connection = header_value("Connection")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let keep_alive = if version == "HTTP/1.1" {
        !connection.split(',').any(|token| token.trim() == "close")
    } else {
        connection
            .split(',')
            .any(|token| token.trim() == "keep-alive")
    };
    Some(ParsedHead {
        method,
        url: target.to_string(),
        headers,
        body_len,
        keep_alive,
    })
}

fn write_plain_error(stream: &mut TcpStream, status: u16, reason: &str) -> std::io::Result<()> {
    let head =
        format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    stream.write_all(head.as_bytes())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Method {
    Get,
    Post,
    Other,
}

#[derive(Clone, Debug)]
struct Header {
    field: String,
    value: String,
}

impl Header {
    fn from_bytes(name: &[u8], value: &[u8]) -> Result<Header, ()> {
        let field = std::str::from_utf8(name)
            .map_err(|_| ())?
            .trim()
            .to_string();
        let value = std::str::from_utf8(value)
            .map_err(|_| ())?
            .trim()
            .to_string();
        if field.is_empty() || field.contains(['\r', '\n', ':']) || value.contains(['\r', '\n']) {
            return Err(());
        }
        Ok(Header { field, value })
    }
}

enum ResponseBody {
    Bytes(Vec<u8>),
    Reader(Box<dyn Read + Send>),
}

struct Response {
    status_code: u16,
    headers: Vec<Header>,
    body: ResponseBody,
    data_len: usize,
}

impl Response {
    fn empty(status: u16) -> Response {
        Response {
            status_code: status,
            headers: Vec::new(),
            body: ResponseBody::Bytes(Vec::new()),
            data_len: 0,
        }
    }

    fn from_data(data: Vec<u8>) -> Response {
        let len = data.len();
        Response {
            status_code: 200,
            headers: Vec::new(),
            body: ResponseBody::Bytes(data),
            data_len: len,
        }
    }

    fn with_status_code(mut self, code: u16) -> Response {
        self.status_code = code;
        self
    }

    fn with_header(mut self, header: Header) -> Response {
        self.headers.push(header);
        self
    }

    fn with_data<R: Read + Send + 'static>(mut self, reader: R, len: Option<usize>) -> Response {
        self.data_len = len.unwrap_or(0);
        self.body = ResponseBody::Reader(Box::new(reader));
        self
    }
}

fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        206 => "Partial Content",
        400 => "Bad Request",
        404 => "Not Found",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        507 => "Insufficient Storage",
        _ => "OK",
    }
}

struct Request {
    method: Method,
    url: String,
    headers: Vec<Header>,
    peer: Option<SocketAddr>,
    stream: TcpStream,
    buffer: Vec<u8>,
    body_remaining: usize,
    close_flag: Arc<AtomicBool>,
    responded: bool,
}

impl Request {
    fn url(&self) -> &str {
        &self.url
    }

    fn method(&self) -> Method {
        self.method
    }

    fn headers(&self) -> &[Header] {
        &self.headers
    }

    fn remote_addr(&self) -> Option<SocketAddr> {
        self.peer
    }

    fn as_reader(&mut self) -> &mut dyn Read {
        self
    }

    fn respond(mut self, resp: Response) -> std::io::Result<()> {
        if self.body_remaining > 0 {
            // Unread request body would make the next request on
            // this connection unparseable: close after replying.
            self.close_flag.store(true, Ordering::SeqCst);
        }
        let keep_alive = !self.close_flag.load(Ordering::SeqCst);
        let has_length = resp
            .headers
            .iter()
            .any(|h| h.field.eq_ignore_ascii_case("Content-Length"));
        let mut head = format!(
            "HTTP/1.1 {} {}\r\n",
            resp.status_code,
            status_reason(resp.status_code)
        );
        if !has_length {
            head.push_str(&format!("Content-Length: {}\r\n", resp.data_len));
        }
        for header in &resp.headers {
            head.push_str(&format!("{}: {}\r\n", header.field, header.value));
        }
        head.push_str(if keep_alive {
            "Connection: keep-alive\r\n\r\n"
        } else {
            "Connection: close\r\n\r\n"
        });
        self.stream.write_all(head.as_bytes())?;
        match resp.body {
            ResponseBody::Bytes(bytes) => {
                self.stream.write_all(&bytes)?;
            }
            ResponseBody::Reader(mut reader) => {
                let mut limited = reader.by_ref().take(resp.data_len as u64);
                std::io::copy(&mut limited, &mut self.stream)?;
            }
        }
        self.stream.flush()?;
        self.responded = true;
        Ok(())
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        if !self.responded || self.body_remaining > 0 {
            self.close_flag.store(true, Ordering::SeqCst);
        }
    }
}

impl Read for Request {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.body_remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let limit = buf.len().min(self.body_remaining);
        if !self.buffer.is_empty() {
            let take = self.buffer.len().min(limit);
            buf[..take].copy_from_slice(&self.buffer[..take]);
            self.buffer.drain(..take);
            self.body_remaining -= take;
            return Ok(take);
        }
        match self.stream.read(&mut buf[..limit]) {
            Ok(0) => Ok(0),
            Ok(n) => {
                self.body_remaining -= n;
                Ok(n)
            }
            Err(e) => Err(e),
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
    if let Ok(h) = Header::from_bytes(&b"X-Content-Type-Options"[..], &b"nosniff"[..]) {
        resp = resp.with_header(h);
    }
    if let Ok(h) = Header::from_bytes(&b"Content-Security-Policy"[..], LAN_CSP.as_bytes()) {
        resp = resp.with_header(h);
    }
    let _ = req.respond(resp);
}

fn send_text(req: Request, gate: &LiveGate, code: u16, text: &str) {
    send_bytes(
        req,
        gate,
        code,
        text.as_bytes().to_vec(),
        "text/plain",
        None,
    );
}

fn send_json(req: Request, gate: &LiveGate, code: u16, value: &serde_json::Value) {
    let body = serde_json::to_string(value)
        .unwrap_or_default()
        .into_bytes();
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

fn check_pin(snapshot: &HandlerSnapshot, ip: &str, given: &str) -> PinVerdict {
    // The verdict is decided under the lock; an added delay (see
    // below) is applied after the lock is released, so one delayed
    // attempt never blocks the bookkeeping for the others. The
    // comparison is against the PIN captured at accept time, and
    // only while that generation is still the running one: a
    // handler from an ended session records nothing and proves
    // nothing against a newer session's PIN.
    let (verdict, delay) = {
        let mut g = snapshot.inner.lock().unwrap();
        if !g.running || g.generation != snapshot.generation {
            return PinVerdict::Wrong;
        }
        if expire_if_passed(&mut g) {
            return PinVerdict::Wrong;
        }
        let now = Instant::now();
        g.global_failures
            .retain(|t| now.duration_since(*t) < LOCKOUT);
        // Bound the per-address bookkeeping: an address whose
        // failures have all aged out loses its entry outright,
        // so rotating source addresses cannot grow the map for
        // the whole session.
        g.failures.retain(|_, fails| {
            fails.retain(|t| now.duration_since(*t) < LOCKOUT);
            !fails.is_empty()
        });
        // A burst of wrong attempts across addresses arms a fixed
        // cooldown. During it, wrong attempts are refused without
        // being recorded (so the cooldown is never extended), and a
        // correct PIN still gets in after a short added delay: the
        // burst slows guessing down, it cannot lock out the right
        // PIN from a fresh address indefinitely.
        let cooldown_active = match g.global_lockout_until {
            Some(until) if now < until => true,
            Some(_) => {
                g.global_lockout_until = None;
                false
            }
            None => false,
        };
        let per_ip_locked = {
            let fails = g.failures.entry(ip.to_string()).or_default();
            fails.retain(|t| now.duration_since(*t) < LOCKOUT);
            fails.len() >= MAX_FAILS
        };
        if per_ip_locked {
            return PinVerdict::Locked;
        }
        // Compare the given bytes exactly: any suffix, prefix, or
        // decoding oddity is simply a wrong PIN.
        let given_bytes: Vec<u8> = given.bytes().collect();
        if constant_time_eq(&given_bytes, snapshot.pin.as_bytes()) {
            g.failures.remove(ip);
            (
                PinVerdict::Ok,
                if cooldown_active {
                    Some(GLOBAL_PIN_DELAY)
                } else {
                    None
                },
            )
        } else if cooldown_active {
            (PinVerdict::Locked, None)
        } else {
            g.global_failures.push(now);
            let global_tripped = g.global_failures.len() >= MAX_GLOBAL_FAILS;
            if global_tripped {
                g.global_lockout_until = Some(now + LOCKOUT);
                // The burst is spent: once the cooldown passes, the
                // budget starts from empty instead of re-tripping on
                // the failures that armed it.
                g.global_failures.clear();
            }
            let fails = g.failures.entry(ip.to_string()).or_default();
            fails.push(now);
            if global_tripped || fails.len() >= MAX_FAILS {
                (PinVerdict::Locked, None)
            } else {
                (PinVerdict::Wrong, None)
            }
        }
    };
    if let Some(delay) = delay {
        std::thread::sleep(delay);
    }
    verdict
}

/// Gate for `/api/*`: checks the PIN exactly once (recording failures
/// for the lockout) and answers 403 itself on rejection, returning the
/// request only when the PIN is accepted. Proving the PIN runs under
/// the small pre-auth bound with a short wait: attempts that cannot
/// get a pre-auth slot in time are turned away here, and once the PIN
/// passes the permit is released so the actual work never competes
/// for pre-auth slots. The PIN may travel as the `?pin=` query
/// parameter (the sync protocol) or as the `X-DarsPack-Pin` header
/// (the served browser page).
fn pin_gate(
    req: Request,
    gate: &LiveGate,
    snapshot: &HandlerSnapshot,
    params: &HashMap<String, Vec<String>>,
) -> Option<Request> {
    if !gate.is_live() {
        return None;
    }
    let Some(_preauth_permit) = snapshot
        .preauth_gate
        .acquire_timeout(gate, PREAUTH_ACQUIRE_TIMEOUT)
    else {
        send_error(req, gate, 503, "busy");
        return None;
    };
    let ip = req
        .remote_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let given = header(&req, "X-DarsPack-Pin")
        .or_else(|| param(params, "pin"))
        .unwrap_or_default();
    match check_pin(snapshot, &ip, &given) {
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

fn open_lib(root: &Path) -> Result<(Library, rusqlite::Connection), String> {
    // Serving paths open an existing catalog only: a folder without
    // one errors instead of gaining a fresh empty library. The
    // symbolic-link and existence refusal runs before any open,
    // and the library open itself creates nothing — no catalog,
    // no schema, no `files` folder — so a vanished or incomplete
    // library is refused as-is instead of being resurrected or
    // quietly repaired into shape. Opening alone does not refresh
    // availability flags; endpoints that report them refresh
    // explicitly (the sync manifest) or for their own result rows
    // (search).
    let db_path = root.join("catalog.db");
    if path_is_symlink(&db_path) || !db_path.is_file() {
        return Err(
            "کتابخانه در این پوشه پیدا نشد؛ پوشه‌ی کتابخانه وجود ندارد یا هنوز ساخته نشده است."
                .to_string(),
        );
    }
    let lib = Library::open_existing_readwrite_at(root)?;
    let conn = db::open_existing_readwrite(&lib.db_path())?;
    db::validate_expected_columns(&conn)?;
    Ok((lib, conn))
}

/// Refresh the availability flag for just the rows a search is
/// about to return: stat each returned row's stored file and
/// persist only stale flags. Rows outside the result keep their
/// stored flags until a listing refreshes them. The stored names
/// come from one query for the whole result set, and the flag
/// writes land in one IMMEDIATE transaction whose updates are
/// conditional on the flag still differing from the value the
/// search snapshot carried, so a concurrent repair of the same
/// rows is not overwritten by this pass. The session gate is
/// re-checked before the transaction commits; a stopped or expired
/// session writes nothing.
fn refresh_search_availability(
    lib: &Library,
    conn: &mut rusqlite::Connection,
    rows: &mut [search::SearchRow],
    gate: &LiveGate,
) {
    if rows.is_empty() || !gate.is_live() {
        return;
    }
    let files_dir = lib.root().join("files");
    let placeholders = rows.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!("SELECT id, stored_name FROM files WHERE id IN ({placeholders})");
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let stored_names: HashMap<i64, String> = {
        let Ok(mut stmt) = conn.prepare(&sql) else {
            return;
        };
        let collected = stmt
            .query_map(params_from_iter(ids.iter().copied()), |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .and_then(|mapped| mapped.collect::<Result<HashMap<_, _>, _>>());
        match collected {
            Ok(map) => map,
            Err(_) => return,
        }
    };

    // (id, desired availability, snapshot availability) per stale row.
    let mut updates: Vec<(i64, bool, bool)> = Vec::new();
    for row in rows.iter_mut() {
        let Some(stored_name) = stored_names.get(&row.id) else {
            continue;
        };
        let present = is_plain_stored_name(stored_name)
            && stored_file_path(&files_dir, stored_name)
                .map(|p| p.is_file())
                .unwrap_or(false);
        if present != row.available {
            updates.push((row.id, present, row.available));
            row.available = present;
        }
    }
    if updates.is_empty() || !gate.is_live() {
        return;
    }
    let Ok(tx) = conn.transaction_with_behavior(TransactionBehavior::Immediate) else {
        return;
    };
    for (id, present, expected) in &updates {
        let _ = tx.execute(
            "UPDATE files SET available = ?1 WHERE id = ?2 AND available <> ?3",
            params![
                if *present { 1 } else { 0 },
                id,
                if *expected { 1 } else { 0 }
            ],
        );
    }
    // The commit permit is held across the commit itself: a stop
    // or expiry landing by then rolls the transaction back as it
    // drops and writes nothing.
    let Some(_permit) = gate.hold() else {
        return;
    };
    let _ = tx.commit();
}

fn handle(req: Request, inner: Arc<Mutex<Inner>>, stop: Arc<AtomicBool>, generation: u64) {
    let gate = LiveGate::new(inner.clone(), stop, generation);
    if !gate.is_live() {
        return;
    }
    // One snapshot at accept: everything this request does from
    // here on addresses this session's PIN and root, never a
    // later session's.
    let Some(snapshot) = handler_snapshot(&gate) else {
        return;
    };
    let url = req.url().to_string();
    let (path, query_str) = match url.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (url.clone(), String::new()),
    };
    let params = parse_query(&query_str);

    match req.method() {
        Method::Get => handle_get(req, &path, &params, &gate, &snapshot),
        Method::Post => handle_post(req, &path, &params, &gate, &snapshot),
        _ => send_text(req, &gate, 404, "not found"),
    }
}

fn handle_get(
    req: Request,
    path: &str,
    params: &HashMap<String, Vec<String>>,
    gate: &LiveGate,
    snapshot: &HandlerSnapshot,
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
            send_bytes(
                req,
                gate,
                200,
                FAVICON_SVG.as_bytes().to_vec(),
                "image/svg+xml",
                None,
            );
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
            let Some(req) = pin_gate(req, gate, snapshot, params) else {
                return;
            };
            let root = snapshot.root.clone();
            match open_lib(&root) {
                Ok((_, conn)) => {
                    if gate.hold().is_none() {
                        return;
                    }
                    match sync::catalog_manifest(&conn) {
                        Ok(v) => send_json(req, gate, 200, &v),
                        Err(_) => send_error(req, gate, 500, "db"),
                    }
                }
                Err(_) => send_error(req, gate, 500, "db"),
            }
        }
        "/api/sync-manifest" => {
            let Some(req) = pin_gate(req, gate, snapshot, params) else {
                return;
            };
            let root = snapshot.root.clone();
            match open_lib(&root) {
                Ok((lib, conn)) => {
                    if gate.hold().is_none() {
                        return;
                    }
                    // This endpoint reports availability for every
                    // row and stats every stored file in any case,
                    // so refresh the flags explicitly here instead
                    // of paying for the pass on every open. The
                    // refresh commits only while this session's
                    // commit permit is live.
                    match lib
                        .reconcile_available_gated(&conn, Some(gate))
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
            let Some(req) = pin_gate(req, gate, snapshot, params) else {
                return;
            };
            let root = snapshot.root.clone();
            match open_lib(&root) {
                Ok((_, conn)) => {
                    if gate.hold().is_none() {
                        return;
                    }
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
            let Some(req) = pin_gate(req, gate, snapshot, params) else {
                return;
            };
            let root = snapshot.root.clone();
            match open_lib(&root) {
                Ok((lib, mut conn)) => {
                    if gate.hold().is_none() {
                        return;
                    }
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
                        refresh_search_availability(&lib, &mut conn, &mut found, gate);
                        found
                    });
                    let total =
                        search::search_total(&conn, &q, subject_id, kind.as_deref(), unclassified);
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
            let Some(req) = pin_gate(req, gate, snapshot, params) else {
                return;
            };
            let root = snapshot.root.clone();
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

fn apply_headers(mut resp: Response, headers: Vec<Header>) -> Response {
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
    if gate.hold().is_none() {
        return;
    }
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
    let files_dir = lib.root().join("files");
    let Some(path) = stored_file_path(&files_dir, &stored_name) else {
        return send_error(req, gate, 404, "file missing");
    };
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
                if let Ok(h) =
                    Header::from_bytes(&b"Content-Range"[..], format!("bytes */{size}").as_bytes())
                {
                    resp = resp.with_header(h);
                }
                if let Ok(h) = Header::from_bytes(&b"Content-Length"[..], &b"0"[..]) {
                    resp = resp.with_header(h);
                }
                if let Ok(h) = Header::from_bytes(&b"X-Content-Type-Options"[..], &b"nosniff"[..]) {
                    resp = resp.with_header(h);
                }
                if let Ok(h) =
                    Header::from_bytes(&b"Content-Security-Policy"[..], LAN_CSP.as_bytes())
                {
                    resp = resp.with_header(h);
                }
                let _ = req.respond(resp);
                return;
            }
        }
    }
    let length: u64 = if size == 0 { 0 } else { end - start + 1 };

    let ext = extension_of(&original_name);
    let active_content = ACTIVE_CONTENT_EXTS.contains(&ext.as_str());
    let ctype = if active_content {
        "application/octet-stream"
    } else {
        INLINE_TYPES
            .iter()
            .find(|(suffix, _)| *suffix == ext)
            .map(|(_, t)| *t)
            .unwrap_or("application/octet-stream")
    };
    let whitelisted = !active_content && INLINE_TYPES.iter().any(|(_, t)| *t == ctype);
    let disposition = if flag_param(params, "download") {
        "attachment"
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
    // Never let the browser second-guess the fixed type above into
    // something executable.
    push_header(&b"X-Content-Type-Options"[..], &b"nosniff"[..]);
    let disposition_value = format!(
        "{disposition}; filename*=UTF-8''{}",
        pct_encode_segment(&original_name)
    );
    push_header(&b"Content-Disposition"[..], disposition_value.as_bytes());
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
    let resp = apply_headers(Response::empty(status).with_data(reader, data_len), headers);
    let _ = req.respond(resp);
}

fn handle_post(
    req: Request,
    path: &str,
    params: &HashMap<String, Vec<String>>,
    gate: &LiveGate,
    snapshot: &HandlerSnapshot,
) {
    match path {
        "/api/upload" => {
            let Some(req) = pin_gate(req, gate, snapshot, params) else {
                return;
            };
            let root = snapshot.root.clone();
            handle_browser_upload(req, &root, params, gate);
        }
        "/api/sync-upload" => {
            let Some(req) = pin_gate(req, gate, snapshot, params) else {
                return;
            };
            let root = snapshot.root.clone();
            handle_sync_upload(req, &root, params, gate);
        }
        "/api/sync-meta" => {
            let Some(req) = pin_gate(req, gate, snapshot, params) else {
                return;
            };
            let root = snapshot.root.clone();
            handle_sync_meta(req, &root, gate);
        }
        _ => send_text(req, gate, 404, "not found"),
    }
}

fn upload_basename(name: &str) -> String {
    let cleaned: String = name
        .split(['/', '\\'])
        .next_back()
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

/// Unique staging directory for one upload: created fresh (never
/// `create_dir_all`, so a pre-planted link at a guessed path is
/// refused rather than followed) with owner-only permissions
/// where the platform supports them. A collision rolls a new
/// suffix and retries, bounded.
fn make_staging_dir(counter: u64) -> std::io::Result<PathBuf> {
    for attempt in 0..16u32 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "darspack-upload-{}-{counter}-{nanos}-{attempt}",
            std::process::id()
        ));
        let created = {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = std::fs::DirBuilder::new();
                builder.mode(0o700);
                builder.create(&dir)
            }
            #[cfg(not(unix))]
            {
                std::fs::create_dir(&dir)
            }
        };
        match created {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no unique staging directory",
    ))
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
    // Trailing dots and spaces are stripped by some filesystems
    // when the name is later used, so the extension is judged on
    // the trimmed name: the suffix a later open would act on.
    let trimmed = name.trim_end_matches(['.', ' ']);
    match trimmed.rfind('.') {
        Some(dot) if dot > 0 => trimmed[dot..].to_lowercase(),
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
    let tmp = make_staging_dir(n)
        .map_err(|e| e.to_string())?
        .join(staging_file_name(name));
    // create_new: a pre-existing entry at the staging path (for
    // example a planted link) is refused instead of written through.
    let mut out = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
    {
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
    // The body must finish by this deadline: checked before every
    // read, so a sender that stalls or trickles bytes past it is
    // aborted and its staging file removed below, instead of
    // holding a handler slot indefinitely.
    let deadline = Instant::now() + UPLOAD_BODY_DEADLINE;
    let result = loop {
        if !gate.is_live() {
            break Err("stopped".to_string());
        }
        if Instant::now() >= deadline {
            break Err("timeout".to_string());
        }
        match reader.read(&mut buffer) {
            Ok(0) => break Ok(()),
            Ok(read) => {
                hasher.update(&buffer[..read]);
                if out.write_all(&buffer[..read]).is_err() {
                    break Err("space".to_string());
                }
                written += read;
                if written > declared_len {
                    break Err("incomplete".to_string());
                }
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

/// Bounds for one sync metadata record, generous for real records
/// and small enough that no field can grow without limit: subject
/// 120 characters, school year 32, note 5000, at most 64 tags of
/// 100 characters each, chapter/lesson inside 1..=40 when present.
fn sync_meta_fields_bounded(meta: &SyncMeta) -> bool {
    let within = |value: &Option<String>, max: usize| {
        value
            .as_ref()
            .map(|s| s.chars().count() <= max)
            .unwrap_or(true)
    };
    let number_ok = |value: Option<i64>| value.map(|n| (1..=40).contains(&n)).unwrap_or(true);
    within(&meta.subject, 120)
        && within(&meta.school_year, 32)
        && within(&meta.note, 5000)
        && within(&meta.kind, 120)
        && number_ok(meta.chapter)
        && number_ok(meta.lesson)
        && meta.tags.len() <= 64
        && meta.tags.iter().all(|t| t.chars().count() <= 100)
}

fn handle_browser_upload(
    mut req: Request,
    root: &Path,
    params: &HashMap<String, Vec<String>>,
    gate: &LiveGate,
) {
    let name = upload_basename(&param(params, "name").unwrap_or_default());
    if name.chars().count() > MAX_UPLOAD_NAME_CHARS {
        return send_error(req, gate, 400, "name");
    }
    if BLOCKED_UPLOAD_EXTS.contains(&extension_of(&name).as_str()) {
        return send_error(req, gate, 415, BLOCKED_TYPE_MESSAGE);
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
    let lesson_hint = int_param(params, "lesson").filter(|n| (1..=40).contains(n));
    let subject_hint =
        param(params, "subject").filter(|s| !s.is_empty() && s.chars().count() <= 120);

    if !reserve_upload_bytes(gate, length as u64) {
        return send_error(req, gate, 413, "size");
    }
    let (tmp_path, _digest) = match stage_upload(&mut req, &name, length, gate) {
        Ok(v) => v,
        Err(e) if e == "timeout" => return send_error(req, gate, 408, "timeout"),
        Err(e) if e == "incomplete" || e == "stopped" => {
            return send_error(req, gate, 400, "incomplete")
        }
        Err(_) => return send_error(req, gate, 507, "space"),
    };

    if !gate.is_live() || path_is_symlink(&root.join("files")) {
        remove_stage(&tmp_path);
        if gate.is_live() {
            return send_error(req, gate, 500, "db");
        }
        return;
    }
    let (lib, mut conn) = match open_lib(root) {
        Ok(v) => v,
        Err(_) => {
            remove_stage(&tmp_path);
            return send_error(req, gate, 500, "db");
        }
    };
    let report = lib.import_paths_gated(
        &mut conn,
        &[tmp_path.to_string_lossy().into_owned()],
        None,
        false,
        false,
        Some(gate),
    );
    remove_stage(&tmp_path);
    let report = match report {
        Ok(r) => r,
        Err(_) => return send_error(req, gate, 500, "import"),
    };

    // Hold a commit permit across the metadata writes and the
    // log line below, so the session cannot end underneath them
    // between the liveness check and the writes landing.
    let Some(_permit) = gate.hold() else {
        return;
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
        ("duplicate", duplicate_message(&name, &skipped.duplicate_of))
    } else {
        return send_error(req, gate, 500, "import");
    };

    let _ = db::log(&conn, "web_upload", &name);
    drop(_permit);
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
    if name.chars().count() > MAX_UPLOAD_NAME_CHARS {
        return send_error(req, gate, 400, "name");
    }
    if BLOCKED_UPLOAD_EXTS.contains(&extension_of(&name).as_str()) {
        return send_error(req, gate, 415, BLOCKED_TYPE_MESSAGE);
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
    let sha_valid = expected_sha.len() == 64 && expected_sha.chars().all(|c| c.is_ascii_hexdigit());
    if !sha_valid {
        return send_error(req, gate, 400, "sha");
    }

    // Metadata bounds are checked before the body is staged, so an
    // out-of-bounds record is refused without spending disk or time
    // on the upload itself.
    let meta = SyncMeta {
        subject: param(params, "subject").filter(|s| !s.trim().is_empty()),
        chapter: int_param(params, "chapter"),
        lesson: int_param(params, "lesson"),
        kind: param(params, "kind").filter(|k| !k.is_empty()),
        school_year: param(params, "school_year").filter(|s| !s.trim().is_empty()),
        note: param(params, "note").filter(|n| !n.is_empty()),
        tags: params.get("tag").cloned().unwrap_or_default(),
    };
    if !sync_meta_fields_bounded(&meta) {
        return send_error(req, gate, 400, "meta");
    }
    if !reserve_upload_bytes(gate, length as u64) {
        return send_error(req, gate, 413, "size");
    }

    let (tmp_path, computed_sha) = match stage_upload(&mut req, &name, length, gate) {
        Ok(v) => v,
        Err(e) if e == "timeout" => return send_error(req, gate, 408, "timeout"),
        Err(e) if e == "incomplete" || e == "stopped" => {
            return send_error(req, gate, 400, "incomplete")
        }
        Err(_) => return send_error(req, gate, 507, "space"),
    };
    if computed_sha != expected_sha {
        remove_stage(&tmp_path);
        return send_error(req, gate, 400, "sha mismatch");
    }

    if !gate.is_live() || path_is_symlink(&root.join("files")) {
        remove_stage(&tmp_path);
        if gate.is_live() {
            return send_error(req, gate, 500, "db");
        }
        return;
    }
    let (lib, mut conn) = match open_lib(root) {
        Ok(v) => v,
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
        let report = lib.import_paths_gated(
            &mut conn,
            &[tmp_path.to_string_lossy().into_owned()],
            None,
            false,
            false,
            Some(gate),
        );
        remove_stage(&tmp_path);
        match report {
            Ok(r) if !r.imported.is_empty() => {
                let file_id = r.imported[0].file_id;
                // The name write lands only under a live commit
                // permit; a session that ended right after the
                // gated import committed keeps the staged name
                // and the merge below reports nothing applied.
                {
                    let _permit = gate.hold();
                    if _permit.is_some() {
                        set_original_name(&conn, file_id, &name);
                    }
                }
                // Same fill-blanks merge as the duplicate path: the
                // fresh row is blank, so the merge decides which
                // fields land, and only a successful merge reports
                // any of them as applied.
                match sync::apply_meta_fill_blanks_if_live(
                    &mut conn,
                    &computed_sha,
                    &meta,
                    Some(gate),
                ) {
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
                match sync::apply_meta_fill_blanks_if_live(
                    &mut conn,
                    &computed_sha,
                    &meta,
                    Some(gate),
                ) {
                    Ok((rows, applied, conflicts)) => (
                        "duplicate",
                        duplicate_message(&name, &dup),
                        applied,
                        conflicts,
                        rows,
                    ),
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
        match sync::apply_meta_fill_blanks_if_live(&mut conn, &computed_sha, &meta, Some(gate)) {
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
    // Chunked read with the session gate and a body deadline
    // re-checked between chunks: a sender that stalls past the
    // deadline is aborted here instead of holding the handler.
    let deadline = Instant::now() + SYNC_META_BODY_DEADLINE;
    let read_result = {
        let reader = req.as_reader();
        let mut buffer = [0u8; 16 * 1024];
        loop {
            if !gate.is_live() {
                break Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "sharing stopped",
                ));
            }
            if Instant::now() >= deadline {
                break Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "body deadline",
                ));
            }
            match reader.read(&mut buffer) {
                Ok(0) => break Ok(body.len()),
                Ok(read) => {
                    body.extend_from_slice(&buffer[..read]);
                    if body.len() > MAX_SYNC_META {
                        break Ok(body.len());
                    }
                }
                Err(e) => break Err(e),
            }
        }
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
    if value
        .get("tags")
        .and_then(|t| t.as_array())
        .map(|arr| arr.len() > 64)
        .unwrap_or(false)
    {
        return send_error(req, gate, 400, "meta");
    }
    let meta = SyncMeta {
        subject: value
            .get("subject")
            .and_then(|s| s.as_str())
            .map(str::to_string),
        chapter: value.get("chapter").and_then(|s| s.as_i64()),
        lesson: value.get("lesson").and_then(|s| s.as_i64()),
        kind: value
            .get("kind")
            .and_then(|s| s.as_str())
            .map(str::to_string),
        school_year: value
            .get("school_year")
            .and_then(|s| s.as_str())
            .map(str::to_string),
        note: value
            .get("note")
            .and_then(|s| s.as_str())
            .map(str::to_string),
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
    if !sync_meta_fields_bounded(&meta) {
        return send_error(req, gate, 400, "meta");
    }
    if !gate.is_live() {
        return;
    }
    let (_lib, mut conn) = match open_lib(root) {
        Ok(v) => v,
        Err(_) => return send_error(req, gate, 500, "db"),
    };
    match sync::apply_meta_fill_blanks_if_live(&mut conn, &sha, &meta, Some(gate)) {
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

let pinValue = '';
function pin() { return pinValue; }
function setPin(v) { pinValue = v; }
function url(path) { return path + (path.includes('?') ? '&' : '?') + 'pin=' + encodeURIComponent(pin()); }
function faNum(n) { return Number(n).toLocaleString('fa-IR'); }
function faSize(b) {
  if (b < 1024) return faNum(b) + ' B';
  if (b < 1024*1024) return faNum(Math.round(b/1024)) + ' KB';
  return faNum(Math.round(b/(1024*1024)*10)/10) + ' MB';
}

async function api(path) {
  const res = await fetch(path, { headers: { 'X-DarsPack-Pin': pin() } });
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
  $('pin').value = '';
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
    const params = new URLSearchParams({ name: file.name });
    const kind = $('up-kind').value;
    if (kind) params.set('kind', kind);
    const lesson = $('up-lesson').value.trim();
    if (lesson) params.set('lesson', lesson);
    const subject = $('up-subject').value.trim();
    if (subject) params.set('subject', subject);
    const line = document.createElement('div');
    try {
      const res = await fetch('/api/upload?' + params.toString(), { method: 'POST', body: file, headers: { 'X-DarsPack-Pin': pin() } });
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

    /// A live gate over a fresh running session, for tests that
    /// exercise gated paths without a server.
    fn test_gate() -> LiveGate {
        let inner = Arc::new(Mutex::new(Inner {
            running: true,
            ..Default::default()
        }));
        let generation = inner.lock().unwrap().generation;
        LiveGate::new(inner, Arc::new(AtomicBool::new(false)), generation)
    }

    #[test]
    fn lan_pin_gate_and_sync_endpoints() {
        let base = std::env::temp_dir().join(format!("darspack-lantest-{}", std::process::id()));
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
        let base =
            std::env::temp_dir().join(format!("darspack-lansearchrefresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        {
            let mut conn = lib.connect().unwrap();
            lib.seed_sample(&mut conn).unwrap();
        }
        let mut conn = lib.connect().unwrap();
        let gate = test_gate();
        let mut rows =
            crate::core::search::search(&conn, "", None, None, false, SEARCH_LIMIT).unwrap();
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
        refresh_search_availability(&lib, &mut conn, &mut rows[..1], &gate);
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

        refresh_search_availability(&lib, &mut conn, &mut rows, &gate);
        assert!(!rows[1].available);

        std::fs::write(&first_path, "back again\n").unwrap();
        refresh_search_availability(&lib, &mut conn, &mut rows, &gate);
        assert!(rows[0].available, "returned file reads available again");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn search_refresh_keeps_a_concurrent_connections_repair() {
        let base =
            std::env::temp_dir().join(format!("darspack-lansearchrace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        {
            let mut conn = lib.connect().unwrap();
            lib.seed_sample(&mut conn).unwrap();
        }
        let mut conn = lib.connect().unwrap();
        let gate = test_gate();
        let mut rows =
            crate::core::search::search(&conn, "", None, None, false, SEARCH_LIMIT).unwrap();
        let first_id = rows[0].id;
        let stored_name: String = conn
            .query_row(
                "SELECT stored_name FROM files WHERE id = ?1",
                rusqlite::params![first_id],
                |r| r.get(0),
            )
            .unwrap();
        std::fs::remove_file(lib.root().join("files").join(&stored_name)).unwrap();

        // A second connection repairs the flag first, as a
        // concurrent listing would. The refresh below works from
        // the older snapshot (available) and must land on the same
        // cleared flag, not restore the stale one.
        let other = lib.connect().unwrap();
        other
            .execute(
                "UPDATE files SET available = 0 WHERE id = ?1",
                rusqlite::params![first_id],
            )
            .unwrap();
        drop(other);

        refresh_search_availability(&lib, &mut conn, &mut rows[..1], &gate);
        assert!(!rows[0].available);
        let flag: i64 = conn
            .query_row(
                "SELECT available FROM files WHERE id = ?1",
                rusqlite::params![first_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(flag, 0, "the concurrent repair stays in place");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sync_manifest_reports_a_file_that_came_back_available() {
        let base =
            std::env::temp_dir().join(format!("darspack-lansyncback-{}", std::process::id()));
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
            assert!(!rows.iter().find(|f| f.id == victim_id).unwrap().available);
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
        let base = std::env::temp_dir().join(format!("darspack-lanauto-{}", std::process::id()));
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
        assert_eq!(upload_basename("C:\\dir\\جزوه ریاضی.pdf"), "جزوه ریاضی.pdf");
        assert_eq!(upload_basename("a/b/c.txt"), "c.txt");
        assert_eq!(upload_basename(""), "upload.bin");
        assert_eq!(upload_basename("a\u{0007}b.txt"), "ab.txt");
        assert_eq!(staging_file_name("a:b*c?.txt"), "a_b_c_.txt");
        assert_eq!(staging_file_name("x/y.txt "), "y.txt");
        // Each upload stages into its own freshly created
        // directory, and a second creation never lands on the
        // first one's path.
        let first = make_staging_dir(1).unwrap();
        let second = make_staging_dir(1).unwrap();
        assert_ne!(first, second);
        let _ = std::fs::remove_dir(&first);
        let _ = std::fs::remove_dir(&second);
    }

    #[test]
    fn uploads_keep_the_senders_original_name() {
        let base = std::env::temp_dir().join(format!("darspack-lannames-{}", std::process::id()));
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
            running: true,
            pin: "123456".to_string(),
            ..Default::default()
        }));
        for i in 0..MAX_GLOBAL_FAILS {
            let verdict = check_pin(&test_snapshot(&inner), &format!("10.0.0.{i}"), "000000");
            if i + 1 < MAX_GLOBAL_FAILS {
                assert!(
                    matches!(verdict, PinVerdict::Wrong),
                    "attempt {i} must stay Wrong"
                );
            } else {
                assert!(matches!(verdict, PinVerdict::Locked), "attempt {i} locks");
            }
        }
        // Wrong attempts during the cooldown stay refused, without
        // extending it.
        let verdict = check_pin(&test_snapshot(&inner), "10.9.9.8", "000000");
        assert!(matches!(verdict, PinVerdict::Locked));
        // The right PIN from a fresh address still gets in (after
        // the added delay): the burst slows guessing, it does not
        // lock out the correct PIN.
        let verdict = check_pin(&test_snapshot(&inner), "10.9.9.9", "123456");
        assert!(matches!(verdict, PinVerdict::Ok));
    }

    #[test]
    fn per_address_pin_lockout_blocks_only_that_address() {
        let inner = Arc::new(Mutex::new(Inner {
            running: true,
            pin: "123456".to_string(),
            ..Default::default()
        }));
        for _ in 0..MAX_FAILS - 1 {
            assert!(matches!(
                check_pin(&test_snapshot(&inner), "10.1.1.1", "000000"),
                PinVerdict::Wrong
            ));
        }
        assert!(matches!(
            check_pin(&test_snapshot(&inner), "10.1.1.1", "000000"),
            PinVerdict::Locked
        ));
        // That address stays locked even with the right PIN...
        assert!(matches!(
            check_pin(&test_snapshot(&inner), "10.1.1.1", "123456"),
            PinVerdict::Locked
        ));
        // ...while a fresh address is unaffected.
        assert!(matches!(
            check_pin(&test_snapshot(&inner), "10.2.2.2", "123456"),
            PinVerdict::Ok
        ));
    }

    #[test]
    fn gate_expires_at_deadline_and_after_stop() {
        // Deadline already reached: liveness ends the session in place.
        let inner = Arc::new(Mutex::new(Inner {
            running: true,
            pin: "123456".to_string(),
            deadline: Some(Instant::now()),
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        assert!(!session_live(&inner, &stop, 0));
        {
            let g = inner.lock().unwrap();
            assert!(!g.running);
            assert!(g.pin.is_empty(), "an expired session clears its PIN");
        }

        // Open deadline: traffic keeps the session live until stopped.
        let inner = Arc::new(Mutex::new(Inner {
            running: true,
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let gate = LiveGate::new(inner.clone(), stop.clone(), 0);
        assert!(gate.is_live());
        stop.store(true, Ordering::SeqCst);
        assert!(!gate.is_live());
    }

    #[test]
    fn restarted_session_refuses_the_previous_generation_gate() {
        let inner = Arc::new(Mutex::new(Inner {
            running: true,
            pin: "111111".to_string(),
            generation: 3,
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let old_gate = LiveGate::new(inner.clone(), stop.clone(), 3);
        assert!(old_gate.is_live());
        assert!(reserve_upload_bytes(&old_gate, 16));

        // The session ends and a new one starts: generation moves
        // on and a fresh stop flag is installed.
        {
            let mut g = inner.lock().unwrap();
            g.generation = next_generation(g.generation);
            g.pin = "222222".to_string();
            g.stop = Some(Arc::new(AtomicBool::new(false)));
            g.upload_bytes = 0;
        }
        assert!(!old_gate.is_live(), "old gate must not validate again");
        assert!(
            !reserve_upload_bytes(&old_gate, 16),
            "old gate must not reserve upload bytes"
        );

        let new_stop = inner.lock().unwrap().stop.clone().unwrap();
        let new_gate = LiveGate::new(inner.clone(), new_stop, 4);
        assert!(new_gate.is_live());
        assert!(reserve_upload_bytes(&new_gate, 16));
        assert!(!reserve_upload_bytes(
            &new_gate,
            SESSION_UPLOAD_CAP_BYTES + 1
        ));
    }

    #[test]
    fn commit_permit_holds_stop_until_it_is_dropped() {
        let shared = Arc::new(LanShared::default());
        let gate = {
            let mut g = shared.inner.lock().unwrap();
            g.running = true;
            g.pin = "123456".to_string();
            LiveGate::new(
                shared.inner.clone(),
                Arc::new(AtomicBool::new(false)),
                g.generation,
            )
        };
        let permit = gate.hold().expect("a live gate holds a permit");
        let (tx, rx) = std::sync::mpsc::channel();
        let stopper = {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let _ = tx.send(stop(&shared).running);
            })
        };
        // While the permit is held the stop cannot land, however
        // the threads are scheduled.
        assert!(rx.recv_timeout(Duration::from_millis(250)).is_err());
        drop(permit);
        let was_running = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("stop completes once the permit drops");
        assert!(!was_running);
        let _ = stopper.join();
        assert!(
            gate.hold().is_none(),
            "no permit is issued after the session ended"
        );
    }

    #[test]
    fn snapshot_keeps_addressing_the_session_that_accepted_it() {
        let inner = Arc::new(Mutex::new(Inner {
            running: true,
            pin: "111111".to_string(),
            root: PathBuf::from("root-a"),
            generation: 3,
            ..Default::default()
        }));
        let gate = LiveGate::new(inner.clone(), Arc::new(AtomicBool::new(false)), 3);
        let snapshot = handler_snapshot(&gate).expect("a live gate snapshots");
        assert_eq!(snapshot.root, PathBuf::from("root-a"));
        assert_eq!(snapshot.pin, "111111");

        // Sharing stops and starts again on a different root.
        {
            let mut g = inner.lock().unwrap();
            g.generation = next_generation(g.generation);
            g.pin = "222222".to_string();
            g.root = PathBuf::from("root-b");
        }
        assert!(
            handler_snapshot(&gate).is_none(),
            "the ended session snapshots nothing further"
        );
        assert!(gate.hold().is_none(), "the ended session commits nothing");
        assert!(
            matches!(
                check_pin(&snapshot, "10.9.9.9", "111111"),
                PinVerdict::Wrong
            ),
            "the old PIN proves nothing against the new session"
        );
        assert_eq!(snapshot.root, PathBuf::from("root-a"));
    }

    #[test]
    fn expired_session_reports_stopped_and_stays_stopped() {
        let base = std::env::temp_dir().join(format!("darspack-lanexpired-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        {
            let _conn = lib.connect().unwrap();
        }
        let shared = LanShared::default();
        let info = start(&shared, lib.root().to_path_buf(), true).unwrap();
        assert!(info.running);
        {
            let mut g = shared.inner.lock().unwrap();
            g.deadline = Some(Instant::now());
        }
        let reported = status(&shared);
        assert!(!reported.running, "an expired session is not running");
        assert!(reported.pin.is_empty());
        assert!(reported.urls.is_empty());
        assert!(!reported.auto_stop);
        let armed = set_auto_stop(&shared, true);
        assert!(!armed.running, "arming must not resurrect the session");
        assert!(armed.pin.is_empty());
        assert!(armed.urls.is_empty());
        let _ = stop(&shared);
        let _ = std::fs::remove_dir_all(&base);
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
        let path =
            std::env::temp_dir().join(format!("darspack-rangetest-{}.txt", std::process::id()));
        std::fs::write(&path, b"abcdefghij").unwrap();
        let inner = Arc::new(Mutex::new(Inner {
            running: true,
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let gate = LiveGate::new(inner, stop.clone(), 0);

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
        let base =
            std::env::temp_dir().join(format!("darspack-lansyncmeta-{}", std::process::id()));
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

    #[test]
    fn lan_paths_on_a_missing_catalog_create_nothing() {
        let base = std::env::temp_dir().join(format!("darspack-lanmissing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        // The library folder itself is never created.
        let root = base.join("library");
        let shared = LanShared::default();
        let info = start(&shared, root.clone(), true).unwrap();

        // A read on the missing catalog fails...
        let resp = raw_http(
            info.port,
            &format!(
                "GET /api/manifest?pin={} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
                info.pin
            ),
        );
        assert_eq!(status_of(&resp), 500, "resp: {resp}");

        // ...and so does a write; neither may create the catalog
        // or the files folder.
        let sha = "a".repeat(64);
        let body = format!("{{\"sha256\":\"{sha}\",\"subject\":\"هنر\"}}");
        let resp = raw_http(
            info.port,
            &format!(
                "POST /api/sync-meta?pin={} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                info.pin,
                body.len(),
                body
            ),
        );
        assert_eq!(status_of(&resp), 500, "resp: {resp}");
        assert!(!root.join("catalog.db").exists());
        assert!(!root.join("files").exists());

        let _ = stop(&shared);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn active_content_uploads_are_refused() {
        let base = std::env::temp_dir().join(format!("darspack-lanactive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        {
            let _conn = lib.connect().unwrap();
        }
        let root = lib.root().to_path_buf();
        let shared = LanShared::default();
        let info = start(&shared, root, true).unwrap();

        for name in [
            "page.html",
            "PAGE.HTML",
            "icon.svg",
            "page.xhtml",
            "data.xml",
        ] {
            let body = "<html>body</html>";
            let resp = raw_http(
                info.port,
                &format!(
                    "POST /api/upload?pin={}&name={} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    info.pin,
                    pct_encode_segment(name),
                    body.len(),
                    body
                ),
            );
            assert_eq!(status_of(&resp), 415, "{name} resp: {resp}");
            assert!(
                resp.contains("پذیرفته نمی‌شود"),
                "{name} must carry the Persian refusal: {resp}"
            );
        }

        // The sync upload endpoint refuses the same types.
        use sha2::Digest as _;
        let body = b"<svg></svg>";
        let sha: String = sha2::Sha256::digest(body)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let resp = raw_http(
            info.port,
            &format!(
                "POST /api/sync-upload?pin={}&name={}&sha256={} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                info.pin,
                pct_encode_segment("drawing.svg"),
                sha,
                body.len(),
                std::str::from_utf8(body).unwrap()
            ),
        );
        assert_eq!(status_of(&resp), 415, "resp: {resp}");

        let _ = stop(&shared);
        let conn = lib.connect().unwrap();
        assert_eq!(
            lib.list_files(&conn).unwrap().len(),
            0,
            "no refused upload is imported"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sync_meta_overlong_fields_are_rejected() {
        let base =
            std::env::temp_dir().join(format!("darspack-lanmetabounds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        {
            let mut conn = lib.connect().unwrap();
            lib.seed_sample(&mut conn).unwrap();
        }
        let root = lib.root().to_path_buf();
        let sha: String = {
            let conn = lib.connect().unwrap();
            conn.query_row(
                "SELECT sha256 FROM files WHERE subject_id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        let shared = LanShared::default();
        let info = start(&shared, root, true).unwrap();

        let long_subject = "x".repeat(121);
        let body = format!("{{\"sha256\":\"{sha}\",\"subject\":\"{long_subject}\"}}");
        let resp = raw_http(
            info.port,
            &format!(
                "POST /api/sync-meta?pin={} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                info.pin,
                body.len(),
                body
            ),
        );
        assert_eq!(status_of(&resp), 400, "resp: {resp}");

        let _ = stop(&shared);
        let conn = lib.connect().unwrap();
        let subject_id: Option<i64> = conn
            .query_row(
                "SELECT subject_id FROM files WHERE sha256 = ?1",
                params![sha],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(subject_id, None, "the overlong record stored nothing");
        let _ = std::fs::remove_dir_all(&base);
    }
    #[test]
    fn stopping_sharing_closes_a_stalled_connection() {
        let base = std::env::temp_dir().join(format!("darspack-lanstall-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("library");
        let shared = LanShared::default();
        let info = start(&shared, root.clone(), true).unwrap();
        // A peer that sends headers and part of a body then stalls
        // must not keep its connection open after the session stops.
        let mut stream = TcpStream::connect(("127.0.0.1", info.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let request = format!(
            "POST /api/upload?pin={}&name=stall.txt HTTP/1.1\r\nHost: x\r\nContent-Length: 1000000\r\n\r\npartial",
            info.pin
        );
        stream.write_all(request.as_bytes()).unwrap();
        stream.flush().unwrap();
        std::thread::sleep(Duration::from_millis(150));
        let started = Instant::now();
        let _ = stop(&shared);
        let mut buf = [0u8; 64];
        let _ = stream.read(&mut buf);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "stop did not close the stalled connection: {:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
