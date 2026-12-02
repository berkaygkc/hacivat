//! libpg_query as the editor's boundary-refinement oracle for PostgreSQL (SPLIT-03 steps 4-5,
//! R-M5-30; Task 46): `split_with_parser` on the fragment and its pieces, as one job of the
//! parser thread at [`OraclePriority::Diagnostics`], coalesced per statement (the fragment's
//! start) and dropped when stale (Task 29's `stack::submit_coalesced`). Editor mode only: execution never reads it.
//!
//! A text "parses" when `split_with_parser` finds exactly one statement in it. The oracle's own
//! refusals (a NUL, over 8 MiB, brackets nested past `MAX_ORACLE_NESTING`, the parser thread
//! failing, ranges that do not match the scanner) prove nothing about the text: they answer
//! `Unavailable`, and so does a stale document version. Every other error is a failure.
//! `split_with_parser` normalises `:name`, `:'name'` and `:"name"` itself (not in an array
//! slice); `sql_split::refine` has already turned `$name`, `:{?name}` and `?` parameters into
//! `$n`.
//!
//! libpg_query reads strings with `standard_conforming_strings` on. On a server or session
//! with it off (`'a\'b'` is one string there) its verdicts may not be the editor's; Task 39
//! does not ask this oracle then (carry, ADR 0010 `## m5-t46-fr1`).

use sql_split::refine::{DocVersion, FragmentOracle, FragmentVerdict};
use sql_text::{TextRange, TextSize};

use crate::split::{is_own_error, split_with_parser};
use crate::stack::{CoalesceKey, OraclePriority, VersionGate, submit, submit_coalesced};

/// Checks a PG fragment and its pieces with libpg_query.
#[derive(Debug, Default)]
pub struct PgSplitOracle {
    /// The document the refinement is for (with the fragment's start, the statement jobs are
    /// coalesced by, R-M5-28).
    document: u64,
    version: Option<DocVersion>,
}

impl PgSplitOracle {
    /// An oracle for the refinement of `document` at `version`: its jobs are dropped unrun
    /// once `version` is stale.
    pub fn new(document: u64, version: DocVersion) -> Self {
        PgSplitOracle {
            document,
            version: Some(version),
        }
    }
}

/// What libpg_query says about one text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pg {
    Parses,
    Fails,
    Unknown,
}

fn pg(text: &str) -> Pg {
    match split_with_parser(text) {
        Ok(stmts) if stmts.len() == 1 => Pg::Parses,
        Ok(_) => Pg::Fails,
        Err(e) if is_own_error(&e) => Pg::Unknown,
        Err(_) => Pg::Fails,
    }
}

impl FragmentOracle for PgSplitOracle {
    fn check(&self, at: TextSize, fragment: &str, pieces: &[TextRange]) -> FragmentVerdict {
        let in_text = |r: &TextRange| fragment.get(usize::from(r.start())..usize::from(r.end()));
        let Some(texts) = pieces
            .iter()
            .map(|r| in_text(r).map(str::to_owned))
            .collect::<Option<Vec<String>>>()
        else {
            return FragmentVerdict::Unavailable;
        };
        let whole = fragment.to_owned();
        let job = move || {
            match pg(&whole) {
                Pg::Parses => return FragmentVerdict::WholeParses,
                Pg::Unknown => return FragmentVerdict::Unavailable,
                Pg::Fails => {}
            }
            // ## m5-t46 fix round 1 (m6): one piece that is the whole is not parsed again.
            if texts.len() == 1 && texts[0].len() == whole.len() {
                return FragmentVerdict::Neither;
            }
            let each: Vec<Pg> = texts.iter().map(|t| pg(t)).collect();
            if each.contains(&Pg::Fails) {
                FragmentVerdict::Neither
            } else if each.contains(&Pg::Unknown) {
                FragmentVerdict::Unavailable
            } else {
                FragmentVerdict::WholeFailsPiecesParse
            }
        };
        let statement = u64::from(u32::from(at));
        refine_job(self.document, statement, self.version.clone(), job)
            .unwrap_or(FragmentVerdict::Unavailable)
    }
}

// ## m5-t46: Task 29's queue (R-M5-28; this was a seam over the FIFO until `m5-t29` merged).
/// Runs a refinement `job` for `statement` of `document` on the parser thread at
/// [`OraclePriority::Diagnostics`]: with a version, coalesced per statement (a newer job for the
/// same statement replaces a queued one) and dropped unrun once stale; without one, queued at
/// that priority. `None` when it did not run (superseded, stale, the thread unavailable, a
/// panic).
fn refine_job<R: Send + 'static>(
    document: u64,
    statement: u64,
    version: Option<DocVersion>,
    job: impl FnOnce() -> R + Send + 'static,
) -> Option<R> {
    let pending = match version {
        Some(v) => submit_coalesced(
            CoalesceKey {
                document,
                statement,
            },
            VersionGate::new(v.current, v.version),
            job,
        ),
        None => submit(OraclePriority::Diagnostics, job),
    };
    pending.wait().ok()
}
