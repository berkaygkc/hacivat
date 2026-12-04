// ## m5-t01b-seams
//! Diagnostics aggregation in the app (Task 39): parse, semantic, safety and lint
//! diagnostics pushed per source into the editor, with R-M5-13's timing. Empty until Task 39:
//! the service reports none.
// ## m5-t39
//!
//! **Task 39** (ADR 0010 `## m5-t39`):
//!
//! - [`PgOracle`]: `sql_ide::PgFirstError` over libpg_query's own thread
//!   (`sql_oracle_pg::stack::submit_coalesced` at `OraclePriority::Diagnostics`, coalesced per
//!   document and statement, dropped once the document's version moved on; R-M5-28), waited on
//!   the reader's pool thread, never on the UI thread. A verdict is a pure function of the
//!   statement's text (libpg_query reads it with `standard_conforming_strings` on, which
//!   `sql_ide::asks_pg_oracle` already requires), so verdicts are kept per document by text
//!   ([`VERDICT_CACHE_BYTES`], least recently used out): an unchanged statement never asks
//!   again. ## m5-t39-fr1 (I3): readers of one statement at one version (the two stages, the
//!   chunks of a pass) share one job instead of superseding each other's; (I2) a hover reads the
//!   cached verdicts only and never waits on libpg_query's thread.
//! - [`Presenter`]: how the service's hover answers become the editor's card. The app renders
//!   them with Fluent (this crate has no localisation), so the service declines hovers until
//!   the app sets one (fail closed, as before).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use hacivat_ui_core::gpui_surface::{App, SharedString};
use hacivat_ui_editor::{DocId, EditorDiagnostic, HoverContent};
use sql_ide::HoverInfo;
use sql_ide::diagnostics::{PgFirstError, PgStatement, PgVerdict};
use sql_oracle_pg::stack::{CoalesceKey, JobError, VersionGate, submit_coalesced};
use sql_oracle_pg::{refused_by_guard, statement_count};
use sql_syntax::Diag;
use sql_text::TextSize;

// ## m5-t39-fr1 (M1): the cache is bounded by the bytes of the texts it keeps, least recently
// used first.
/// The most statement text a document's verdict cache keeps (its keys' bytes).
pub const VERDICT_CACHE_BYTES: usize = 8 << 20;

/// The longest statement whose verdict is kept (a longer one is asked every time).
pub const CACHED_TEXT_BYTES: usize = 64 << 10;

/// Coalescing ids, unique in the process (two services can hold the same `DocId`).
static NEXT_DOCUMENT: AtomicU64 = AtomicU64::new(1);

/// One document's verdicts by statement text, least recently used first out.
#[derive(Debug, Default)]
struct VerdictCache {
    map: HashMap<Arc<str>, (PgVerdict, u64)>,
    /// The keys' bytes.
    bytes: usize,
    /// The use counter (a larger stamp is a more recent use).
    tick: u64,
}

impl VerdictCache {
    fn get(&mut self, text: &str) -> Option<PgVerdict> {
        self.tick += 1;
        let tick = self.tick;
        let (v, used) = self.map.get_mut(text)?;
        *used = tick;
        Some(v.clone())
    }

    fn insert(&mut self, text: &str, verdict: PgVerdict) {
        self.tick += 1;
        if let Some((v, used)) = self.map.get_mut(text) {
            *v = verdict;
            *used = self.tick;
            return;
        }
        self.bytes += text.len();
        self.map.insert(Arc::from(text), (verdict, self.tick));
        if self.bytes <= VERDICT_CACHE_BYTES {
            return;
        }
        // Over the bound: drop the least recently used half of the bytes at once (an
        // eviction costs a sort, so it is rare).
        let mut by_use: Vec<(u64, Arc<str>)> = self
            .map
            .iter()
            .map(|(k, (_, used))| (*used, k.clone()))
            .collect();
        by_use.sort_unstable_by_key(|(used, _)| *used);
        for (_, k) in by_use {
            if self.bytes <= VERDICT_CACHE_BYTES / 2 {
                break;
            }
            if self.map.remove(&k).is_some() {
                self.bytes -= k.len();
            }
        }
    }
}

