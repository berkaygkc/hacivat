//! The executable-comment threshold views of a statement (MySQL/MariaDB `/*! … */`,
//! `/*M! … */`; P-M3b-8), moved here from `backend/interim.rs` by Task 23 (C2: a move, not a
//! rewrite), so the interim path and the own strict backend read the same views: every
//! threshold reading of every executable comment (`k` distinct gate versions make `k + 1`
//! readings; an unversioned comment is always active), both ends of an `AmbiguousCommentEnd`
//! comment (the skipped and the running end), MariaDB's `/*M!` read both ways on a MySQL
//! profile, at most `Limits.max_exec_comment_views` (16) readings and the request's
//! [`MAX_READING_BYTES`]. Blanking keeps every byte offset.
//!
//! [`threshold_views`] is the public reading (this crate's types only); the backends call
//! [`statement_views`], which also leaves its doubts and the `EXEC_COMMENT` evidence in the
//! statement's accumulator.

use std::collections::HashSet;

use sql_dialect::{DialectCtx, DialectId, lex_profile};
use sql_lexer::{LexErrorCode, LexState, Lexed, TokenKind, exec_comment, lex};
use sql_text::TextRange;

use crate::backend::prescan::{self, Acc, range_of};
use crate::classify::ClassifyCtx;
use crate::effects::{EffectSet, RiskFlags};
use crate::reason::{Reason, ReasonCode};

/// The threshold views of one statement's `text` under `ctx` (a statement with no executable
/// comment has one view, its text), or the reasons it cannot be read (`LexError`,
/// `UnsupportedDialect`, `TooComplex` past the view limits, `AmbiguousBoundary` for an
/// ambiguous comment end): each is a doubt that denies. The backends call
/// [`statement_views`], which keeps the views of an ambiguous comment with its doubt.
pub fn threshold_views(text: &str, ctx: &ClassifyCtx) -> Result<Vec<String>, Vec<Reason>> {
    let mut base = Acc::default();
    let budget = std::cell::Cell::new(MAX_READING_BYTES);
    let views = statement_views(text, ctx, &mut base, None, &budget);
    match views {
        Some((views, _)) if !base.effects.contains(EffectSet::UNKNOWN) => Ok(views),
        _ => Err(base
            .reasons
            .into_iter()
            .filter(|r| r.code != ReasonCode::ExecutableComment)
            .collect()),
    }
}

pub(crate) fn supported(d: DialectId) -> bool {
    matches!(d, DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite)
}

/// One executable comment of a statement and every way a server may read it.
///
/// Each [`Reading`] is how a server that *runs* the comment reads it; a reading with a version
/// is skipped (the whole token is a comment) by a server older than that version, and the
/// threshold views include that skipped reading too (fix round 1, C1: the union of readings
/// covers every way the server may read the text).
struct ExecComment {
    /// The whole token (the skipping reading's extent).
    token: (usize, usize),
    /// The ways a server that runs it reads it (at least one).
    readings: Vec<Reading>,
    /// The comment's end depends on how its body reads (`AmbiguousCommentEnd`).
    ambiguous: bool,
}

/// One running reading of an executable comment.
#[derive(Clone, Copy)]
struct Reading {
    /// The opener with the version digits this reading takes (`/*!50000`).
    opener: (usize, usize),
    /// The `*/` this reading ends at (`None`: it runs to the end of the statement).
    close: Option<(usize, usize)>,
    /// The server version from which the body runs; `None`: every server runs it.
    version: Option<u32>,
}

/// The version a MySQL server never reaches: a MariaDB `/*M!` comment without digits, which
/// MySQL skips and a MariaDB server behind a MySQL profile runs.
const NEVER_ON_MYSQL: u32 = u32::MAX;

// ## m3b-t14-orchestrator (named exception, T10 C1 carry)
/// A lexing this module made, or one the orchestrator lent.
#[allow(
    clippy::large_enum_variant,
    reason = "one per statement analysis, never stored: boxing would add an allocation"
)]
pub(crate) enum Held<'a> {
    Own(Lexed),
    Lent(&'a Lexed),
}

impl std::ops::Deref for Held<'_> {
    type Target = Lexed;

    fn deref(&self) -> &Lexed {
        match self {
            Held::Own(l) => l,
            Held::Lent(l) => l,
        }
    }
}

