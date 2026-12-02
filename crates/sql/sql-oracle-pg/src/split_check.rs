//! libpg_query as the editor's boundary-refinement oracle for PostgreSQL (SPLIT-03 steps 4-5,
//! R-M5-30; Task 46): `split_with_parser` on the fragment and its pieces, as one job of the
//! parser thread at [`crate::OraclePriority::Diagnostics`], coalesced per statement and dropped
//! when stale. Editor mode only: execution never reads it.
//!
//! A text "parses" when `split_with_parser` finds exactly one statement in it. The oracle's own
//! refusals (a NUL, over 8 MiB, brackets nested past `MAX_ORACLE_NESTING`, the parser thread
//! failing, ranges that do not match the scanner) prove nothing about the text: they answer
//! `Unavailable`, and so does a stale document version. Every other error is a failure.
//! `split_with_parser` normalises `:name` itself; `sql_split::refine` has already turned the
//! fragment's client and named parameters (`$name` included) into `$n`.

use sql_split::refine::{DocVersion, FragmentOracle, FragmentVerdict};
use sql_text::{TextRange, TextSize};

use crate::split::{is_own_error, split_with_parser};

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

// ## m5-t46 (seam for Task 29's queue, R-M5-28): Task 29 (`m5-t29`, in review) adds
// `stack::submit_coalesced(CoalesceKey { document, statement }, VersionGate::new(current,
// version), job)` at `OraclePriority::Diagnostics`, which replaces a queued job of the same
// statement and drops a stale one unrun. It is not in `m5` yet, so until it is this runs the
// job on the parser thread through `on_parser_stack` (the FIFO every M3 call uses) and drops
// it unrun when the version is stale before it is queued or when its turn comes. Nothing calls
// it outside tests before Task 39 wires refinement. When Task 29 merges, the body becomes:
//
// ```text
// if version.as_ref().is_some_and(DocVersion::is_stale) { return None; }
// let gate = version.map_or_else(|| VersionGate::new(Arc::new(AtomicU64::new(0)), 0),
//     |v| VersionGate::new(v.current, v.version));
// stack::submit_coalesced(CoalesceKey { document, statement }, gate, job).wait().ok()
// ```
/// Runs a refinement `job` for `statement` of `document` on the parser thread; `None` when it
/// did not run (stale, the thread unavailable, a panic).
fn refine_job<R: Send + 'static>(
    document: u64,
    statement: u64,
    version: Option<DocVersion>,
    job: impl FnOnce() -> R + Send + 'static,
) -> Option<R> {
    let _ = (document, statement);
    let stale = |v: &Option<DocVersion>| v.as_ref().is_some_and(DocVersion::is_stale);
    if stale(&version) {
        return None;
    }
    crate::stack::on_parser_stack(move || if stale(&version) { None } else { Some(job()) })
        .flatten()
}