// ## m5-t39-fr1 (I3)
/// A verdict being asked: every reader of the same statement at the same version waits for the
/// one job, instead of superseding the others' (`submit_coalesced` keeps one queued job per
/// key).
#[derive(Debug, Default)]
struct Asked {
    verdict: Mutex<Option<PgVerdict>>,
    ready: Condvar,
}

impl Asked {
    fn wait(&self) -> PgVerdict {
        let mut v = self.verdict.lock().unwrap_or_else(PoisonError::into_inner);
        while v.is_none() {
            v = self.ready.wait(v).unwrap_or_else(PoisonError::into_inner);
        }
        v.clone().unwrap_or(PgVerdict::Unavailable)
    }

    fn answer(&self, verdict: PgVerdict) {
        *self.verdict.lock().unwrap_or_else(PoisonError::into_inner) = Some(verdict);
        self.ready.notify_all();
    }
}

/// The verdicts being asked, by `(statement index, version)`: the text and the shared answer.
type AskedMap = HashMap<(u32, u64), (Arc<str>, Arc<Asked>)>;

/// One document's side of libpg_query's diagnostics jobs: its coalescing id, its current
/// version (the UI thread stores every editor version; a job asked at an older one is stale),
/// its verdicts by statement text and the verdicts being asked.
#[derive(Debug)]
pub(crate) struct PgShared {
    document: u64,
    /// The boundary refinement's coalescing id: its own, since its key's statement part is an
    /// offset and the diagnostics' an index (one key for both would let a diagnostics job
    /// supersede a refinement check, which then proves nothing).
    refine_document: u64,
    current: Arc<AtomicU64>,
    verdicts: Mutex<VerdictCache>,
    /// `(statement index, version)` → the text asked and the readers' shared answer.
    asked: Mutex<AskedMap>,
}

impl PgShared {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(PgShared {
            document: NEXT_DOCUMENT.fetch_add(1, Ordering::Relaxed),
            refine_document: NEXT_DOCUMENT.fetch_add(1, Ordering::Relaxed),
            current: Arc::new(AtomicU64::new(0)),
            verdicts: Mutex::new(VerdictCache::default()),
            asked: Mutex::new(HashMap::new()),
        })
    }

    /// The editor's version is now `version` (UI thread; O(1)).
    pub(crate) fn set_version(&self, version: u64) {
        self.current.store(version, Ordering::SeqCst);
    }

    /// The coalescing id of the document's boundary refinement (`worker::Passes`).
    pub(crate) fn refine_document(&self) -> u64 {
        self.refine_document
    }

    /// The document's current editor version, shared with the jobs that check it.
    pub(crate) fn current(&self) -> Arc<AtomicU64> {
        self.current.clone()
    }

    /// The oracle for a diagnostics read at `version`.
    pub(crate) fn at(self: &Arc<Self>, version: u64) -> PgOracle {
        PgOracle {
            shared: self.clone(),
            version,
            cached_only: false,
        }
    }

    // ## m5-t39-fr1 (I2)
    /// The oracle for a hover at `version`: the verdicts the diagnostics already have, never a
    /// job (a hover never waits on libpg_query's thread; without a verdict the statement's own
    /// errors stand, `Unavailable`).
    pub(crate) fn cached_at(self: &Arc<Self>, version: u64) -> PgOracle {
        PgOracle {
            shared: self.clone(),
            version,
            cached_only: true,
        }
    }

    fn cached(&self, text: &str) -> Option<PgVerdict> {
        self.verdicts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(text)
    }

    fn keep(&self, text: &str, verdict: &PgVerdict) {
        if text.len() > CACHED_TEXT_BYTES
            || !matches!(verdict, PgVerdict::Accepts | PgVerdict::Rejects { .. })
        {
            return;
        }
        self.verdicts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(text, verdict.clone());
    }

    /// Asks libpg_query about `stmt` at `version` (one job per statement and version, whoever
    /// asks; module docs).
    fn ask(&self, stmt: &PgStatement<'_>, version: u64) -> PgVerdict {
        let key = (stmt.index, version);
        enum Role {
            Lead(Arc<Asked>),
            Follow(Arc<Asked>),
            /// Another text under the same key (never within one version): its own job.
            Alone,
        }
        let role = {
            let mut asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
            match asked.get(&key) {
                Some((text, a)) if &**text == stmt.text => Role::Follow(a.clone()),
                Some(_) => Role::Alone,
                None => {
                    let a = Arc::new(Asked::default());
                    asked.insert(key, (Arc::from(stmt.text), a.clone()));
                    Role::Lead(a)
                }
            }
        };
        match role {
            Role::Follow(a) => a.wait(),
            Role::Alone => self.job(stmt, version),
            Role::Lead(a) => {
                let verdict = self.job(stmt, version);
                self.keep(stmt.text, &verdict);
                // Removed before the answer: a later reader finds the cache (or asks anew).
                self.asked
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&key);
                a.answer(verdict.clone());
                verdict
            }
        }
    }

    /// One job on libpg_query's thread for `stmt` at `version`.
    fn job(&self, stmt: &PgStatement<'_>, version: u64) -> PgVerdict {
        let gate = VersionGate::new(self.current.clone(), version);
        let key = CoalesceKey {
            document: self.document,
            statement: u64::from(stmt.index),
        };
        let text = stmt.text.to_owned();
        verdict_of(
            submit_coalesced(key, gate, move || {
                statement_count(&text).map(|_| ()).map_err(|e| {
                    if refused_by_guard(&e) {
                        None
                    } else {
                        Some((Arc::<str>::from(e.message.as_str()), e.cursor))
                    }
                })
            })
            .wait(),
        )
    }
}

