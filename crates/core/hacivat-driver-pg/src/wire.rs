//! The wire observer (Task 10, B2, B3, B8, B9, Q11, Q12): a layer on the decrypted side of the
//! injected stream that reads backend messages as they pass to `tokio-postgres`.
//!
//! - **Insecure-auth guard (B8, Q20).** An `AuthenticationCleartextPassword` (`R`, code 3) or
//!   `AuthenticationMD5Password` (`R`, code 5) under [`InsecureAuth::RefuseUnlessVerified`],
//!   when the TLS outcome is not `Full`, `CaOnly` or `Pinned`, fails the read with an
//!   [`InsecureAuthRefusedMarker`] before `tokio-postgres` sees the message, so no password
//!   response is ever written. The check runs on every `R` message, also after
//!   `AuthenticationOk` (a legitimate server never sends one there).
//! - **Backend PID (Q11).** `BackendKeyData` (`K`) after `AuthenticationOk` and before the first
//!   `ReadyForQuery`: `tokio-postgres` keeps the PID private.
//! - **Transaction status (Q12).** Every `ReadyForQuery` (`Z`) after `AuthenticationOk` records
//!   its status byte and advances a counter. The write side counts the frontend messages that
//!   each draw exactly one `ReadyForQuery` (`Query`, `Sync`, `FunctionCall`), so after an error
//!   (`tokio-postgres` returns at `ErrorResponse`, before the `Z` is read) the caller waits
//!   until every one has been answered, and the status is then exact.
//! - **Command tag.** The text of the last `CommandComplete` (first 64 bytes), which the
//!   read-only guard's post-check reads (`INSERT 0 1`, `CREATE TABLE`).
//! - **Client encoding (## m5-sec1, ADR 0005 `## m5-sec1`).** The last `ParameterStatus` of
//!   `client_encoding` (first 64 bytes of the message): the server reports every change of it,
//!   a rollback's included, before the request's `ReadyForQuery`, and the observer reads it
//!   before `tokio-postgres` does. `Exec::pin_encoding` reads it before a send.
//! - **COPY FROM STDIN (fix round 1, I1).** `tokio-postgres` fails a request that meets a
//!   `CopyInResponse` (`G`) or `CopyBothResponse` (`W`), and the server would wait in copy-in
//!   mode for data that never comes, with no `ReadyForQuery`. The observer answers it itself
//!   with a `CopyFail`, followed by a `Sync` when the statement came through the extended
//!   protocol and its own `Sync` already started out (the server ignores that one during
//!   copy-in, then discards until the next one); a `Sync` not yet written follows the
//!   `CopyFail` and ends the discard itself, so exactly one `Sync` counts (R1). The server ends the copy with `ErrorResponse` and exactly one
//!   `ReadyForQuery`, which completes the failed request in `tokio-postgres` and in the count
//!   below, so the connection stays usable and the status exact. The bytes go out on a frontend
//!   message boundary only, never inside a message `tokio-postgres` is writing.
//!
//! **Layering (Q12).** Without TLS the raw observer runs [`ObserverMode::Framed`] from the
//! start. With an `SSLRequest` it starts in [`ObserverMode::AwaitSslResponse`] and sees only the
//! one-byte answer: after `S` it turns [`ObserverMode::Passthrough`] (the bytes that follow are
//! TLS records) and a second, framed observer runs above rustls on the decrypted side; after
//! `N` it frames the plaintext itself. Both observers share one [`WireState`].
//!
//! Framing is one type byte and a big-endian `i32` length that counts itself; a length below 4
//! or above 1 GiB is `InvalidData`. Message bodies are skipped by count: only the first bytes of
//! `R`, `K`, `Z`, `C` and `S` bodies are copied, into a fixed buffer.

use std::error::Error;
use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use hacivat_driver::{InsecureAuth, TxStatus};
use hacivat_net::TlsVerified;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::Notify;

