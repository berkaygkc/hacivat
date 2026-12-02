//! Editor boundary refinement (SPLIT-03 steps 4-5, R-M5-30; Task 46).
//!
//! The input is a document's editor-mode split (`recover::editor`). Where the splitter guessed
//! a missing `;` (a statement-start word first on its line inside a statement: a cut, with
//! `MissingSemicolonSuspected` on its word), the pieces of that statement form a *run*. An
//! oracle judges each run: "the whole fails and every piece parses" keeps the split (and
//! confirms it: what a missing `;` looks like); "the whole parses" merges the pieces back
//! (`INSERT INTO t` / `WITH …` / `EXPLAIN` before a blank line and a `SELECT`, which the
//! splitter's head rules cut once they are nested two deep). Anything else, an oracle that
//! cannot answer included, keeps the provisional split. A run of more than two pieces is also
//! judged by its parts: the fewest segments such that every segment of several pieces parses
//! as one statement (`EXPLAIN`↵`WITH x AS (…)`↵`SELECT …`↵`SELECT 2` gives two).
//!
//! PostgreSQL asks libpg_query (`sql_oracle_pg::split_check::PgSplitOracle`, at diagnostics
//! priority, coalesced per statement and dropped when stale); MySQL, MariaDB and SQLite ask the
//! own Strict parser (`sql_parser::split_check::OwnStrictOracle`, on the parse pool). Client
//! and named parameters are normalised first ([`normalise_params`]): libpg_query reads `$name`
//! as a lone `$` and `:name` not at all.
//!
//! What refinement may change, and what it never does:
//! - It only **removes** heuristic boundaries (merges) or confirms them; it never adds one.
//!   Blank lines alone never split (D-05), so an item that holds a blank line but no cut has
//!   nothing to judge.
//! - Every item it returns keeps its confidence: a merged run stays `Heuristic` (execution
//!   still reports the `MissingSemicolon` boundary inside it, R-M3-8), and `ambiguous` is not
//!   part of its answer at all.
//! - It reads the editor split only. **Execution mode never reads it** (SPLIT-03 step 6): Run,
//!   the preview band (`exec_range::resolve`, `caret_statement`), the same-frame copy and D-011
//!   are unchanged by it; it is a pure function of a snapshot and touches nothing.
//! - Its answer carries the document version it was computed for ([`Refined::version`]); the
//!   worker applies it only while that version is current ([`Refined::if_current`]; wiring:
//!   Task 39).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use sql_dialect::{DialectCtx, DialectId};
use sql_lexer::{LexState, TokenKind, lex};
use sql_text::{TextRange, TextSize};

use crate::document::DocSnapshot;
use crate::item::{Confidence, DiagCode, Diagnostic, Item, Stmt};
use crate::key::StmtKey;
use crate::splitter::{lexer_for, size};

// ## m5-t46: the seam's types, filled.

/// What an oracle says about a fragment that heuristic boundaries cut into pieces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FragmentVerdict {
    /// The fragment parses as one statement: merge the pieces back.
    WholeParses,
    /// The whole fails and every piece parses: keep the split (confirmed).
    WholeFailsPiecesParse,
    /// Neither: keep the provisional split (still uncertain).
    Neither,
    /// The oracle could not answer (busy, stale, too deep, not implemented): keep the
    /// provisional split.
    Unavailable,
}

/// A parser that judges fragments for refinement.
///
/// - `at` is where the fragment starts in the document: the statement a job is for, so an
///   oracle can coalesce jobs per statement (R-M5-28).
/// - `fragment` is the text from the first piece's first token to the last piece's last token,
///   its parameters normalised ([`normalise_params`]); `pieces` are ranges of `fragment`, in
///   order, each from a statement-start word (or the fragment's start) to its last token.
/// - A single piece covering the whole fragment asks whether it parses: `WholeParses` or
///   `Neither`.
///
/// An oracle must answer from the text alone and never block on the UI thread.
pub trait FragmentOracle {
    fn check(&self, at: TextSize, fragment: &str, pieces: &[TextRange]) -> FragmentVerdict;
}