/// libpg_query's first error for the statements of one read (`sql_ide::PgFirstError`).
#[derive(Debug, Clone)]
pub struct PgOracle {
    shared: Arc<PgShared>,
    version: u64,
    /// A hover's: cached verdicts only.
    cached_only: bool,
}

impl PgFirstError for PgOracle {
    fn first_error(&self, stmt: &PgStatement<'_>) -> PgVerdict {
        if let Some(v) = self.shared.cached(stmt.text) {
            return v;
        }
        if self.cached_only {
            return PgVerdict::Unavailable;
        }
        self.shared.ask(stmt, self.version)
    }
}

/// What a parse job answers: accepted, or libpg_query's message and cursor (`None`: one of the
/// oracle's own refusals).
type Parsed = Result<(), Option<(Arc<str>, Option<TextSize>)>>;

/// A job's answer as a verdict (ADR 0010 `## m5-t35` carry to Task 36/39): the oracle's own
/// refusals and a lost thread prove nothing; a stale job makes the read stale. ## m5-t39-fr1
/// (I3): `Superseded` now only meets a reader of an older version (readers of one version share
/// one job), so it is stale too.
fn verdict_of(r: Result<Parsed, JobError>) -> PgVerdict {
    match r {
        Ok(Ok(())) => PgVerdict::Accepts,
        Ok(Err(Some((message, at)))) => PgVerdict::Rejects { message, at },
        Ok(Err(None)) | Err(JobError::Panicked | JobError::Unavailable) => PgVerdict::Unavailable,
        Err(JobError::Stale | JobError::Superseded) => PgVerdict::Stale,
    }
}

// ## m5-t39-fr1 (test hook)
/// Keeps libpg_query's one thread busy (a job at classify priority) until dropped: the tests
/// of a busy oracle (refinement, hover and completion while it is busy).
#[doc(hidden)]
pub struct PgOracleHold {
    release: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Occupies libpg_query's thread; returns once the hold's job runs there.
#[doc(hidden)]
pub fn hold_pg_oracle() -> PgOracleHold {
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let (busy, running) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        sql_oracle_pg::stack::on_parser_stack(move || {
            let _ = busy.send(());
            let _ = wait.recv();
        });
    });
    let _ = running.recv();
    PgOracleHold {
        release: Some(release),
        thread: Some(thread),
    }
}

