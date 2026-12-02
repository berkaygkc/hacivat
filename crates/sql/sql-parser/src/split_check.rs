//! The own Strict parser as the editor's boundary-refinement oracle for MySQL, MariaDB and
//! SQLite (SPLIT-03 steps 4-5, R-M5-30; Task 46). Editor mode only: execution never reads it.
//!
//! A fragment "parses" when [`crate::validate_strict`] accepts its Strict parse as exactly one
//! statement. A head whose grammar is not written yet (`NotImplemented`), a limit, a construct
//! the classifier does not support, a stale document version or a pool that cannot run the
//! job answer `Unavailable`: the provisional split stays. Every other rejection is a failure.
//! Other dialects (PostgreSQL asks libpg_query; the rest have no grammar) answer
//! `Unavailable`.

use sql_dialect::{DialectCtx, DialectId};
use sql_split::refine::{DocVersion, FragmentOracle, FragmentVerdict};
use sql_text::{TextRange, TextSize};

use crate::pool::ParsePool;
use crate::{Limits, ParseMode, StrictParseError, parse_statement, validate_strict};

/// Checks a fragment and its pieces with the own Strict parser, on the parse pool.
pub struct OwnStrictOracle<'a> {
    ctx: DialectCtx,
    pool: &'a ParsePool,
    version: Option<DocVersion>,
}

impl<'a> OwnStrictOracle<'a> {
    /// An oracle for `ctx` whose checks run on `pool` (inline when the caller is already on a
    /// big stack, as a refinement job on the pool is).
    pub fn new(ctx: DialectCtx, pool: &'a ParsePool) -> Self {
        OwnStrictOracle {
            ctx,
            pool,
            version: None,
        }
    }

    /// The same oracle, answering `Unavailable` once `version` is stale.
    pub fn at_version(self, version: DocVersion) -> Self {
        OwnStrictOracle {
            version: Some(version),
            ..self
        }
    }
}

/// What the Strict reader says about one text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Strict {
    Parses,
    Fails,
    Unknown,
}

fn strict(text: &str, ctx: &DialectCtx) -> Strict {
    let p = parse_statement(text, ctx, ParseMode::Strict, Limits::STRICT);
    match validate_strict(&p, ctx) {
        Ok(_) => Strict::Parses,
        Err(
            StrictParseError::NotImplemented
            | StrictParseError::Limit(_)
            | StrictParseError::ClassifierUnsupported { .. },
        ) => Strict::Unknown,
        Err(_) => Strict::Fails,
    }
}

impl FragmentOracle for OwnStrictOracle<'_> {
    fn check(&self, _at: TextSize, fragment: &str, pieces: &[TextRange]) -> FragmentVerdict {
        if !matches!(
            self.ctx.id,
            DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite
        ) {
            return FragmentVerdict::Unavailable;
        }
        let in_text = |r: &TextRange| fragment.get(usize::from(r.start())..usize::from(r.end()));
        let Some(texts) = pieces.iter().map(in_text).collect::<Option<Vec<&str>>>() else {
            return FragmentVerdict::Unavailable;
        };
        let ctx = &self.ctx;
        let stale = || self.version.as_ref().is_some_and(DocVersion::is_stale);
        if stale() {
            return FragmentVerdict::Unavailable;
        }
        let verdict = self.pool.run_blocking(|| {
            if stale() {
                return FragmentVerdict::Unavailable;
            }
            match strict(fragment, ctx) {
                Strict::Parses => return FragmentVerdict::WholeParses,
                Strict::Unknown => return FragmentVerdict::Unavailable,
                Strict::Fails => {}
            }
            // ## m5-t46 fix round 1 (m6): one piece that is the whole is not parsed again.
            if texts.len() == 1 && texts[0].len() == fragment.len() {
                return FragmentVerdict::Neither;
            }
            let each: Vec<Strict> = texts.iter().map(|t| strict(t, ctx)).collect();
            if each.contains(&Strict::Fails) {
                FragmentVerdict::Neither
            } else if each.contains(&Strict::Unknown) {
                FragmentVerdict::Unavailable
            } else {
                FragmentVerdict::WholeFailsPiecesParse
            }
        });
        verdict.unwrap_or(FragmentVerdict::Unavailable)
    }
}