/// The document version a refinement was asked at, and the document's current version (the
/// worker bumps it on every edit). An oracle answers `Unavailable` without parsing once it is
/// stale; libpg_query's queue drops a stale job unrun (R-M5-28).
#[derive(Debug, Clone)]
pub struct DocVersion {
    pub current: Arc<AtomicU64>,
    pub version: u64,
}

impl DocVersion {
    /// Whether the document has moved on from `version`.
    pub fn is_stale(&self) -> bool {
        self.current.load(Ordering::SeqCst) != self.version
    }
}

/// The longest run judged by its pieces and parts (module docs). A longer run is only asked
/// whether it parses whole (one parse): merged if it does, kept unconfirmed otherwise.
pub const MAX_RUN_PIECES: usize = 8;

/// The largest run (its fragment's bytes) judged by its parts: a larger one is judged as a
/// whole and by its pieces only. With [`MAX_RUN_PIECES`] the parses for one run are bounded:
/// two pieces 3; three to eight 1 + n for the whole and its pieces, then one per proper segment
/// (at most 35), so at most 44, each of at most 64 KiB; more than eight pieces 1.
pub const MAX_PARTS_BYTES: usize = 64 << 10;

/// The refined editor items of one document version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refined {
    /// The document version the refinement was computed for (the caller's).
    pub version: u64,
    /// The editor items with every merged run made one item.
    pub items: Vec<Item>,
    /// The editor split's diagnostics without the `MissingSemicolonSuspected` of the merged
    /// boundaries.
    pub diagnostics: Vec<Diagnostic>,
    /// The cuts (the start word's range) the oracle confirmed: the pieces on both sides parse
    /// and the two together do not. Task 39 shows `MissingSemicolonSuspected` there as a hint.
    pub confirmed: Vec<TextRange>,
    /// The cuts merged back.
    pub merged: Vec<TextRange>,
    /// Whether any boundary changed (`!merged.is_empty()`).
    pub changed: bool,
}

impl Refined {
    /// The refinement, if `current` is still the version it was computed for; `None` (drop
    /// it) otherwise.
    pub fn if_current(self, current: u64) -> Option<Refined> {
        (self.version == current).then_some(self)
    }
}

/// Refines the heuristic boundaries of `snap`'s editor split with `oracle` (module docs).
/// `version` is the document version `snap` is, carried into the answer.
pub fn refine(snap: &DocSnapshot, version: u64, oracle: &dyn FragmentOracle) -> Refined {
    let split = snap.editor_split();
    let text = snap.text();
    let cuts: Vec<TextRange> = split
        .diagnostics
        .iter()
        .filter(|d| d.code == DiagCode::MissingSemicolonSuspected)
        .map(|d| d.range)
        .collect();
    let mut out = Refined {
        version,
        items: Vec::with_capacity(split.items.len()),
        diagnostics: Vec::new(),
        confirmed: Vec::new(),
        merged: Vec::new(),
        changed: false,
    };
    let items = &split.items;
    let mut i = 0;
    while i < items.len() {
        // The run that starts at `i`: statements joined by cuts.
        let mut j = i;
        while j + 1 < items.len() && is_cut(&items[j], &items[j + 1], &cuts) {
            j += 1;
        }
        if j == i {
            out.items.push(items[i]);
            i += 1;
            continue;
        }
        let run: Vec<Stmt> = items[i..=j]
            .iter()
            .filter_map(|it| it.statement().copied())
            .collect();
        // ## m5-t46 fix round 1 (m5): a run with a client command in it (a psql `\echo` line
        // between its lines) is not SQL to any oracle: never refined.
        let span = TextRange::new(run[0].strict.start(), run[run.len() - 1].strict.end());
        let c = split
            .client
            .partition_point(|c| c.range.end() <= span.start());
        if split
            .client
            .get(c)
            .is_some_and(|c| c.range.start() < span.end())
        {
            out.items.extend_from_slice(&items[i..=j]);
            i = j + 1;
            continue;
        }
        let plan = judge(text, snap.ctx(), &run, oracle);
        for seg in &plan.segments {
            out.items
                .push(Item::Statement(merge(snap, &run[seg.start..seg.end])));
            for p in &run[seg.start + 1..seg.end] {
                out.merged.push(cut_of(p));
            }
        }
        out.confirmed
            .extend(plan.confirmed.iter().map(|&k| cut_of(&run[k])));
        i = j + 1;
    }
    // `merged` is in text order (runs and their pieces are visited in order).
    let merged = |r: TextRange| {
        out.merged
            .binary_search_by_key(&r.start(), |c| c.start())
            .is_ok_and(|n| out.merged[n] == r)
    };
    out.diagnostics = split
        .diagnostics
        .iter()
        .filter(|d| !(d.code == DiagCode::MissingSemicolonSuspected && merged(d.range)))
        .copied()
        .collect();
    out.changed = !out.merged.is_empty();
    out
}