impl Drop for PgOracleHold {
    fn drop(&mut self) {
        drop(self.release.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// How the service's hover answers become the editor's card (the app renders with Fluent).
pub trait Presenter: 'static {
    /// The card for `info`, an answer about `doc` (`None`: nothing to show).
    fn hover(&self, doc: DocId, info: &HoverInfo, cx: &App) -> Option<HoverContent>;

    // ## m5-t39x
    /// Renders diagnostic `d` of `doc` into `item`, the editor's item the service built for it
    /// (range, severity, source, the full code, the one-click fixes): its message through the
    /// app's Fluent, and where the app's wording says so its severity and its shown code
    /// (ADR 0010 `## m5-t39x-integration`). `read.text` reads the document at the item's
    /// version. Default: nothing changes (the message stays the code: a service without an app
    /// presenter answers no diagnostics, so this is never drawn).
    fn diagnostic(&self, doc: DocId, d: &Diag, read: &DiagRead<'_>, item: &mut EditorDiagnostic) {
        let _ = (doc, d, read, item);
    }

    // ## m5-t39x
    /// The message of a boundary refinement's `MissingSemicolonSuspected` hint (SPLIT-03),
    /// rendered by the app (this crate has no UI text).
    fn missing_semicolon(&self, doc: DocId) -> SharedString;
}

// ## m5-t39x
/// What a [`Presenter`] may read while it renders a diagnostic: the document's SQL context and
/// its text at the diagnostic's version.
pub struct DiagRead<'a> {
    /// The SQL context the document is read under (`None` before the console's is set).
    pub dialect: Option<&'a sql_dialect::DialectCtx>,
    /// The text of `range` (clamped to the document).
    pub text: &'a dyn Fn(std::ops::Range<usize>) -> String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdicts_follow_the_carry() {
        assert_eq!(verdict_of(Ok(Ok(()))), PgVerdict::Accepts);
        assert_eq!(
            verdict_of(Ok(Err(Some((Arc::from("syntax error"), None))))),
            PgVerdict::Rejects {
                message: Arc::from("syntax error"),
                at: None
            }
        );
        assert_eq!(verdict_of(Ok(Err(None))), PgVerdict::Unavailable);
        assert_eq!(verdict_of(Err(JobError::Panicked)), PgVerdict::Unavailable);
        assert_eq!(
            verdict_of(Err(JobError::Unavailable)),
            PgVerdict::Unavailable
        );
        assert_eq!(verdict_of(Err(JobError::Stale)), PgVerdict::Stale);
        assert_eq!(verdict_of(Err(JobError::Superseded)), PgVerdict::Stale);
    }

    // ## m5-t39-fr1 (I3; the review's probe P2)
    /// Two readers of one statement at one version, libpg_query's thread busy: they share one
    /// job and both get the verdict (the second used to supersede the first, whose read became
    /// `PendingWrite`).
    #[test]
    fn two_readers_at_one_version_share_the_verdict() {
        let s = PgShared::new();
        s.set_version(7);
        let hold = hold_pg_oracle();
        let ask = |o: PgOracle| {
            std::thread::spawn(move || {
                o.first_error(&PgStatement {
                    index: 0,
                    range: sql_text::TextRange::new(0.into(), 1.into()),
                    text: "SELECT 42 FROM probe_t",
                })
            })
        };
        let a = ask(s.at(7));
        std::thread::sleep(std::time::Duration::from_millis(200));
        let b = ask(s.at(7));
        std::thread::sleep(std::time::Duration::from_millis(200));
        drop(hold);
        assert_eq!(a.join().expect("first"), PgVerdict::Accepts);
        assert_eq!(b.join().expect("second"), PgVerdict::Accepts);
        // A hover reads the cache only: it never waits on the thread.
        let hold = hold_pg_oracle();
        let hover = s.cached_at(7);
        let cached = PgStatement {
            index: 0,
            range: sql_text::TextRange::new(0.into(), 1.into()),
            text: "SELECT 42 FROM probe_t",
        };
        assert_eq!(hover.first_error(&cached), PgVerdict::Accepts);
        let unknown = PgStatement {
            text: "SELECT 43 FROM probe_t",
            ..cached
        };
        assert_eq!(hover.first_error(&unknown), PgVerdict::Unavailable);
        drop(hold);
    }