/// The readings of `text` and its lexing (`pre` when given), or `None` when the statement is
/// decided by `base` already (a lexing error, an unsupported mode, too many readings).
pub(crate) fn statement_views<'a>(
    text: &str,
    ctx: &ClassifyCtx,
    base: &mut Acc,
    pre: Option<&'a Lexed>,
    budget: &std::cell::Cell<usize>,
) -> Option<(Vec<String>, Held<'a>)> {
    let d = ctx.dialect.id;
    let whole = Some(range_of(0, text.len()));
    if !supported(d) {
        base.doubt(ReasonCode::UnsupportedDialect, whole);
        return None;
    }
    if ctx.dialect.modes.mariadb_oracle_mode {
        // `sql_mode=ORACLE` changes MariaDB's grammar: no parser here reads it.
        base.doubt(ReasonCode::UnsupportedDialect, whole);
        return None;
    }
    let Ok(profile) = lex_profile(&ctx.dialect) else {
        base.doubt(ReasonCode::UnsupportedDialect, whole);
        return None;
    };
    let lexed = match pre {
        Some(l) => Held::Lent(l),
        None => Held::Own(lex(text, profile, ctx.dialect.modes, &LexState::Initial)),
    };
    let mut ambiguous_tokens = Vec::new();
    for e in lexed.errors() {
        if e.code == LexErrorCode::AmbiguousCommentEnd {
            ambiguous_tokens.push(e.range);
        } else {
            base.doubt(ReasonCode::LexError, Some(e.range));
        }
    }
    if base.effects.contains(EffectSet::UNKNOWN) {
        return None;
    }
    let comments = exec_comments(text, &lexed, &ctx.dialect, &ambiguous_tokens);
    for c in &comments {
        base.flags |= RiskFlags::EXEC_COMMENT;
        base.reason(
            ReasonCode::ExecutableComment,
            Some(range_of(c.token.0, c.token.1)),
            None,
        );
        if c.ambiguous {
            base.reason(
                ReasonCode::AmbiguousBoundary,
                Some(range_of(c.token.0, c.token.1)),
                None,
            );
            base.effects |= EffectSet::UNKNOWN;
        }
    }
    build_views(text, &comments, ctx, base, budget).map(|v| (v, lexed))
}

fn exec_comments(
    text: &str,
    lexed: &Lexed,
    ctx: &DialectCtx,
    ambiguous: &[TextRange],
) -> Vec<ExecComment> {
    let mut out = Vec::new();
    for i in 0..lexed.len() {
        if ctx.id == DialectId::MySql
            && let Some(c) = mariadb_comment_on_mysql(text, lexed, i)
        {
            out.push(c);
            continue;
        }
        let Some(c) = exec_comment(text, lexed, i) else {
            continue;
        };
        let token = lexed.range(i);
        let (t0, t1) = (usize::from(token.start()), usize::from(token.end()));
        let opener = (usize::from(c.opener.start()), usize::from(c.opener.end()));
        let body_end = usize::from(c.body.end());
        let close = (body_end < t1).then_some((body_end, t1));
        // The version readings: the opener as written; on MySQL a six-digit gate is also read
        // as five digits and a body digit (`exec_comment_gate`), and both are kept (fix round
        // 1, M7: every distinct threshold is read).
        let mut openers = vec![(opener, c.version)];
        if ctx.id == DialectId::MySql && opener.1 - opener.0 == 3 + 6 {
            openers.push(((opener.0, opener.1 - 1), c.version.map(|v| v / 10)));
        }
        let is_ambiguous = ambiguous.contains(&token);
        let mut readings = Vec::new();
        for (opener, version) in openers {
            readings.push(Reading {
                opener,
                close,
                version,
            });
            if is_ambiguous {
                let mariadb = ctx.id == DialectId::MariaDb;
                let running =
                    prescan::running_close(text, opener.1, text.len(), ctx.modes, mariadb)
                        .map(|e| (e - 2, e));
                readings.push(Reading {
                    opener,
                    close: running,
                    version,
                });
            }
        }
        out.push(ExecComment {
            token: (t0, t1),
            readings,
            ambiguous: is_ambiguous,
        });
    }
    out
}

/// A MariaDB `/*M!…*/` comment on a MySQL connection. MySQL skips it (the whole token is a
/// comment); a MariaDB server behind a MySQL profile runs it. Both are read (fix round 1, C1):
/// without version digits its one running reading has the version [`NEVER_ON_MYSQL`], so the
/// threshold views hold the skipped reading too. Our MySQL lexer reads it as an ordinary block
/// comment, which ends at the first `*/`.
fn mariadb_comment_on_mysql(text: &str, lexed: &Lexed, i: usize) -> Option<ExecComment> {
    if lexed.kind(i) != TokenKind::BlockComment {
        return None;
    }
    let r = lexed.range(i);
    let (t0, t1) = (usize::from(r.start()), usize::from(r.end()));
    let token = text.get(t0..t1)?;
    let rest = token.strip_prefix("/*M!")?;
    let digits = rest.bytes().take(6).take_while(u8::is_ascii_digit).count();
    let (version, opener_len) = if digits >= 5 {
        let v = rest[..digits].parse::<u32>().ok()?;
        (v, 4 + digits)
    } else {
        (NEVER_ON_MYSQL, 4)
    };
    let closed = token.len() >= opener_len + 2 && token.ends_with("*/");
    Some(ExecComment {
        token: (t0, t1),
        readings: vec![Reading {
            opener: (t0, t0 + opener_len),
            close: closed.then_some((t1 - 2, t1)),
            version: Some(version),
        }],
        ambiguous: false,
    })
}