/// Whether the boundary between `a` and the next item `b` is a heuristic cut: both are
/// `Heuristic` statements, `a` has no terminator, and `b` starts at the start word a
/// `MissingSemicolonSuspected` names. The stability rule's provisional items (after an
/// unterminated construct) carry no such diagnostic and are never joined.
fn is_cut(a: &Item, b: &Item, cuts: &[TextRange]) -> bool {
    let (Item::Statement(a), Item::Statement(b)) = (a, b) else {
        return false;
    };
    a.confidence == Confidence::Heuristic
        && b.confidence == Confidence::Heuristic
        && a.terminator.is_none()
        && a.strict.end() <= b.strict.start()
        && b.head.first_token.is_some_and(|w| {
            w.start() == b.strict.start()
                && cuts
                    .binary_search_by_key(&w.start(), |c| c.start())
                    .is_ok_and(|n| cuts[n] == w)
        })
}

/// The cut before piece `p` (its start word).
fn cut_of(p: &Stmt) -> TextRange {
    p.head
        .first_token
        .unwrap_or_else(|| TextRange::empty(p.strict.start()))
}

/// The pieces `run` as one statement: from the first one's start to the last one's end.
/// Its confidence stays `Heuristic` (module docs); its key is the merged text's.
fn merge(snap: &DocSnapshot, run: &[Stmt]) -> Stmt {
    let (first, last) = (run[0], run[run.len() - 1]);
    if run.len() == 1 {
        return first;
    }
    let strict = TextRange::new(first.strict.start(), last.strict.end());
    let delimiter = snap.split_start_at(strict.start()).delimiter;
    Stmt {
        strict,
        smart: TextRange::new(first.smart.start(), last.smart.end()),
        terminator: last.terminator,
        leading_comments: first.leading_comments,
        confidence: Confidence::Heuristic,
        head: first.head,
        key: StmtKey::of(snap.ctx(), delimiter.as_deref(), &snap.text()[strict]),
        copy_data: last.copy_data,
    }
}

/// How a run splits after judging: its segments (piece index ranges, in order) and the pieces
/// whose cut (before them) the oracle confirmed.
struct Plan {
    segments: Vec<std::ops::Range<usize>>,
    confirmed: Vec<usize>,
}

/// What the oracle said a segment does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Parses {
    Yes,
    No,
    Unknown,
}

/// The run's pieces as the fragment `from..to` of `text`, normalised.
struct Fragment {
    at: TextSize,
    text: String,
    pieces: Vec<TextRange>,
}

fn fragment(text: &str, ctx: &DialectCtx, run: &[Stmt]) -> Fragment {
    let from = run[0].strict.start();
    let to = run[run.len() - 1].strict.end();
    let raw = &text[TextRange::new(from, to)];
    let n = normalise_params(raw, ctx);
    let pieces = run
        .iter()
        .map(|p| {
            let s = usize::from(p.strict.start() - from);
            let e = usize::from(p.strict.end() - from);
            TextRange::new(size(n.map(s)), size(n.map(e)))
        })
        .collect();
    Fragment {
        at: from,
        text: n.text,
        pieces,
    }
}