/// The largest message length accepted (the length field counts itself).
const MAX_LEN: u32 = 1 << 30;
/// How many bytes of a `CommandComplete` tag are kept.
const TAG_CAP: usize = 64;
/// How long a caller waits for the outstanding `ReadyForQuery` messages after an error.
pub(crate) const SETTLE: Duration = Duration::from_secs(1);
/// The reason the observer gives the server when it refuses a `COPY … FROM STDIN`.
const COPY_FAIL_REASON: &[u8] = b"COPY FROM STDIN is not supported yet";
/// `CopyFail` (header, reason, NUL) plus an optional `Sync`.
const INJECT_CAP: usize = 64;

/// The inner value of the `io::Error` that refuses an insecure password request (B8). It maps
/// to `RawErrorKind::InsecureAuthRefused`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InsecureAuthRefusedMarker;

impl fmt::Display for InsecureAuthRefusedMarker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the server asked for the password by an insecure method")
    }
}

impl Error for InsecureAuthRefusedMarker {}

/// The inner value of the `io::Error` that refuses a plaintext answer to the `SSLRequest` of a
/// stream that must run TLS (a cancel request of a TLS session).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TlsRefusedMarker;

impl fmt::Display for TlsRefusedMarker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the server declined TLS on a stream that requires it")
    }
}

impl Error for TlsRefusedMarker {}

/// What an observer does with the bytes it sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObserverMode {
    /// The next byte read answers the `SSLRequest`: `S` turns `Passthrough`, anything else
    /// `Framed` (as `tokio-postgres` reads it).
    AwaitSslResponse,
    /// Like `AwaitSslResponse`, but only `S` is accepted: anything else fails the read (a
    /// cancel request of a session that ran over TLS never goes out in plaintext).
    AwaitSslAccept,
    /// Backend messages are framed and observed.
    Framed,
    /// TLS records: nothing is observed.
    Passthrough,
}

/// The `CommandComplete` tag buffer.
#[derive(Debug, Clone, Copy)]
struct Tag {
    bytes: [u8; TAG_CAP],
    len: usize,
}

/// How [`WireState::settle`] ended (round 1 re-review, R3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Settled {
    /// Every `ReadyForQuery` owed arrived: the status is exact.
    Synced,
    /// The connection ended first (a FATAL error, the server closing it).
    Closed,
    /// The bound expired with `ReadyForQuery` messages still owed.
    Expired,
}

/// What the observers of one connection share (Q11, Q12).
pub struct WireState {
    policy: InsecureAuth,
    /// The TLS outcome of this connection's handshake, captured when it finished.
    outcome: Mutex<Option<TlsVerified>>,
    auth_ok: AtomicBool,
    /// The backend PID; 0 until `BackendKeyData` (PostgreSQL never uses PID 0).
    pid: AtomicI32,
    /// The last `ReadyForQuery` status byte.
    status: AtomicU8,
    /// `ReadyForQuery` messages read since `AuthenticationOk`.
    ready: AtomicU64,
    /// `ReadyForQuery` messages owed: 1 for the startup, plus one per `Query`, `Sync` or
    /// `FunctionCall` written.
    expected: AtomicU64,
    closed: AtomicBool,
    notify: Notify,
    tag: Mutex<Option<Tag>>,
    // ## m2b-t10 fix round 1
    /// The status could not be resynchronized (I2): the connection is never used again, and
    /// `tx()` reports `Failed`, never a stale status.
    broken: AtomicBool,
    /// The observer refused a `COPY … FROM STDIN` since [`WireState::take_copy_refused`] (I1).
    copy_refused: AtomicBool,
    // ## m5-sec1
    /// The `client_encoding` the server last reported (`ParameterStatus`): [`ENCODING_UNREPORTED`],
    /// [`ENCODING_UTF8`] or [`ENCODING_OTHER`].
    client_encoding: AtomicU8,
}