/// How many readings `comments` make: `(distinct versions + 1) × Π readings per comment`,
/// counted with checked arithmetic and stopped as soon as it passes `limit` (`None`: too
/// many). No allocation per reading and no loop over readings (fix round 1, C2).
fn reading_count(thresholds: usize, comments: &[ExecComment], limit: usize) -> Option<usize> {
    let mut n = thresholds.checked_add(1)?;
    if n > limit {
        return None;
    }
    for c in comments {
        n = n.checked_mul(c.readings.len().max(1))?;
        if n > limit {
            return None;
        }
    }
    Some(n)
}

// ## m3b-t20-differential (named exception, T10 review: the readings × length perf cap)
/// The bytes a request's statements with more than one threshold reading may hand `sqlparser`
/// together: the sum, over those statements, of their readings × their length. Past it the
/// statement is `TooComplex` before any reading is built. The budget is per call of this
/// backend: the extra work executable comments cause is bounded by that of one 256 KiB
/// statement (≈ 35 ms in release) per lexing-mode reading, and `classify` makes up to four of
/// those when the modes are unknown (fix round 1, m4): up to 1 MiB of readings, not 16
/// readings × 1 MiB. 16 readings of a 16 KiB statement fit; a statement of more than 128 KiB
/// with any executable comment does not; and because the budget is the request's, a long
/// script run as one unit (a schema dump of some 450 tables with `/*!…*/` lines) runs out, and
/// its later commented statements are `TooComplex` (fail-closed; PO list).
pub(crate) const MAX_READING_BYTES: usize = 256 << 10;

/// Every threshold reading of `text` (deduplicated), or `None` past the limit
/// (`Limits.max_exec_comment_views`, checked before any reading is built) or past what is left
/// of the request's [`MAX_READING_BYTES`] (`budget`).
fn build_views(
    text: &str,
    comments: &[ExecComment],
    ctx: &ClassifyCtx,
    base: &mut Acc,
    budget: &std::cell::Cell<usize>,
) -> Option<Vec<String>> {
    let limit = usize::from(ctx.limits.max_exec_comment_views);
    let whole = Some(range_of(0, text.len()));
    // A cheap bound first: more distinct versions than the limit can never fit.
    let mut thresholds: Vec<u32> = Vec::new();
    for c in comments {
        for r in &c.readings {
            if let Some(v) = r.version
                && !thresholds.contains(&v)
            {
                if thresholds.len() >= limit {
                    base.doubt(ReasonCode::TooComplex, whole);
                    return None;
                }
                thresholds.push(v);
            }
        }
    }
    thresholds.sort_unstable();
    let Some(count) = reading_count(thresholds.len(), comments, limit) else {
        base.doubt(ReasonCode::TooComplex, whole);
        return None;
    };
    // ## m3b-t20-differential: readings × length within the request's budget.
    if count > 1 {
        match count
            .checked_mul(text.len())
            .and_then(|cost| budget.get().checked_sub(cost))
        {
            Some(left) => budget.set(left),
            None => {
                base.doubt(ReasonCode::TooComplex, whole);
                return None;
            }
        }
    }
    // The comments with a choice of readings, as a mixed-radix counter.
    let choosers: Vec<usize> = comments
        .iter()
        .enumerate()
        .filter_map(|(k, c)| (c.readings.len() > 1).then_some(k))
        .collect();
    let mut seen = HashSet::new();
    let mut views = Vec::new();
    for t in 0..=thresholds.len() {
        let mut choice = vec![0usize; comments.len()];
        loop {
            let mut bytes = text.as_bytes().to_vec();
            for (k, c) in comments.iter().enumerate() {
                let r = c.readings[choice[k]];
                let active = r.version.is_none_or(|v| {
                    thresholds
                        .iter()
                        .position(|x| *x == v)
                        .is_some_and(|p| p < t)
                });
                if !active {
                    blank(&mut bytes, c.token.0, c.token.1);
                    continue;
                }
                blank(&mut bytes, r.opener.0, r.opener.1);
                if let Some((a, b)) = r.close {
                    blank(&mut bytes, a, b);
                }
            }
            // Blanking whole ASCII bytes inside comment markers keeps the text UTF-8; a
            // multi-byte character inside a blanked inactive body becomes spaces as a whole.
            let Ok(view) = String::from_utf8(bytes) else {
                base.doubt(ReasonCode::LexError, whole);
                return None;
            };
            if seen.insert(view.clone()) {
                views.push(view);
            }
            // The next combination of readings.
            let mut carried = true;
            for &k in &choosers {
                choice[k] += 1;
                if choice[k] < comments[k].readings.len() {
                    carried = false;
                    break;
                }
                choice[k] = 0;
            }
            if carried {
                break;
            }
        }
    }
    Some(views)
}

/// Replaces `bytes[a..b]` with spaces, keeping line breaks (so lines and offsets stay).
pub(crate) fn blank(bytes: &mut [u8], a: usize, b: usize) {
    let b = b.min(bytes.len());
    for x in &mut bytes[a.min(b)..b] {
        if *x != b'\n' && *x != b'\r' {
            *x = b' ';
        }
    }
}
