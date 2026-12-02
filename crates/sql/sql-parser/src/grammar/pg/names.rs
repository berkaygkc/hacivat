//! PostgreSQL's name positions (M5 Task 13; the T4b carry "`ColName`/`TypeFuncName`
//! positions"). The server's grammar takes a keyword as a name by its category (`kwlist.h`):
//!
//! - **`ColId`** (column, table, schema, alias, CTE and window names, the first part of a
//!   qualified name): an identifier, an unreserved or a column-name keyword (`int`, `coalesce`),
//!   never a type/function-name keyword (`left`, `join`, `verbose`) or a reserved one.
//! - **`type_function_name`** (a one-word function or type name, a named argument): an
//!   identifier, an unreserved or a type/function-name keyword (`left(…)`), never a column-name
//!   keyword (`int(5)`, `char(5)` are errors) or a reserved one.
//! - **`ColLabel`** (after `AS` in a target list, a qualified name's later parts: `t.select`):
//!   any word.
//! - **`BareColLabel`** (a target alias without `AS`): any word but the [`AS_LABEL`] keywords.
//!
//! A word in a position its category does not allow is `ReservedWordAsIdentifier` (Tolerant
//! remaps it to `IDENT`; Strict rejects). Checked against libpg_query by
//! `sql-safety/tests/pg_query_oracle.rs`.

use smallvec::SmallVec;
use sql_dialect::keywords::keyword_lookup_at;
use sql_dialect::{DialectId, KwCategory};
use sql_syntax::{DiagArg, SyntaxKind as K};

use crate::ParseErrorCode as E;
use crate::grammar::core::nth_is_name;
use crate::marker::CompletedMarker;
use crate::parser::Parser;

/// A name position of the server's grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pos {
    ColId,
    TypeFunc,
    ColLabel,
    BareLabel,
}

/// The keywords PostgreSQL takes as a column label only after `AS` (`kwlist.h`'s `AS_LABEL`
/// rows, PG 18): `SELECT 1 day` is an error, `SELECT 1 AS day` is not.
pub(crate) const AS_LABEL: &[&str] = &[
    "ARRAY",
    "AS",
    "CHAR",
    "CHARACTER",
    "CREATE",
    "DAY",
    "EXCEPT",
    "FETCH",
    "FILTER",
    "FOR",
    "FROM",
    "GRANT",
    "GROUP",
    "HAVING",
    "HOUR",
    "INTERSECT",
    "INTO",
    "ISNULL",
    "LIMIT",
    "MINUTE",
    "MONTH",
    "NOTNULL",
    "OFFSET",
    "ON",
    "ORDER",
    "OVER",
    "OVERLAPS",
    "PRECISION",
    "RETURNING",
    "SECOND",
    "TO",
    "UNION",
    "VARYING",
    "WHERE",
    "WINDOW",
    "WITH",
    "WITHIN",
    "WITHOUT",
    "YEAR",
];

/// The PostgreSQL keyword category of the token `n` ahead (`None`: not a word, or a word that
/// is no keyword).
pub(crate) fn nth_category(p: &Parser<'_>, n: usize) -> Option<KwCategory> {
    if p.nth(n) != K::WORD {
        return None;
    }
    keyword_lookup_at(DialectId::Postgres, None, p.nth_text(n)).map(|e| e.category)
}

/// Whether the token `n` ahead may stand in `pos` (a quoted identifier always may).
pub(crate) fn nth_name_ok(p: &Parser<'_>, n: usize, pos: Pos) -> bool {
    match p.nth(n) {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        // ## m5-t14c-fr1: a word the server's lexer turns into a look-ahead token is no name.
        K::WORD if nth_lookahead_token(p, n) => false,
        K::WORD => {
            let cat = nth_category(p, n);
            match pos {
                Pos::ColId => !matches!(cat, Some(KwCategory::Reserved | KwCategory::TypeFuncName)),
                Pos::TypeFunc => !matches!(cat, Some(KwCategory::Reserved | KwCategory::ColName)),
                Pos::ColLabel => true,
                Pos::BareLabel => {
                    let w = p.nth_text(n);
                    !AS_LABEL.iter().any(|k| k.eq_ignore_ascii_case(w))
                }
            }
        }
        _ => false,
    }
}

/// Consumes one name token for `pos`: a word becomes `IDENT`, reported first when its category
/// does not fit; a quoted identifier stays as it is.
pub(crate) fn name_token(p: &mut Parser<'_>, pos: Pos) {
    if p.current() == K::WORD {
        if !nth_name_ok(p, 0, pos) {
            let word = p.current_text().to_string();
            p.error_with(
                E::ReservedWordAsIdentifier,
                SmallVec::from_iter([DiagArg::Sql(word.into())]),
            );
        }
        p.bump_remap(K::IDENT);
    } else {
        p.bump();
    }
}