// ## m5-sec1
/// No `ParameterStatus` of `client_encoding` yet: the startup asked for `UTF8`
/// (`tokio-postgres` sends `client_encoding=UTF8`, which outranks every role, database and
/// server setting), and every PostgreSQL server reports it before its first `ReadyForQuery`.
const ENCODING_UNREPORTED: u8 = 0;
/// The server reported `UTF8` (or its alias `UNICODE`).
const ENCODING_UTF8: u8 = 1;
/// The server reported anything else, or a value the observer could not read whole.
const ENCODING_OTHER: u8 = 2;

/// Whether the server reads text sent in client encoding `name` as Hacivat lexed it: `UTF8`
/// and its alias `UNICODE` only, ASCII case folded. Anything else is pinned again before a
/// statement with a non-ASCII byte is sent (`Exec::pin_encoding`).
pub fn encoding_lexes_as_utf8(name: &str) -> bool {
    name.eq_ignore_ascii_case("UTF8") || name.eq_ignore_ascii_case("UNICODE")
}

impl fmt::Debug for WireState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireState")
            .field("policy", &self.policy)
            .field("auth_ok", &self.auth_ok.load(Ordering::SeqCst))
            .field("ready", &self.ready.load(Ordering::SeqCst))
            .field("expected", &self.expected.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl WireState {
    pub fn new(policy: InsecureAuth) -> Arc<WireState> {
        Arc::new(WireState {
            policy,
            outcome: Mutex::new(None),
            auth_ok: AtomicBool::new(false),
            pid: AtomicI32::new(0),
            status: AtomicU8::new(b'I'),
            ready: AtomicU64::new(0),
            expected: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            notify: Notify::new(),
            tag: Mutex::new(None),
            broken: AtomicBool::new(false),
            copy_refused: AtomicBool::new(false),
            // ## m5-sec1
            client_encoding: AtomicU8::new(ENCODING_UNREPORTED),
        })
    }

    /// Records the outcome of the TLS handshake this connection runs over.
    pub fn set_outcome(&self, outcome: Option<TlsVerified>) {
        *self.outcome.lock().unwrap_or_else(PoisonError::into_inner) = outcome;
    }

    /// The TLS outcome captured after the handshake (`None` without TLS).
    pub fn outcome(&self) -> Option<TlsVerified> {
        *self.outcome.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a password may go out by cleartext or MD5 (B8, Q20): outcome-based, never
    /// mode-based.
    pub fn allows_insecure_auth(&self) -> bool {
        self.policy == InsecureAuth::Allow
            || matches!(
                self.outcome(),
                Some(TlsVerified::Full | TlsVerified::CaOnly | TlsVerified::Pinned)
            )
    }

    /// The transaction status of the last `ReadyForQuery`; `Failed` once the connection is
    /// broken (a rollback is harmless, a stale `Idle` is not).
    pub fn tx(&self) -> TxStatus {
        if self.is_broken() {
            return TxStatus::Failed;
        }
        match self.status.load(Ordering::SeqCst) {
            b'T' => TxStatus::InTx,
            b'E' => TxStatus::Failed,
            _ => TxStatus::Idle,
        }
    }

    /// The backend PID from `BackendKeyData` (Q11).
    pub fn backend_pid(&self) -> Option<i32> {
        Some(self.pid.load(Ordering::SeqCst)).filter(|p| *p != 0)
    }

    /// `ReadyForQuery` messages read since `AuthenticationOk`.
    pub fn ready_count(&self) -> u64 {
        self.ready.load(Ordering::SeqCst)
    }

    /// Whether every `Query`, `Sync` and `FunctionCall` written has had its `ReadyForQuery`
    /// (or the connection ended).
    pub fn synced(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
            || self.ready.load(Ordering::SeqCst) >= self.expected.load(Ordering::SeqCst)
    }

    /// The text of the last `CommandComplete` since [`WireState::clear_tag`].
    pub fn last_tag(&self) -> Option<String> {
        let tag = *self.tag.lock().unwrap_or_else(PoisonError::into_inner);
        tag.map(|t| String::from_utf8_lossy(&t.bytes[..t.len]).into_owned())
    }

    pub fn clear_tag(&self) {
        *self.tag.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The connection ended: nobody waits for a `ReadyForQuery` any more.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// Marks the connection unusable (I2).
    pub fn mark_broken(&self) {
        self.broken.store(true, Ordering::SeqCst);
        self.close();
    }

    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::SeqCst)
    }

    /// Whether the observer refused a `COPY … FROM STDIN` since the last call.
    pub fn take_copy_refused(&self) -> bool {
        self.copy_refused.swap(false, Ordering::SeqCst)
    }

    // ## m5-sec1
    /// Whether the server's client encoding, as it last reported it, lexes as UTF-8
    /// ([`encoding_lexes_as_utf8`]); before any report, the startup's `UTF8`.
    pub fn client_encoding_is_utf8(&self) -> bool {
        self.client_encoding.load(Ordering::SeqCst) != ENCODING_OTHER
    }

    /// A `ParameterStatus` body (`name NUL value NUL`), or its first bytes: only
    /// `client_encoding` is kept. A value cut short by the capture is not one the observer can
    /// vouch for.
    fn on_parameter(&self, body: &[u8]) {
        let mut parts = body.splitn(3, |b| *b == 0);
        if parts.next() != Some(b"client_encoding".as_slice()) {
            return;
        }
        let value = parts.next();
        let whole = parts.next().is_some();
        let utf8 = whole
            && value
                .and_then(|v| std::str::from_utf8(v).ok())
                .is_some_and(encoding_lexes_as_utf8);
        self.client_encoding.store(
            if utf8 { ENCODING_UTF8 } else { ENCODING_OTHER },
            Ordering::SeqCst,
        );
    }

    /// Waits until [`WireState::synced`], at most `limit`, and says how the wait ended.
    pub(crate) async fn settle(&self, limit: Duration) -> Settled {
        let wait = async {
            loop {
                let mut notified = std::pin::pin!(self.notify.notified());
                notified.as_mut().enable();
                if self.synced() {
                    return;
                }
                notified.await;
            }
        };
        let expired = tokio::time::timeout(limit, wait).await.is_err();
        if self.closed.load(Ordering::SeqCst) {
            Settled::Closed
        } else if expired {
            Settled::Expired
        } else {
            Settled::Synced
        }
    }

    fn on_auth_ok(&self) {
        if !self.auth_ok.swap(true, Ordering::SeqCst) {
            // The startup's own ReadyForQuery.
            self.expected.store(1, Ordering::SeqCst);
        }
    }

    fn on_ready(&self, status: u8) -> io::Result<()> {
        if !matches!(status, b'I' | b'T' | b'E') {
            return Err(invalid("unknown transaction status"));
        }
        if self.auth_ok.load(Ordering::SeqCst) {
            self.status.store(status, Ordering::SeqCst);
            self.ready.fetch_add(1, Ordering::SeqCst);
            self.notify.notify_waiters();
        }
        Ok(())
    }

    fn on_key_data(&self, pid: i32) {
        if self.auth_ok.load(Ordering::SeqCst) && self.ready.load(Ordering::SeqCst) == 0 {
            self.pid.store(pid, Ordering::SeqCst);
        }
    }

    fn on_tag(&self, bytes: &[u8]) {
        let body = bytes.split(|b| *b == 0).next().unwrap_or_default();
        let mut tag = Tag {
            bytes: [0; TAG_CAP],
            len: body.len().min(TAG_CAP),
        };
        tag.bytes[..tag.len].copy_from_slice(&body[..tag.len]);
        *self.tag.lock().unwrap_or_else(PoisonError::into_inner) = Some(tag);
    }
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// How many leading body bytes a backend message type needs observed.
fn wanted(typ: u8) -> usize {
    match typ {
        b'R' | b'K' => 4,
        b'Z' => 1,
        // ## m5-sec1: `ParameterStatus` (`client_encoding\0UTF8\0` fits).
        b'C' | b'S' => TAG_CAP,
        _ => 0,
    }
}

/// The backend message framer: a 5-byte header, then the body skipped by count with its first
/// bytes copied.
#[derive(Debug, Clone, Copy)]
struct Reader {
    header: [u8; 5],
    header_len: usize,
    /// Body bytes still to come.
    left: u32,
    capture: [u8; TAG_CAP],
    capture_len: usize,
    capture_want: usize,
    acted: bool,
    /// A `CopyInResponse` or `CopyBothResponse` arrived after authentication (I1).
    copy_in: bool,
}

impl Reader {
    fn new() -> Reader {
        Reader {
            header: [0; 5],
            header_len: 0,
            left: 0,
            capture: [0; TAG_CAP],
            capture_len: 0,
            capture_want: 0,
            acted: false,
            copy_in: false,
        }
    }

    fn typ(&self) -> u8 {
        self.header[0]
    }

    fn feed(&mut self, mut data: &[u8], state: &WireState) -> io::Result<()> {
        while !data.is_empty() {
            if self.header_len < 5 {
                let n = (5 - self.header_len).min(data.len());
                self.header[self.header_len..self.header_len + n].copy_from_slice(&data[..n]);
                self.header_len += n;
                data = &data[n..];
                if self.header_len == 5 {
                    let len = u32::from_be_bytes([
                        self.header[1],
                        self.header[2],
                        self.header[3],
                        self.header[4],
                    ]);
                    if !(4..=MAX_LEN).contains(&len) {
                        return Err(invalid("invalid message length"));
                    }
                    self.left = len - 4;
                    self.capture_len = 0;
                    self.capture_want = wanted(self.typ()).min(self.left as usize);
                    self.acted = false;
                    self.after_bytes(state)?;
                }
                continue;
            }
            let n = (self.left as usize).min(data.len());
            let copy = (self.capture_want - self.capture_len).min(n);
            self.capture[self.capture_len..self.capture_len + copy].copy_from_slice(&data[..copy]);
            self.capture_len += copy;
            self.left -= n as u32;
            data = &data[n..];
            self.after_bytes(state)?;
        }
        Ok(())
    }

    /// Acts once the captured prefix is complete (`R`, `K`, `Z`) or the message ended (`C`,
    /// `S`), then starts the next header when the body is done.
    fn after_bytes(&mut self, state: &WireState) -> io::Result<()> {
        let typ = self.typ();
        let captured = self.capture_len == self.capture_want;
        let ready = if matches!(typ, b'C' | b'S') {
            self.left == 0
        } else {
            captured
        };
        if ready && !self.acted {
            self.acted = true;
            self.act(typ, state)?;
        }
        if self.left == 0 {
            self.header_len = 0;
        }
        Ok(())
    }

    fn act(&mut self, typ: u8, state: &WireState) -> io::Result<()> {
        let prefix = &self.capture[..self.capture_len];
        let int = || {
            prefix
                .get(..4)
                .map(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        };
        match typ {
            b'R' => match int() {
                Some(0) => state.on_auth_ok(),
                Some(3 | 5) if !state.allows_insecure_auth() => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        InsecureAuthRefusedMarker,
                    ));
                }
                _ => {}
            },
            b'K' => {
                if let Some(pid) = int() {
                    state.on_key_data(pid);
                }
            }
            b'Z' => match prefix.first() {
                Some(status) => state.on_ready(*status)?,
                None => return Err(invalid("ReadyForQuery without a status")),
            },
            b'C' => state.on_tag(prefix),
            // ## m5-sec1
            b'S' => state.on_parameter(prefix),
            b'G' | b'W' if state.auth_ok.load(Ordering::SeqCst) => {
                state.copy_refused.store(true, Ordering::SeqCst);
                self.copy_in = true;
            }
            _ => {}
        }
        Ok(())
    }
}