    // ## m5-t39-fr2 (F4, carried to T44; ADR 0010 `## m5-t39-fr2`)
    /// The window a cached-only hover can disagree with the squiggles: while the diagnostics'
    /// libpg_query job of a statement is in flight, a hover at the same version answers
    /// `Unavailable` (the statement's own errors stand; the drawn squiggles may still be the
    /// held previous version's, R-M5-13); once the verdict lands the hover reads it.
    #[test]
    fn a_hover_reads_no_verdict_until_the_diagnostics_verdict_lands() {
        let s = PgShared::new();
        s.set_version(3);
        let stmt = || PgStatement {
            index: 0,
            range: sql_text::TextRange::new(0.into(), 1.into()),
            text: "SELEC 1 FROM probe_hover",
        };
        let hold = hold_pg_oracle();
        let diagnostics = {
            let o = s.at(3);
            std::thread::spawn(move || o.first_error(&stmt()))
        };
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(s.cached_at(3).first_error(&stmt()), PgVerdict::Unavailable);
        drop(hold);
        let verdict = diagnostics.join().expect("the diagnostics read");
        assert!(matches!(verdict, PgVerdict::Rejects { .. }), "{verdict:?}");
        assert_eq!(s.cached_at(3).first_error(&stmt()), verdict);
    }

    // ## m5-t39-fr1 (M1)
    #[test]
    fn the_cache_is_bounded_by_bytes_least_recently_used_out() {
        let mut c = VerdictCache::default();
        let big = |i: usize| format!("{i:08}{}", "x".repeat(CACHED_TEXT_BYTES - 8));
        let n = VERDICT_CACHE_BYTES / CACHED_TEXT_BYTES;
        for i in 0..n {
            c.insert(&big(i), PgVerdict::Accepts);
        }
        assert_eq!(c.bytes, n * CACHED_TEXT_BYTES);
        // The oldest is used again; one more insert goes over the bound.
        assert!(c.get(&big(0)).is_some());
        c.insert(&big(n), PgVerdict::Accepts);
        assert!(c.bytes <= VERDICT_CACHE_BYTES / 2 + CACHED_TEXT_BYTES);
        assert!(c.get(&big(0)).is_some(), "recently used is kept");
        assert!(c.get(&big(n)).is_some(), "the newest is kept");
        assert!(c.get(&big(1)).is_none(), "the least recently used is gone");
    }

    #[test]
    fn only_final_verdicts_are_kept() {
        let s = PgShared::new();
        s.keep("SELECT 1", &PgVerdict::Unavailable);
        s.keep("SELECT 2", &PgVerdict::Stale);
        s.keep("SELECT 3", &PgVerdict::Accepts);
        assert_eq!(s.cached("SELECT 1"), None);
        assert_eq!(s.cached("SELECT 2"), None);
        assert_eq!(s.cached("SELECT 3"), Some(PgVerdict::Accepts));
    }

    #[test]
    fn a_stale_version_never_parses() {
        let s = PgShared::new();
        s.set_version(5);
        let oracle = s.at(4);
        let stmt = PgStatement {
            index: 0,
            range: sql_text::TextRange::new(0.into(), 6.into()),
            text: "SELEC 1",
        };
        assert_eq!(oracle.first_error(&stmt), PgVerdict::Stale);
        assert_eq!(s.cached("SELEC 1"), None);
    }

    #[test]
    fn libpg_query_rejects_with_its_message_and_accepts_and_is_asked_once() {
        let s = PgShared::new();
        s.set_version(3);
        let oracle = s.at(3);
        let ask = |text: &'static str| {
            oracle.first_error(&PgStatement {
                index: 0,
                range: sql_text::TextRange::new(0.into(), 1.into()),
                text,
            })
        };
        match ask("SELECT 1 FRM t") {
            PgVerdict::Rejects { message, at } => {
                assert!(message.contains("syntax error"), "{message}");
                // `FRM` reads as a column alias: the error is at `t`, a byte offset.
                assert_eq!(at, Some(TextSize::from(13)));
            }
            other => panic!("not rejected: {other:?}"),
        }
        assert_eq!(ask("SELECT 1 FROM t"), PgVerdict::Accepts);
        // Kept by text: a later version answers from the cache without a job (a stale gate
        // would answer `Stale` if it were asked).
        s.set_version(4);
        assert_eq!(ask("SELECT 1 FROM t"), PgVerdict::Accepts);
        assert_eq!(ask("SELECT 2"), PgVerdict::Stale);
    }
}