/// `kind { name }` over one name token (the caller checked [`nth_is_name`]).
pub(crate) fn name_node(p: &mut Parser<'_>, kind: K, pos: Pos) -> CompletedMarker {
    let m = p.start();
    name_token(p, pos);
    m.complete(p, kind)
}

/// `QUALIFIED_NAME { NAME_REF ('.' NAME_REF)* }`, flat (R-M5-53), at a name: the first part in
/// `first`, the later ones `ColLabel` (any word). Stops before a `.` that leads to `*` (the
/// caller's `Star`); a `.` with no name after it stays in the node with `ExpectedIdentifier`.
pub(crate) fn qualified_name(p: &mut Parser<'_>, first: Pos) -> CompletedMarker {
    // ## m5-t14a: in a RETURNING list at an unknown server version, a name starting with `old`
    // or `new` may be PG 18's row reference or (before 18) a relation: classifier-unsupported.
    if p.old_new_refs() && at_old_or_new(p) {
        p.flag_classifier_unsupported();
    }
    let m = p.start();
    name_node(p, K::NAME_REF, first);
    while p.at(K::DOT) && !(p.nth(1) == K::OP && p.nth_text(1) == "*") {
        p.bump();
        if nth_is_name(p, 0) {
            name_node(p, K::NAME_REF, Pos::ColLabel);
        } else {
            p.error(E::ExpectedIdentifier);
            break;
        }
    }
    m.complete(p, K::QUALIFIED_NAME)
}

/// ## m5-t14a: whether the current token names PG 18's `old`/`new` row: the word `old` or `new`
/// (any case), the quoted `"old"`/`"new"`, or any Unicode-quoted name (not decoded here: fail
/// closed).
fn at_old_or_new(p: &Parser<'_>) -> bool {
    match p.current() {
        K::WORD => {
            let w = p.current_text();
            w.eq_ignore_ascii_case("old") || w.eq_ignore_ascii_case("new")
        }
        K::QUOTED_IDENT => matches!(p.current_text(), "\"old\"" | "\"new\""),
        K::UNICODE_QUOTED_IDENT => true,
        _ => false,
    }
}

/// The number of tokens of a qualified name at the token `n` ahead (`a`, `a.b`, …; at most 32
/// parts, a bounded look ahead), or 0 when no name starts there.
pub(crate) fn qualified_len(p: &Parser<'_>, n: usize) -> usize {
    if !nth_is_name(p, n) {
        return 0;
    }
    let mut len = 1;
    while len < 64 && p.nth(n + len) == K::DOT && nth_is_name(p, n + len + 1) {
        len += 2;
    }
    len
}

/// ## m5-t14c: the server's normalised form of one name token's text (`downcase_identifier`):
/// an unquoted word in ASCII lower case, a quoted identifier unquoted (`""` → `"`) and kept as it
/// is; `None` for a Unicode-quoted one (not decoded here: callers fail closed).
pub(crate) fn folded_name(text: &str) -> Option<String> {
    if let Some(inner) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        return Some(inner.replace("\"\"", "\""));
    }
    if text.starts_with(['U', 'u']) && text[1..].starts_with('&') {
        return None;
    }
    Some(text.to_ascii_lowercase())
}

/// ## m5-t14c-fr1: whether the word `n` ahead is one the server's lexer replaces with a
/// look-ahead token (`parser.c` `base_yylex`): `FORMAT` before `JSON` (`FORMAT_LA`), `NOT` before
/// `BETWEEN|IN|LIKE|ILIKE|SIMILAR` (`NOT_LA`), `NULLS` before `FIRST|LAST` (`NULLS_LA`), `WITH`
/// before `TIME|ORDINALITY` (`WITH_LA`), `WITHOUT` before `TIME` (`WITHOUT_LA`). No name position
/// takes those tokens (a quoted next word is an identifier, not the keyword: no look-ahead).
pub(crate) fn nth_lookahead_token(p: &Parser<'_>, n: usize) -> bool {
    if p.nth(n) != K::WORD || p.nth(n + 1) != K::WORD {
        return false;
    }
    let next = p.nth_text(n + 1);
    let is = |w: &str| next.eq_ignore_ascii_case(w);
    let w = p.nth_text(n);
    if w.eq_ignore_ascii_case("FORMAT") {
        is("JSON")
    } else if w.eq_ignore_ascii_case("NOT") {
        is("BETWEEN") || is("IN") || is("LIKE") || is("ILIKE") || is("SIMILAR")
    } else if w.eq_ignore_ascii_case("NULLS") {
        is("FIRST") || is("LAST")
    } else if w.eq_ignore_ascii_case("WITH") {
        is("TIME") || is("ORDINALITY")
    } else if w.eq_ignore_ascii_case("WITHOUT") {
        is("TIME")
    } else {
        false
    }
}