/// Judges `run` (at least two pieces) with `oracle`.
fn judge(text: &str, ctx: &DialectCtx, run: &[Stmt], oracle: &dyn FragmentOracle) -> Plan {
    let n = run.len();
    let keep = Plan {
        segments: (0..n).map(|k| k..k + 1).collect(),
        confirmed: Vec::new(),
    };
    let whole = fragment(text, ctx, run);
    // ## m5-t46 fix round 1 (m6): a long run is asked whether it parses whole, never piece by
    // piece (its pieces are unbounded in number).
    if n > MAX_RUN_PIECES {
        let one = [TextRange::up_to(size(whole.text.len()))];
        return match oracle.check(whole.at, &whole.text, &one) {
            FragmentVerdict::WholeParses => Plan {
                segments: std::iter::once(0..n).collect(),
                confirmed: Vec::new(),
            },
            _ => keep,
        };
    }
    let by_parts = n > 2 && whole.text.len() <= MAX_PARTS_BYTES;
    match oracle.check(whole.at, &whole.text, &whole.pieces) {
        FragmentVerdict::WholeParses => {
            return Plan {
                segments: std::iter::once(0..n).collect(),
                confirmed: Vec::new(),
            };
        }
        FragmentVerdict::Unavailable => return keep,
        FragmentVerdict::WholeFailsPiecesParse if !by_parts => {
            return Plan {
                confirmed: (1..n).collect(),
                ..keep
            };
        }
        FragmentVerdict::Neither if !by_parts => return keep,
        FragmentVerdict::WholeFailsPiecesParse | FragmentVerdict::Neither => {}
    }
    // Three to `MAX_RUN_PIECES` pieces, at most `MAX_PARTS_BYTES`: which segments parse as one
    // statement.
    let mut parses = vec![vec![Parses::Unknown; n + 1]; n];
    parses[0][n] = Parses::No;
    for len in (1..n).rev() {
        for a in 0..=n - len {
            let seg = fragment(text, ctx, &run[a..a + len]);
            let one = [TextRange::up_to(size(seg.text.len()))];
            parses[a][a + len] = match oracle.check(seg.at, &seg.text, &one) {
                FragmentVerdict::WholeParses => Parses::Yes,
                FragmentVerdict::Unavailable => return keep,
                FragmentVerdict::WholeFailsPiecesParse | FragmentVerdict::Neither => Parses::No,
            };
        }
    }
    // The fewest segments, each one piece or several that parse as one: `best[a]` for the
    // pieces from `a` on, choosing the longest first segment on a tie.
    let mut best: Vec<(usize, usize)> = vec![(0, n); n + 1];
    for a in (0..n).rev() {
        let mut pick = (usize::MAX, a + 1);
        for b in (a + 1..=n).rev() {
            if b - a > 1 && parses[a][b] != Parses::Yes {
                continue;
            }
            let count = 1 + best[b].0;
            if count < pick.0 {
                pick = (count, b);
            }
        }
        best[a] = pick;
    }
    let mut segments = Vec::new();
    let mut a = 0;
    while a < n {
        let b = best[a].1;
        segments.push(a..b);
        a = b;
    }
    let confirmed = segments
        .windows(2)
        .filter(|w| {
            let (s, t) = (&w[0], &w[1]);
            parses[s.start][s.end] == Parses::Yes
                && parses[t.start][t.end] == Parses::Yes
                && parses[s.start][t.end] == Parses::No
        })
        .map(|w| w[1].start)
        .collect();
    Plan {
        segments,
        confirmed,
    }
}

/// A text with its parameters normalised, and where its offsets went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalisedParams {
    pub text: String,
    /// Each replacement: the original range and the range of its replacement, in order.
    pub edits: Vec<(TextRange, TextRange)>,
}

