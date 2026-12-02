//! The token-level keyword-case normaliser (SQL-FMT-03; Task 29), for statements and dialects
//! the tree formatter does not format (and the `editor.keyword_case` command).
//!
//! 1. The **whole text** is lexed (its client commands and `DELIMITER` lines included), so a
//!    range that starts or ends inside a string, a dollar body, a comment or a word changes
//!    nothing there: only tokens lying wholly inside the range are touched (fix round 1, I1).
//! 2. Candidates: unquoted words that are reserved in every server line the context may mean
//!    ([`reserved_for_case`]: the parser's reading, `sql_parser::is_reserved_word`, made
//!    version-safe). A reserved word can never be an unquoted name, so its case means nothing;
//!    a contextual keyword (`name`, `type`, `left` in PostgreSQL, `status` in MySQL) may be one
//!    and is never touched.
//! 3. Not after `AS` (a label may be a reserved word: `SELECT 1 AS select`), not next to a `.`
//!    (a qualified name's parts are names: `t.select`, MySQL `db.order`), and not directly
//!    before `(` where the dialect has built-in functions named by reserved words (MySQL,
//!    MariaDB, SQLite: `left(`, `replace(`; their case is the function-case option's). Words
//!    inside comments, strings, executable comments and hints are not word tokens.
//! 4. ASCII re-casing only (`to_ascii_uppercase`; never the process locale: `i` → `I`, never
//!    `İ`); blanks before a line break trimmed; nothing else.
//! 5. Verified with [`crate::verify::check`] (`KeywordCaseOnly`; PostgreSQL's fingerprint
//!    included) over each **enclosing statement** (the splitter's, terminator included), before
//!    and after; an edit outside every statement (a trailing blank on a comment line) is
//!    verified over its line. A unit that does not verify keeps none of its edits; a dialect
//!    without a lexer profile (ClickHouse, SQL Server, Oracle) gets no edit at all.

use sql_dialect::{DialectCtx, DialectId, ServerVersion};
use sql_lexer::{TokenFlags, TokenKind};
use sql_split::{SplitMode, SplitStart, split_from};
use sql_text::{TextEdit, TextRange, TextSize};

use crate::options::KeywordCase;
use crate::verify::{AllowedChanges, check, client_for, lex_for};

/// MySQL 8.0's new reserved words (the MySQL 8.0 reference manual, "New Keywords and Reserved
/// Words in MySQL 8.0", the ones marked reserved): names in MySQL 5.7, so their case matters
/// there. The 8.0 keyword table (8.0.46) marks them reserved for every 8.0 release, but some
/// became reserved only in 8.0.1-8.0.31 (`INTERSECT`: 8.0.31).
const MYSQL_80_NEW_RESERVED: [&str; 25] = [
    "CUBE",
    "CUME_DIST",
    "DENSE_RANK",
    "EMPTY",
    "EXCEPT",
    "FIRST_VALUE",
    "FUNCTION",
    "GROUPING",
    "GROUPS",
    "INTERSECT",
    "JSON_TABLE",
    "LAG",
    "LAST_VALUE",
    "LATERAL",
    "LEAD",
    "NTH_VALUE",
    "NTILE",
    "OF",
    "OVER",
    "PERCENT_RANK",
    "RANK",
    "RECURSIVE",
    "ROW_NUMBER",
    "SYSTEM",
    "WINDOW",
];

/// The release from which every word of [`MYSQL_80_NEW_RESERVED`] is reserved.
const MYSQL_80_ALL_RESERVED: ServerVersion = ServerVersion::new(8, 0, 31);
/// The oldest line the MySQL keyword tables hold.
const MYSQL_BASELINE: ServerVersion = ServerVersion::new(8, 0, 0);
/// A MariaDB release older than every version gate of the parser's MariaDB list.
const MARIADB_OLDEST: ServerVersion = ServerVersion::new(10, 0, 0);

