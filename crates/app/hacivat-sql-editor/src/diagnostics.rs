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
//!   ([`VERDICT_CACHE`] entries): an unchanged statement never asks again, and the parse and
//!   semantic stages of one version ask once.
//! - [`Presenter`]: how the service's hover answers become the editor's card. The app renders
//!   them with Fluent (this crate has no localisation), so the service declines hovers until
//!   the app sets one (fail closed, as before).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use hacivat_ui_core::gpui_surface::App;
use hacivat_ui_editor::{DocId, HoverContent};
use sql_ide::HoverInfo;
use sql_ide::diagnostics::{PgFirstError, PgStatement, PgVerdict};
use sql_oracle_pg::stack::{CoalesceKey, JobError, VersionGate, submit_coalesced};
use sql_oracle_pg::{refused_by_guard, statement_count};
use sql_text::TextSize;

/// How many verdicts a document keeps (a cleared cache only costs a parse per statement).
pub const VERDICT_CACHE: usize = 4_096;

/// The longest statement whose verdict is kept (a longer one is asked every time).
pub const CACHED_TEXT_BYTES: usize = 64 << 10;

/// Coalescing ids, unique in the process (two services can hold the same `DocId`).
static NEXT_DOCUMENT: AtomicU64 = AtomicU64::new(1);

/// One document's side of libpg_query's diagnostics jobs: its coalescing id, its current
/// version (the UI thread stores every editor version; a job asked at an older one is stale)
/// and its verdicts by statement text.
#[derive(Debug)]
pub(crate) struct PgShared {
    document: u64,
    /// The boundary refinement's coalescing id: its own, since its key's statement part is an
    /// offset and the diagnostics' an index (one key for both would let a diagnostics job
    /// supersede a refinement check, which then proves nothing).
    refine_document: u64,
    current: Arc<AtomicU64>,
    verdicts: Mutex<HashMap<Arc<str>, PgVerdict>>,
}

impl PgShared {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(PgShared {
            document: NEXT_DOCUMENT.fetch_add(1, Ordering::Relaxed),
            refine_document: NEXT_DOCUMENT.fetch_add(1, Ordering::Relaxed),
            current: Arc::new(AtomicU64::new(0)),
            verdicts: Mutex::new(HashMap::new()),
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

    /// The oracle for a read at `version`.
    pub(crate) fn at(self: &Arc<Self>, version: u64) -> PgOracle {
        PgOracle {
            shared: self.clone(),
            version,
        }
    }

    fn cached(&self, text: &str) -> Option<PgVerdict> {
        self.verdicts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(text)
            .cloned()
    }

    fn keep(&self, text: &str, verdict: &PgVerdict) {
        if text.len() > CACHED_TEXT_BYTES
            || !matches!(verdict, PgVerdict::Accepts | PgVerdict::Rejects { .. })
        {
            return;
        }
        let mut map = self.verdicts.lock().unwrap_or_else(PoisonError::into_inner);
        if map.len() >= VERDICT_CACHE {
            map.clear();
        }
        map.insert(Arc::from(text), verdict.clone());
    }
}

/// libpg_query's first error for the statements of one read (`sql_ide::PgFirstError`).
#[derive(Debug, Clone)]
pub struct PgOracle {
    shared: Arc<PgShared>,
    version: u64,
}

impl PgFirstError for PgOracle {
    fn first_error(&self, stmt: &PgStatement<'_>) -> PgVerdict {
        if let Some(v) = self.shared.cached(stmt.text) {
            return v;
        }
        let gate = VersionGate::new(self.shared.current.clone(), self.version);
        let key = CoalesceKey {
            document: self.shared.document,
            statement: u64::from(stmt.index),
        };
        let text = stmt.text.to_owned();
        let verdict = verdict_of(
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
        );
        self.shared.keep(stmt.text, &verdict);
        verdict
    }
}

/// What a parse job answers: accepted, or libpg_query's message and cursor (`None`: one of the
/// oracle's own refusals).
type Parsed = Result<(), Option<(Arc<str>, Option<TextSize>)>>;

/// A job's answer as a verdict (ADR 0010 `## m5-t35` carry to Task 36/39): the oracle's own
/// refusals and a lost thread prove nothing; a stale or superseded job makes the read stale.
fn verdict_of(r: Result<Parsed, JobError>) -> PgVerdict {
    match r {
        Ok(Ok(())) => PgVerdict::Accepts,
        Ok(Err(Some((message, at)))) => PgVerdict::Rejects { message, at },
        Ok(Err(None)) | Err(JobError::Panicked | JobError::Unavailable) => PgVerdict::Unavailable,
        Err(JobError::Stale | JobError::Superseded) => PgVerdict::Stale,
    }
}

/// How the service's hover answers become the editor's card (the app renders with Fluent).
pub trait Presenter: 'static {
    /// The card for `info`, an answer about `doc` (`None`: nothing to show).
    fn hover(&self, doc: DocId, info: &HoverInfo, cx: &App) -> Option<HoverContent>;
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