impl NormalisedParams {
    /// Where byte `at` of the original text is in [`NormalisedParams::text`] (a position inside
    /// a replaced parameter goes to the replacement's end).
    pub fn map(&self, at: usize) -> usize {
        let at32 = size(at);
        let mut delta: i64 = 0;
        for (old, new) in &self.edits {
            if old.end() <= at32 {
                delta += i64::from(u32::from(new.len())) - i64::from(u32::from(old.len()));
            } else if old.start() < at32 {
                return usize::from(new.end());
            } else {
                break;
            }
        }
        usize::try_from(i64::try_from(at).unwrap_or(i64::MAX) + delta).unwrap_or(at)
    }
}

/// `text` (one fragment, lexed from the initial state in `ctx`) with client and named
/// parameters replaced by ones the dialect's parser reads (SPLIT-03 step 4): `$1`, `$2`, … in
/// text order on PostgreSQL and its wire-compatible dialects (psql `:{?name}`, a `?` the lexer
/// reads as a parameter, and `$name`, which the server reads as a lone `$`; `:name`, `:'name'`
/// and `:"name"` are left to libpg_query's `split_with_parser`, which tells them from array
/// slices), `?` elsewhere (`:name`, read as a parameter by the lexer or not, and
/// the client variables). A replacement next
/// to an identifier byte gets a space on that side, so it never joins a neighbour. Strings,
/// comments and every other token are left as written.
pub fn normalise_params(text: &str, ctx: &DialectCtx) -> NormalisedParams {
    let pg = matches!(ctx.id, DialectId::Postgres | DialectId::PgWire(_));
    let lexed = lex(text, lexer_for(ctx), ctx.modes, &LexState::Initial);
    let b = text.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80;
    let mut out = String::with_capacity(text.len() + 8);
    let mut edits = Vec::new();
    let mut copied = 0usize;
    let mut k = 0u32;
    let mut i = 0;
    while i < lexed.len() {
        let r = lexed.range(i);
        let (s, mut e) = (usize::from(r.start()), usize::from(r.end()));
        let kind = lexed.kind(i);
        // ## m5-t46 fix round 1 (m3): on PostgreSQL `:name`, `:'name'` and `:"name"` are left
        // to `split_with_parser`, which normalises them only where they cannot be an array
        // slice (`a[1:n]`); only `:{?name}` is replaced here.
        let mut take = if pg {
            kind == TokenKind::QuestionParam
                || (kind == TokenKind::ClientVar && text[s..e].starts_with(":{"))
        } else {
            matches!(kind, TokenKind::NamedParam | TokenKind::ClientVar)
        };
        let mut next = i + 1;
        // PostgreSQL's `$name` (a lone `$` to the server), and elsewhere a client `:name` the
        // dialect's lexer does not read as a parameter (MySQL): the sigil and the word after it.
        let sigil = if pg { "$" } else { ":" };
        let joined = !take
            && matches!(kind, TokenKind::Unknown | TokenKind::Op)
            && &text[s..e] == sigil
            && !(s > 0 && ident(b[s - 1]))
            && next < lexed.len()
            && usize::from(lexed.range(next).start()) == e
            && lexed.kind(next) == TokenKind::Word;
        if joined {
            take = true;
            e = usize::from(lexed.range(next).end());
            next += 1;
        }
        if take {
            k += 1;
            out.push_str(&text[copied..s]);
            let start = out.len();
            if s > 0 && ident(b[s - 1]) {
                out.push(' ');
            }
            if pg {
                out.push('$');
                out.push_str(&k.to_string());
            } else {
                out.push('?');
            }
            if b.get(e).is_some_and(|c| ident(*c)) {
                out.push(' ');
            }
            edits.push((range(s, e), range(start, out.len())));
            copied = e;
        }
        i = next;
    }
    out.push_str(&text[copied..]);
    NormalisedParams { text: out, edits }
}

fn range(a: usize, b: usize) -> TextRange {
    TextRange::new(size(a), size(b))
}