/// Whether `word`'s case can never matter in `ctx` (fix round 1, I3): it is reserved in every
/// server line `ctx` may mean, so it can never be an unquoted name there.
///
/// - PostgreSQL, PG-wire, SQLite: the parser's reading (one keyword snapshot each).
/// - MySQL: at a known version from 8.0.31 on, the parser's reading; below that or unknown,
///   reserved in the 8.0 table and the newest table, and not one of the words 8.0 newly
///   reserved (5.7 and early 8.0 servers take them as names: `rank`, `system`, `groups`).
/// - MariaDB: at a known version, the parser's version-aware list; unknown, reserved both in
///   the newest line and below every version gate.
/// - Generic (an unknown server): reserved in every source dialect, each read as unknown.
pub fn reserved_for_case(ctx: &DialectCtx, word: &str) -> bool {
    let at = |id: DialectId, version: Option<ServerVersion>| {
        let mut c = *ctx;
        c.id = id;
        c.version = version;
        sql_parser::is_reserved_word(&c, word)
    };
    let new_in_80 = || {
        MYSQL_80_NEW_RESERVED
            .iter()
            .any(|w| w.eq_ignore_ascii_case(word))
    };
    match ctx.id {
        DialectId::MySql => match ctx.version {
            Some(v) if v >= MYSQL_80_ALL_RESERVED => at(DialectId::MySql, Some(v)),
            Some(v) if v >= MYSQL_BASELINE => at(DialectId::MySql, Some(v)) && !new_in_80(),
            _ => {
                at(DialectId::MySql, None)
                    && at(DialectId::MySql, Some(MYSQL_BASELINE))
                    && !new_in_80()
            }
        },
        DialectId::MariaDb => match ctx.version {
            Some(v) => at(DialectId::MariaDb, Some(v)),
            None => at(DialectId::MariaDb, None) && at(DialectId::MariaDb, Some(MARIADB_OLDEST)),
        },
        DialectId::Generic => [
            DialectId::Postgres,
            DialectId::MySql,
            DialectId::MariaDb,
            DialectId::Sqlite,
        ]
        .into_iter()
        .all(|d| {
            let mut c = *ctx;
            c.id = d;
            c.version = None;
            reserved_for_case(&c, word)
        }),
        _ => sql_parser::is_reserved_word(ctx, word),
    }
}

/// The edits (offsets into `text`) that recase the reserved words lying wholly inside
/// `text[range]` and trim the blanks before its line breaks; none where safety cannot be proven
/// (module docs).
pub fn normalize_keywords(
    text: &str,
    range: TextRange,
    case: KeywordCase,
    ctx: &DialectCtx,
) -> Vec<TextEdit> {
    let (start, end) = (usize::from(range.start()), usize::from(range.end()));
    if text.get(start..end).is_none() {
        return Vec::new();
    }
    let candidates = edits_in(text, range, case, ctx);
    if candidates.is_empty() {
        return candidates;
    }
    // Group the edits by the statement (or, outside every statement, the line) they lie in,
    // and keep a group only if the unit verifies before and after.
    let units = statement_units(text, ctx);
    let mut groups: Vec<(TextRange, Vec<TextEdit>)> = Vec::new();
    for e in candidates {
        let unit = units
            .iter()
            .copied()
            .find(|u| u.contains_range(e.delete))
            .unwrap_or_else(|| line_of(text, e.delete));
        match groups.iter_mut().find(|(u, _)| *u == unit) {
            Some((_, edits)) => edits.push(e),
            None => groups.push((unit, vec![e])),
        }
    }
    let mut out = Vec::new();
    for (unit, edits) in groups {
        if unit_verifies(text, unit, &edits, ctx) {
            out.extend(edits);
        }
    }
    out.sort_by_key(|e| e.delete.start());
    out
}

/// The statements of `text` as the editor splits them, each with its terminator.
fn statement_units(text: &str, ctx: &DialectCtx) -> Vec<TextRange> {
    let split = split_from(
        text,
        ctx,
        client_for(ctx.id),
        SplitMode::Editor,
        &SplitStart::default(),
    );
    split
        .statements()
        .map(|s| {
            let end = s.terminator.map_or(s.strict.end(), |t| t.end());
            TextRange::new(s.strict.start(), end.max(s.strict.end()))
        })
        .collect()
}