/// The frontend message framer (after `AuthenticationOk` only: the startup messages carry no
/// type byte). It counts the messages that each draw one `ReadyForQuery`.
#[derive(Debug, Clone, Copy)]
struct Writer {
    active: bool,
    header: [u8; 5],
    header_len: usize,
    left: u32,
    /// The type of the last statement-running message written: `Q` (simple) or `E`
    /// (extended `Execute`).
    last_command: u8,
    // ## m2b-t10 round 1 re-review (R1)
    /// A `Sync` was written (its type byte at least) since the last `Execute`.
    sync_since_execute: bool,
}

impl Writer {
    /// Bytes until the next message boundary: 0 on a boundary, else what is left of the
    /// header, else of the body.
    fn until_boundary(&self) -> usize {
        match self.header_len {
            0 => 0,
            n if n < 5 => 5 - n,
            _ => self.left as usize,
        }
    }

    fn feed(&mut self, mut data: &[u8], state: &WireState) {
        if !self.active {
            // Nothing is written between the server's AuthenticationOk and the first request,
            // so the first write after it starts on a message boundary.
            if !state.auth_ok.load(Ordering::SeqCst) {
                return;
            }
            self.active = true;
        }
        while !data.is_empty() {
            if self.header_len < 5 {
                if self.header_len == 0 && matches!(data[0], b'Q' | b'S' | b'F') {
                    state.expected.fetch_add(1, Ordering::SeqCst);
                }
                if self.header_len == 0 && matches!(data[0], b'Q' | b'E') {
                    self.last_command = data[0];
                }
                if self.header_len == 0 {
                    match data[0] {
                        b'E' => self.sync_since_execute = false,
                        b'S' => self.sync_since_execute = true,
                        _ => {}
                    }
                }
                let n = (5 - self.header_len).min(data.len());
                self.header[self.header_len..self.header_len + n].copy_from_slice(&data[..n]);
                self.header_len += n;
                data = &data[n..];
                if self.header_len == 5 {
                    let len = u32::from_be_bytes([
                        self.header[1],
                        self.header[2],
                        self.header[3],
                        self.header[4],
                    ]);
                    self.left = len.saturating_sub(4);
                    if self.left == 0 {
                        self.header_len = 0;
                    }
                }
                continue;
            }
            let n = (self.left as usize).min(data.len());
            self.left -= n as u32;
            data = &data[n..];
            if self.left == 0 {
                self.header_len = 0;
            }
        }
    }
}