/// The line holding `r`, without its line break.
fn line_of(text: &str, r: TextRange) -> TextRange {
    let (s, e) = (usize::from(r.start()), usize::from(r.end()));
    let start = text[..s].rfind('\n').map_or(0, |i| i + 1);
    let end = text[e..].find('\n').map_or(text.len(), |i| e + i);
    let size = |n: usize| TextSize::try_from(n).unwrap_or(TextSize::from(u32::MAX));
    TextRange::new(size(start), size(end))
}

/// Whether `unit` of `text` with `edits` applied is a keyword-case-only rewrite of it.
fn unit_verifies(text: &str, unit: TextRange, edits: &[TextEdit], ctx: &DialectCtx) -> bool {
    let Some(before) = text.get(usize::from(unit.start())..usize::from(unit.end())) else {
        return false;
    };
    let mut after = before.to_owned();
    for e in edits.iter().rev() {
        let local = TextEdit {
            delete: e.delete - unit.start(),
            insert: e.insert.clone(),
        };
        if local.apply(&mut after).is_err() {
            return false;
        }
    }
    check(before, &after, ctx, AllowedChanges::KeywordCaseOnly).is_ok()
}

/// Whether the dialect has built-in functions named by reserved words.
fn reserved_function_names(d: DialectId) -> bool {
    !matches!(d, DialectId::Postgres | DialectId::PgWire(_))
}

/// The candidate edits (offsets into `text`), in order, unverified: tokens of the whole text's
/// lexing that lie wholly inside `range`.
fn edits_in(text: &str, range: TextRange, case: KeywordCase, ctx: &DialectCtx) -> Vec<TextEdit> {
    let Ok(lexed) = lex_for(text, ctx) else {
        return Vec::new();
    };
    let token = |i: usize| {
        let r = lexed.range(i);
        &text[usize::from(r.start())..usize::from(r.end())]
    };
    let neighbour = |i: usize| {
        !matches!(
            lexed.kind(i),
            TokenKind::Whitespace
                | TokenKind::Newline
                | TokenKind::LineComment
                | TokenKind::BlockComment
                | TokenKind::HintComment
        )
    };
    let prev = |i: usize| (0..i).rev().find(|&j| neighbour(j));
    let next = |i: usize| (i + 1..lexed.len()).find(|&j| neighbour(j));
    let tokens = lexed.tokens_in(range);
    let mut edits = Vec::new();
    for i in tokens {
        if !range.contains_range(lexed.range(i)) {
            continue;
        }
        match lexed.kind(i) {
            TokenKind::Word if case != KeywordCase::Preserve => {
                let word = token(i);
                if !reserved_for_case(ctx, word) {
                    continue;
                }
                let p = prev(i);
                let n = next(i);
                let after_as = p.is_some_and(|j| {
                    lexed.kind(j) == TokenKind::Word && token(j).eq_ignore_ascii_case("AS")
                });
                let dot = |j: Option<usize>| j.is_some_and(|j| lexed.kind(j) == TokenKind::Dot);
                let call = reserved_function_names(ctx.id)
                    && i + 1 < lexed.len()
                    && lexed.kind(i + 1) == TokenKind::LParen;
                if after_as || dot(p) || dot(n) || call {
                    continue;
                }
                let cased = match case {
                    KeywordCase::Upper => word.to_ascii_uppercase(),
                    KeywordCase::Lower => word.to_ascii_lowercase(),
                    KeywordCase::Preserve => continue,
                };
                if cased != word {
                    edits.push(TextEdit {
                        delete: lexed.range(i),
                        insert: cased,
                    });
                }
            }
            TokenKind::Whitespace if !lexed.flags(i).contains(TokenFlags::BOM) => {
                let trailing = i + 1 == lexed.len() || lexed.kind(i + 1) == TokenKind::Newline;
                if trailing {
                    edits.push(TextEdit {
                        delete: lexed.range(i),
                        insert: String::new(),
                    });
                }
            }
            _ => {}
        }
    }
    edits
}