/// A stream wrapper that observes the PostgreSQL protocol as it passes (see the module docs).
pub struct Observer<S> {
    inner: S,
    state: Arc<WireState>,
    mode: ObserverMode,
    reader: Reader,
    writer: Writer,
    /// Frontend bytes the observer itself must send (`CopyFail`, I1), and how many went out.
    inject: [u8; INJECT_CAP],
    inject_len: usize,
    inject_pos: usize,
    /// The injected bytes went out but are not flushed yet.
    inject_flush: bool,
}

impl<S> fmt::Debug for Observer<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Observer")
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl<S> Observer<S> {
    pub fn new(inner: S, state: Arc<WireState>, mode: ObserverMode) -> Observer<S> {
        Observer {
            inner,
            state,
            mode,
            reader: Reader::new(),
            writer: Writer {
                active: false,
                header: [0; 5],
                header_len: 0,
                left: 0,
                last_command: 0,
                sync_since_execute: false,
            },
            inject: [0; INJECT_CAP],
            inject_len: 0,
            inject_pos: 0,
            inject_flush: false,
        }
    }

    pub fn state(&self) -> &Arc<WireState> {
        &self.state
    }

    pub fn mode(&self) -> ObserverMode {
        self.mode
    }

    pub fn get_ref(&self) -> &S {
        &self.inner
    }

    pub fn get_mut(&mut self) -> &mut S {
        &mut self.inner
    }

    /// Observes bytes just read.
    fn observe_read(&mut self, data: &[u8]) -> io::Result<()> {
        let mut data = data;
        if matches!(
            self.mode,
            ObserverMode::AwaitSslResponse | ObserverMode::AwaitSslAccept
        ) {
            let Some((&answer, rest)) = data.split_first() else {
                return Ok(());
            };
            if answer == b'S' {
                // Everything after `S` is TLS: never framed here (Q12).
                self.mode = ObserverMode::Passthrough;
                return Ok(());
            }
            if self.mode == ObserverMode::AwaitSslAccept {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    TlsRefusedMarker,
                ));
            }
            self.mode = ObserverMode::Framed;
            data = rest;
        }
        match self.mode {
            ObserverMode::Framed => {
                self.reader.feed(data, &self.state)?;
                if std::mem::take(&mut self.reader.copy_in) {
                    self.queue_copy_fail();
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Queues `CopyFail` for the copy just refused, and a `Sync` after an extended `Execute`
    /// whose own `Sync` already started out (the server ignores that one in copy-in). When the
    /// library's `Sync` is not written yet (a partial write), it follows the `CopyFail` and ends
    /// the discard itself: a second one would draw an uncounted `ReadyForQuery` (R1).
    fn queue_copy_fail(&mut self) {
        let mut msg = [0u8; INJECT_CAP];
        let body = COPY_FAIL_REASON.len() + 1;
        msg[0] = b'f';
        msg[1..5].copy_from_slice(&u32::try_from(body + 4).unwrap_or(0).to_be_bytes());
        msg[5..5 + COPY_FAIL_REASON.len()].copy_from_slice(COPY_FAIL_REASON);
        let mut len = 5 + body;
        if self.writer.last_command == b'E' && self.writer.sync_since_execute {
            msg[len..len + 5].copy_from_slice(&[b'S', 0, 0, 0, 4]);
            len += 5;
        }
        // At most one copy is pending at a time: the server waits in copy-in mode.
        self.inject = msg;
        self.inject_len = len;
        self.inject_pos = 0;
    }
}

impl<S: AsyncWrite + Unpin> Observer<S> {
    /// Writes and flushes the queued bytes, on a frontend message boundary only. `Ready(Ok)`
    /// when nothing is left to do now (also when it must wait for the boundary).
    fn poll_inject(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.inject_pos < self.inject_len {
            if self.writer.until_boundary() > 0 {
                return Poll::Ready(Ok(()));
            }
            let pending = &self.inject[self.inject_pos..self.inject_len];
            match Pin::new(&mut self.inner).poll_write(cx, pending) {
                Poll::Ready(Ok(0)) => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                Poll::Ready(Ok(n)) => {
                    self.inject_pos += n;
                    self.inject_flush = self.inject_pos == self.inject_len;
                }
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
        if self.inject_flush {
            match Pin::new(&mut self.inner).poll_flush(cx) {
                Poll::Ready(Ok(())) => self.inject_flush = false,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Observer<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let this = &mut *self;
        // A queued `CopyFail` goes out even while nothing is read (`Pending` has registered the
        // waker for the write).
        if let Poll::Ready(Err(e)) = this.poll_inject(cx) {
            return Poll::Ready(Err(e));
        }
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {}
            other => return other,
        }
        if let Err(e) = this.observe_read(&buf.filled()[before..]) {
            // The refused bytes never reach the reader above.
            buf.set_filled(before);
            return Poll::Ready(Err(e));
        }
        if let Poll::Ready(Err(e)) = this.poll_inject(cx) {
            return Poll::Ready(Err(e));
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Observer<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        let mut data = data;
        if this.inject_pos < this.inject_len {
            match this.writer.until_boundary() {
                // On a boundary: the queued bytes first.
                0 => {
                    if let Poll::Ready(Err(e)) = this.poll_inject(cx) {
                        return Poll::Ready(Err(e));
                    }
                    if this.inject_pos < this.inject_len {
                        return Poll::Pending;
                    }
                }
                // Inside a message: only up to its end.
                n => data = &data[..n.min(data.len())],
            }
        }
        let r = Pin::new(&mut this.inner).poll_write(cx, data);
        if let Poll::Ready(Ok(n)) = &r
            && this.mode == ObserverMode::Framed
        {
            this.writer.feed(&data[..*n], &this.state);
        }
        r
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        match this.poll_inject(cx) {
            Poll::Ready(Ok(())) => {}
            other => return other,
        }
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
