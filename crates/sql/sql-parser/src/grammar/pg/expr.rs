//! PostgreSQL expression primaries (M5 Task 13; SQL-PARSE-03 PG): the core's primaries
//! (`grammar::core::atom`) with PostgreSQL's own forms, as the server's grammar reads them
//! (`c_expr`, `AexprConst`, `func_expr`, `func_expr_common_subexpr`):
//!
//! - string literals and their continuation (`'a'\n'b'` is one `LITERAL` of two tokens; a
//!   continuation needs a line break, with only spaces and line comments around it, and the next
//!   string must be a plain `'…'`; anything else is `StringContinuationNeedsNewline`);
//! - typed literals (`DATE '…'`, `int4 '1'`, `s.t '…'`, `timestamp(3) with time zone '…'`,
//!   `double precision '1'`) and interval literals (`INTERVAL '1' DAY TO HOUR`);
//! - the SQL value functions (`CURRENT_USER`, `CURRENT_SCHEMA`, … as literals;
//!   `CURRENT_TIMESTAMP(3)`);
//! - names and calls by PostgreSQL's keyword positions (`names`): calls with `DISTINCT`/`ALL`,
//!   `VARIADIC`, named arguments (`=>`, `:=`), `ORDER BY` inside, `WITHIN GROUP`, `FILTER`,
//!   `OVER`; the column-name keywords with a call form of their own (`COALESCE`, `NULLIF`, …)
//!   take plain arguments only;
//! - `ARRAY[…]` (nested brackets: all elements arrays or none), `ARRAY(query)`;
//! - the special forms `EXTRACT`, `SUBSTRING`, `TRIM`, `POSITION`, `OVERLAY`;
//! - `OPERATOR(schema.op)` (read by the Pratt parser, `crate::expr`);
//! - parenthesised expressions, rows and subqueries, `((SELECT 1) UNION (SELECT 2))` included.
//!
//! What the tree cannot hold (`XMLELEMENT`, `JSON_OBJECT`, `TREAT`, `COLLATION FOR`,
//! `NORMALIZE(x, NFC)`, `IS JSON`, `ROWS FROM`, …) is an error, so Strict rejects it (F31).
//! Every primary that holds an expression goes through `Parser::nest`.

use sql_dialect::kw;
use sql_syntax::SyntaxKind as K;

use super::names::{self, Pos, qualified_len};
use super::types;
use crate::ParseErrorCode as E;
use crate::grammar::core::atom;
use crate::grammar::core::recovery::{ALIAS_STOP, EXPR_KWS, STATEMENT_KWS};
use crate::grammar::core::{
    at_op, expect_r_paren, expr_or_missing, missing_expr, nth_is_name, nth_starts_query,
};
use crate::marker::CompletedMarker;
use crate::parser::Parser;

/// One primary (PostgreSQL), or `None` when none starts here.
pub(crate) fn primary(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    match p.current() {
        K::STRING | K::BIT_STRING | K::HEX_STRING => Some(string_literal(p)),
        K::NUMBER | K::DOLLAR_STRING => {
            let m = p.start();
            p.bump();
            Some(m.complete(p, K::LITERAL))
        }
        K::POSITIONAL_PARAM | K::QUESTION_PARAM | K::NAMED_PARAM => {
            let m = p.start();
            p.bump();
            Some(m.complete(p, K::PARAM_EXPR))
        }
        K::L_PAREN => Some(paren(p)),
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => Some(name_or_call(p)),
        K::WORD => word(p),
        _ => None,
    }
}

/// Whether the trivia before the token `n` ahead continues a string: a line break, with only
/// spaces, line breaks and line comments (the server's `whitespace_with_newline`).
fn continues_string(p: &Parser<'_>, n: usize) -> bool {
    let trivia = p.trivia_before(n);
    trivia.contains(&K::NEWLINE)
        && trivia
            .iter()
            .all(|k| matches!(k, K::WHITESPACE | K::NEWLINE | K::LINE_COMMENT))
}

/// `LITERAL { 'string' 'string'* }`: a string and its continuations.
fn string_literal(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump();
    while p.at(K::STRING) {
        let plain = p.current_text().starts_with('\'');
        if !(plain && continues_string(p, 0)) {
            p.error(E::StringContinuationNeedsNewline);
        }
        p.bump();
    }
    m.complete(p, K::LITERAL)
}

/// The SQL value functions written without parentheses (`Literal`'s words).
const VALUE_WORDS: &[&str] = &[
    "NULL",
    "TRUE",
    "FALSE",
    "CURRENT_DATE",
    "CURRENT_ROLE",
    "CURRENT_USER",
    "SESSION_USER",
    "SYSTEM_USER",
    "USER",
    "CURRENT_CATALOG",
];

/// The value functions that also take a precision (`CURRENT_TIMESTAMP(3)`).
const PRECISION_WORDS: &[&str] = &[
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "LOCALTIME",
    "LOCALTIMESTAMP",
];

/// Column-name keywords with a call form of their own that takes plain arguments (no
/// `DISTINCT`, `ORDER BY`, named arguments, `*`, `FILTER` or `OVER`), with their argument
/// counts (min, max).
const PLAIN_CALLS: &[(&str, usize, usize)] = &[
    ("COALESCE", 1, usize::MAX),
    ("GREATEST", 1, usize::MAX),
    ("LEAST", 1, usize::MAX),
    ("NULLIF", 2, 2),
    ("GROUPING", 1, usize::MAX),
    // `NORMALIZE(x, NFC)`'s form keyword would read as a column: only the one-argument form.
    ("NORMALIZE", 1, 1),
    ("MERGE_ACTION", 0, 0),
];

/// The special forms read here.
const SPECIAL: &[&str] = &["EXTRACT", "SUBSTRING", "TRIM", "POSITION", "OVERLAY"];

/// A primary that starts with a word.
fn word(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    let call_follows = p.nth(1) == K::L_PAREN;
    let w = p.current_text();
    let is = |s: &str| w.eq_ignore_ascii_case(s);
    let one_of = |list: &[&str]| list.iter().any(|s| w.eq_ignore_ascii_case(s));
    if one_of(VALUE_WORDS)
        || (is("CURRENT_SCHEMA") && !call_follows)
        || (one_of(PRECISION_WORDS) && !call_follows)
    {
        let m = p.start();
        p.bump();
        return Some(m.complete(p, K::LITERAL));
    }
    if one_of(PRECISION_WORDS) {
        return Some(precision_call(p));
    }
    if is("CASE") {
        return Some(atom::case(p));
    }
    if call_follows && is("CAST") {
        return Some(atom::cast_call(p));
    }
    if call_follows && is("EXISTS") {
        return Some(atom::exists(p));
    }
    if call_follows && is("ROW") {
        return Some(atom::row(p));
    }
    if is("ARRAY") && matches!(p.nth(1), K::L_BRACK | K::L_PAREN) {
        return Some(array(p));
    }
    if call_follows && one_of(SPECIAL) {
        return Some(special_form(p));
    }
    if is("INTERVAL") && matches!(p.nth(1), K::STRING | K::DOLLAR_STRING) {
        return Some(interval_literal(p));
    }
    // Typed literals that start with a type keyword: `double precision '1'`, `character
    // varying '…'`, `interval day '…'` (an error: the grammar has no such literal),
    // `timestamp with time zone '…'`, `timestamp(3) '…'`, `numeric(10, 2) '1.5'`.
    let zone = (is("TIMESTAMP") || is("TIME"))
        && (p.nth_at_kw(1, kw::WITH) || p.nth_at_kw(1, kw::WITHOUT))
        && p.nth_at_kw(2, kw::TIME);
    let colname_call = call_follows
        && names::nth_category(p, 0) == Some(sql_dialect::KwCategory::ColName)
        && !PLAIN_CALLS.iter().any(|(n, _, _)| is(n));
    if types::multi_word_len(p) > 0 || zone || colname_call && types_keyword(w) {
        if is("INTERVAL") && types::multi_word_len(p) > 0 {
            // `INTERVAL DAY '1'`: an interval literal's fields follow its string.
            p.error(E::UnexpectedToken);
        }
        return Some(typed_literal(p));
    }
    if call_follows && let Some(&(_, min, max)) = PLAIN_CALLS.iter().find(|(n, _, _)| is(n)) {
        return Some(plain_call(p, min, max));
    }
    if colname_call {
        // `XMLELEMENT(…)`, `JSON_OBJECT(…)`, `TREAT(…)`, …: a form the tree has no place for.
        p.error(E::UnsupportedFeature);
        return Some(name_or_call(p));
    }
    // A clause or expression-structure keyword never starts an expression (it ends the missing
    // one); neither does a word the dialect reads as an operator, nor a join, clause or
    // statement word, even before `(`, unless PostgreSQL has a function of that name
    // (`left(s, 2)`, `right(…)`, `replace(…)`).
    let callable = call_follows && (is("LEFT") || is("RIGHT") || is("REPLACE"));
    if let Some(k) = p.nth_kw(0)
        && (EXPR_KWS.contains(k)
            || (ALIAS_STOP.contains(k) && !callable)
            || (call_follows && STATEMENT_KWS.contains(k) && !callable))
    {
        return None;
    }
    if !callable && crate::expr::is_operator_word(p, w) {
        return None;
    }
    if is("OPERATOR") && call_follows {
        // A malformed `OPERATOR(…)` (a well-formed one is a prefix operator).
        p.error(E::UnexpectedToken);
    }
    Some(name_or_call(p))
}

/// Whether `w` is a type keyword whose typed literal takes modifiers (`numeric(10, 2) '1'`).
fn types_keyword(w: &str) -> bool {
    [
        "FLOAT",
        "CHAR",
        "CHARACTER",
        "VARCHAR",
        "NCHAR",
        "INTERVAL",
        "TIMESTAMP",
        "TIME",
        "DECIMAL",
        "DEC",
        "NUMERIC",
        "BIT",
    ]
    .iter()
    .any(|k| k.eq_ignore_ascii_case(w))
}

/// `TYPED_LITERAL { TYPE_REF 'string' }` at a type name.
fn typed_literal(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    types::type_ref(p);
    if p.at(K::STRING) || p.at(K::DOLLAR_STRING) {
        p.bump();
    } else {
        p.error(E::ExpectedExpression);
    }
    m.complete(p, K::TYPED_LITERAL)
}

/// `INTERVAL_EXPR { 'INTERVAL' LITERAL INTERVAL_UNIT? }`: `INTERVAL '1 day'`, `INTERVAL '1'
/// DAY`, `INTERVAL '1:2' HOUR TO MINUTE` (a precision after `SECOND` has no place: an error).
fn interval_literal(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(); // INTERVAL
    let l = p.start();
    p.bump();
    l.complete(p, K::LITERAL);
    if matches!(
        p.nth_kw(0),
        Some(k) if k == kw::YEAR || k == kw::MONTH || k == kw::DAY || k == kw::HOUR
            || k == kw::MINUTE || k == kw::SECOND
    ) {
        types::interval_fields(p);
        if p.at(K::L_PAREN) {
            p.error(E::UnsupportedFeature);
        }
    }
    m.complete(p, K::INTERVAL_EXPR)
}

/// `CALL_EXPR { QUALIFIED_NAME ARG_LIST }` for `CURRENT_TIMESTAMP(3)` and kin: one integer.
fn precision_call(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    names::qualified_name(p, Pos::ColLabel);
    let a = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        let arg = p.start();
        if p.at(K::NUMBER) && types::is_integer(p.current_text()) {
            let l = p.start();
            p.bump();
            l.complete(p, K::LITERAL);
        } else {
            p.error(E::UnexpectedToken);
            expr_or_missing(p);
        }
        arg.complete(p, K::ARG);
        expect_r_paren(p);
    });
    a.complete(p, K::ARG_LIST);
    m.complete(p, K::CALL_EXPR)
}

/// `CALL_EXPR { QUALIFIED_NAME ARG_LIST }` with plain arguments and their count checked.
fn plain_call(p: &mut Parser<'_>, min: usize, max: usize) -> CompletedMarker {
    let m = p.start();
    names::qualified_name(p, Pos::ColLabel);
    let a = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        let mut n = 0usize;
        if !p.at(K::R_PAREN) {
            loop {
                let arg = p.start();
                if crate::expr::expr(p).is_none() {
                    // `*`, `DISTINCT`, … have no place here.
                    missing_expr(p);
                }
                arg.complete(p, K::ARG);
                n += 1;
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        if n < min || n > max {
            p.error(E::UnexpectedToken);
        }
        expect_r_paren(p);
    });
    a.complete(p, K::ARG_LIST);
    m.complete(p, K::CALL_EXPR)
}

/// `COLUMN_REF { QUALIFIED_NAME }`, `CALL_EXPR { QUALIFIED_NAME ARG_LIST WITHIN_GROUP_CLAUSE?
/// FILTER_CLAUSE? OVER_CLAUSE? }` or `TYPED_LITERAL { TYPE_REF 'string' }` (a name directly
/// followed by a string: `date '…'`, `s.t '…'`). A column's first part is a `ColId`, a one-word
/// function's a `type_function_name`.
pub(crate) fn name_or_call(p: &mut Parser<'_>) -> CompletedMarker {
    let len = qualified_len(p, 0);
    let after = p.nth(len);
    if matches!(after, K::STRING | K::DOLLAR_STRING) {
        return typed_literal(p);
    }
    let m = p.start();
    if after == K::L_PAREN {
        names::qualified_name(p, if len == 1 { Pos::TypeFunc } else { Pos::ColId });
        call_tail(p, true);
        m.complete(p, K::CALL_EXPR)
    } else {
        names::qualified_name(p, Pos::ColId);
        m.complete(p, K::COLUMN_REF)
    }
}

/// What an argument list held (for the checks of `WITHIN GROUP`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ArgInfo {
    distinct: bool,
    order: bool,
    variadic: bool,
    star: bool,
}

/// A call's `ARG_LIST` and, when `windowed`, its `WITHIN GROUP`, `FILTER` and `OVER` (in that
/// order; a call in `FROM` takes none).
pub(crate) fn call_tail(p: &mut Parser<'_>, windowed: bool) {
    let info = arg_list(p);
    if !windowed {
        return;
    }
    if p.at_kw(kw::WITHIN) && p.nth_at_kw(1, kw::GROUP) {
        let w = p.start();
        // The server's checks: no DISTINCT, ORDER BY, VARIADIC or `*` with WITHIN GROUP.
        if info.distinct || info.order || info.variadic || info.star {
            p.error(E::UnexpectedToken);
        }
        p.bump(); // WITHIN
        p.bump(); // GROUP
        let _ = p.nest(|p| {
            if p.expect(K::L_PAREN, E::UnexpectedToken) {
                if p.at_kw(kw::ORDER) {
                    super::select::order_by(p);
                } else {
                    p.expect_kw(kw::ORDER);
                }
                expect_r_paren(p);
            }
        });
        w.complete(p, K::WITHIN_GROUP_CLAUSE);
    }
    if p.at_kw(kw::FILTER) && p.nth(1) == K::L_PAREN {
        let f = p.start();
        p.bump(); // FILTER
        let _ = p.nest(|p| {
            p.bump(); // (
            if p.at_kw(kw::WHERE) {
                super::select::expr_clause(p, K::WHERE_CLAUSE);
            } else {
                p.expect_kw(kw::WHERE);
            }
            expect_r_paren(p);
        });
        f.complete(p, K::FILTER_CLAUSE);
    }
    if p.at_kw(kw::OVER) {
        let o = p.start();
        p.bump(); // OVER
        if p.at(K::L_PAREN) {
            window_spec(p);
        } else if nth_is_name(p, 0) {
            names::name_node(p, K::NAME_REF, Pos::ColId);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        o.complete(p, K::OVER_CLAUSE);
    }
}

/// `ARG_LIST { '(' ('DISTINCT' | 'ALL')? (ARG (',' ARG)*)? ORDER_BY_CLAUSE? ')' }`, at `(`, one
/// nesting level. `ARG { 'VARIADIC'? (NAME ('=>' | ':='))? Expr | STAR }`; `*` only alone,
/// `VARIADIC` only on the last argument, `DISTINCT` and `ORDER BY` only with arguments.
fn arg_list(p: &mut Parser<'_>) -> ArgInfo {
    let m = p.start();
    let mut info = ArgInfo::default();
    let _ = p.nest(|p| {
        p.bump(); // (
        if at_op(p, "*") && p.nth(1) == K::R_PAREN {
            let a = p.start();
            atom::star(p);
            a.complete(p, K::ARG);
            info.star = true;
            p.bump(); // )
            return;
        }
        let quantifier = p.at_kw(kw::DISTINCT) || p.at_kw(kw::ALL);
        if quantifier {
            info.distinct = p.at_kw(kw::DISTINCT);
            p.bump();
        }
        let mut count = 0usize;
        if !p.at(K::R_PAREN) && !p.at_kw(kw::ORDER) {
            loop {
                if info.variadic {
                    // An argument after the VARIADIC one.
                    p.error(E::UnexpectedToken);
                }
                arg(p, &mut info);
                count += 1;
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        if quantifier && count == 0 {
            p.error(E::ExpectedExpression);
        }
        if p.at_kw(kw::ORDER) {
            if count == 0 {
                p.error(E::ExpectedExpression);
            }
            info.order = true;
            super::select::order_by(p);
        }
        expect_r_paren(p);
    });
    m.complete(p, K::ARG_LIST);
    info
}

/// One `ARG`.
fn arg(p: &mut Parser<'_>, info: &mut ArgInfo) {
    let a = p.start();
    if p.eat_kw(kw::VARIADIC) {
        info.variadic = true;
    }
    if atom::star_ahead(p) {
        // `t.*` is a row value; a bare `*` only stands alone.
        if at_op(p, "*") {
            p.error(E::UnexpectedToken);
        }
        atom::star(p);
    } else {
        let named = nth_is_name(p, 0) && p.nth(1) == K::OP && matches!(p.nth_text(1), "=>" | ":=");
        if named {
            names::name_node(p, K::NAME, Pos::TypeFunc);
            p.bump(); // => | :=
        }
        expr_or_missing(p);
    }
    a.complete(p, K::ARG);
}

/// `WINDOW_SPEC { '(' NAME_REF? PARTITION_BY_CLAUSE? ORDER_BY_CLAUSE? FRAME_CLAUSE? ')' }`, at
/// `(`, one nesting level.
pub(crate) fn window_spec(p: &mut Parser<'_>) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        let clause_word = |p: &Parser<'_>| {
            p.at_kw(kw::PARTITION)
                || p.at_kw(kw::ORDER)
                || p.at_kw(kw::RANGE)
                || p.at_kw(kw::ROWS)
                || p.at_kw(kw::GROUPS)
        };
        if nth_is_name(p, 0) && !clause_word(p) {
            names::name_node(p, K::NAME_REF, Pos::ColId);
        }
        if p.at_kw(kw::PARTITION) {
            let c = p.start();
            p.bump();
            if p.expect_kw(kw::BY) {
                loop {
                    expr_or_missing(p);
                    if !p.eat(K::COMMA) {
                        break;
                    }
                }
            }
            c.complete(p, K::PARTITION_BY_CLAUSE);
        }
        if p.at_kw(kw::ORDER) {
            super::select::order_by(p);
        }
        if p.at_kw(kw::RANGE) || p.at_kw(kw::ROWS) || p.at_kw(kw::GROUPS) {
            frame_clause(p);
        }
        expect_r_paren(p);
    });
    m.complete(p, K::WINDOW_SPEC);
}

/// A frame bound's kind, for the server's frame checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bound {
    UnboundedPreceding,
    Preceding,
    CurrentRow,
    Following,
    UnboundedFollowing,
    Missing,
}

/// `FRAME_CLAUSE { ('RANGE' | 'ROWS' | 'GROUPS') (FRAME_BOUND | 'BETWEEN' FRAME_BOUND 'AND'
/// FRAME_BOUND) FRAME_EXCLUSION? }`, with the server's checks (a frame cannot start at
/// `UNBOUNDED FOLLOWING`, end at `UNBOUNDED PRECEDING`, or end before it starts).
fn frame_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // RANGE | ROWS | GROUPS
    let ok = if p.eat_kw(kw::BETWEEN) {
        let start = frame_bound(p);
        let end = if p.expect_kw(kw::AND) {
            frame_bound(p)
        } else {
            Bound::Missing
        };
        !(start == Bound::UnboundedFollowing
            || end == Bound::UnboundedPreceding
            || (start == Bound::CurrentRow && end == Bound::Preceding)
            || (start == Bound::Following && matches!(end, Bound::Preceding | Bound::CurrentRow)))
    } else {
        let start = frame_bound(p);
        // The frame ends at the current row.
        !matches!(start, Bound::UnboundedFollowing | Bound::Following)
    };
    if !ok {
        p.error(E::UnexpectedToken);
    }
    if p.at_kw(kw::EXCLUDE) {
        let e = p.start();
        p.bump();
        if (p.at_kw(kw::CURRENT) && p.nth_at_kw(1, kw::ROW))
            || (p.at_kw(kw::NO) && p.nth_at_kw(1, kw::OTHERS))
        {
            p.bump();
            p.bump();
        } else if p.at_kw(kw::GROUP) || p.at_kw(kw::TIES) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
        e.complete(p, K::FRAME_EXCLUSION);
    }
    m.complete(p, K::FRAME_CLAUSE);
}

/// `FRAME_BOUND { 'UNBOUNDED' ('PRECEDING' | 'FOLLOWING') | 'CURRENT' 'ROW' | Expr
/// ('PRECEDING' | 'FOLLOWING') }`.
fn frame_bound(p: &mut Parser<'_>) -> Bound {
    let m = p.start();
    let bound = if p.at_kw(kw::UNBOUNDED)
        && (p.nth_at_kw(1, kw::PRECEDING) || p.nth_at_kw(1, kw::FOLLOWING))
    {
        p.bump();
        let preceding = p.at_kw(kw::PRECEDING);
        p.bump();
        if preceding {
            Bound::UnboundedPreceding
        } else {
            Bound::UnboundedFollowing
        }
    } else if p.at_kw(kw::CURRENT) && p.nth_at_kw(1, kw::ROW) {
        p.bump();
        p.bump();
        Bound::CurrentRow
    } else {
        expr_or_missing(p);
        if p.eat_kw(kw::PRECEDING) {
            Bound::Preceding
        } else if p.eat_kw(kw::FOLLOWING) {
            Bound::Following
        } else {
            p.expect_kw(kw::PRECEDING);
            Bound::Missing
        }
    };
    m.complete(p, K::FRAME_BOUND);
    bound
}

/// `ARRAY_EXPR { 'ARRAY' '[' … ']' }` or `ARRAY_EXPR { 'ARRAY' '(' SELECT_STMT ')' }`, at
/// `ARRAY` before `[` or `(`.
fn array(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(); // ARRAY
    if p.at(K::L_BRACK) {
        brackets(p);
    } else {
        let _ = p.nest(|p| {
            p.bump(); // (
            if nth_starts_query(p, 0) || p.at(K::L_PAREN) {
                super::select::select_stmt_node(p);
            } else {
                p.expect_kw(kw::SELECT);
            }
            expect_r_paren(p);
        });
    }
    m.complete(p, K::ARRAY_EXPR)
}

/// An array's `'[' … ']'` (the tokens of the current `ARRAY_EXPR`), one nesting level: empty,
/// expressions, or nested arrays (`[[1, 2], [3]]`, each an `ARRAY_EXPR` without the keyword);
/// mixing the two is an error, as in the server's grammar.
fn brackets(p: &mut Parser<'_>) {
    let _ = p.nest(|p| {
        p.bump(); // [
        if p.at(K::R_BRACK) {
            p.bump();
            return;
        }
        let nested = p.at(K::L_BRACK);
        loop {
            if p.at(K::L_BRACK) {
                if !nested {
                    p.error(E::UnexpectedToken);
                }
                let s = p.start();
                brackets(p);
                s.complete(p, K::ARRAY_EXPR);
            } else {
                if nested {
                    p.error(E::UnexpectedToken);
                }
                expr_or_missing(p);
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
        if !p.eat(K::R_BRACK) {
            p.error(E::UnexpectedToken);
        }
    });
}

/// `SPECIAL_FORM_CALL { name '(' SPECIAL_FORM_ARG* ')' }` for `EXTRACT`, `SUBSTRING`, `TRIM`,
/// `POSITION` and `OVERLAY`, at the name before `(`, one nesting level.
fn special_form(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let name = p.current_text().to_ascii_uppercase();
    let _ = p.nest(|p| {
        p.bump(); // the name
        p.bump(); // (
        match name.as_str() {
            "EXTRACT" => extract_args(p),
            "SUBSTRING" => substring_args(p),
            "TRIM" => trim_args(p),
            "POSITION" => position_args(p),
            _ => overlay_args(p),
        }
        expect_r_paren(p);
    });
    m.complete(p, K::SPECIAL_FORM_CALL)
}

/// `SPECIAL_FORM_ARG { 'kw'? Expr }`; the keyword (or `,`) is consumed when `with_kw`.
fn form_arg(p: &mut Parser<'_>, with_kw: bool) {
    let a = p.start();
    if with_kw {
        p.bump();
    }
    expr_or_missing(p);
    a.complete(p, K::SPECIAL_FORM_ARG);
}

/// `(',' Expr)*` as arguments.
fn comma_args(p: &mut Parser<'_>) {
    while p.at(K::COMMA) {
        form_arg(p, true);
    }
}

/// `EXTRACT(field FROM expr)`: the field is a name (an identifier or `YEAR` … `SECOND`) or a
/// string.
fn extract_args(p: &mut Parser<'_>) {
    let a = p.start();
    let field_kw = matches!(
        p.nth_kw(0),
        Some(k) if k == kw::YEAR || k == kw::MONTH || k == kw::DAY || k == kw::HOUR
            || k == kw::MINUTE || k == kw::SECOND
    );
    match p.current() {
        K::WORD if field_kw || p.nth_kw(0).is_none() => {
            names::name_node(p, K::NAME, Pos::ColLabel);
        }
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => {
            names::name_node(p, K::NAME, Pos::ColLabel);
        }
        K::STRING => {
            string_literal(p);
        }
        _ => p.error(E::ExpectedIdentifier),
    }
    a.complete(p, K::SPECIAL_FORM_ARG);
    if p.at_kw(kw::FROM) {
        form_arg(p, true);
    } else {
        p.expect_kw(kw::FROM);
    }
}

/// `SUBSTRING(a FROM b FOR c)`, `(a FOR c FROM b)`, `(a FROM b)`, `(a FOR c)`, `(a SIMILAR b
/// ESCAPE c)`, or plain arguments.
fn substring_args(p: &mut Parser<'_>) {
    if p.at(K::R_PAREN) {
        return;
    }
    form_arg(p, false);
    if p.at_kw(kw::FROM) {
        form_arg(p, true);
        if p.at_kw(kw::FOR) {
            form_arg(p, true);
        }
    } else if p.at_kw(kw::FOR) {
        form_arg(p, true);
        if p.at_kw(kw::FROM) {
            form_arg(p, true);
        }
    } else if p.at_kw(kw::SIMILAR) {
        form_arg(p, true);
        if p.at_kw(kw::ESCAPE) {
            form_arg(p, true);
        } else {
            p.expect_kw(kw::ESCAPE);
        }
    } else {
        comma_args(p);
    }
}

/// `TRIM([BOTH | LEADING | TRAILING] [chars] FROM str, …)` or `TRIM([side] str, …)`.
fn trim_args(p: &mut Parser<'_>) {
    let side = p.at_kw(kw::BOTH) || p.at_kw(kw::LEADING) || p.at_kw(kw::TRAILING);
    if side && p.nth_at_kw(1, kw::FROM) {
        let a = p.start();
        p.bump();
        a.complete(p, K::SPECIAL_FORM_ARG);
    } else if !p.at_kw(kw::FROM) {
        form_arg(p, side);
    }
    if p.at_kw(kw::FROM) {
        form_arg(p, true);
    }
    comma_args(p);
}

/// `POSITION(a IN b)`: both operands are the grammar's `b_expr` (no `IN`, `LIKE`, `BETWEEN`,
/// `COLLATE`, `AT TIME ZONE`, `NOT`, `AND`, `OR`, `IS` but `IS DISTINCT FROM`, outside
/// brackets).
fn position_args(p: &mut Parser<'_>) {
    let a = p.start();
    if crate::expr::restricted_expr_bp(p, 0).is_none() {
        missing_expr(p);
    }
    a.complete(p, K::SPECIAL_FORM_ARG);
    if p.at_kw(kw::IN) {
        let b = p.start();
        p.bump();
        if crate::expr::restricted_expr_bp(p, 0).is_none() {
            missing_expr(p);
        }
        b.complete(p, K::SPECIAL_FORM_ARG);
    } else {
        p.expect_kw(kw::IN);
    }
}

/// `OVERLAY(a PLACING b FROM c [FOR d])` or plain arguments.
fn overlay_args(p: &mut Parser<'_>) {
    if p.at(K::R_PAREN) {
        return;
    }
    form_arg(p, false);
    if p.at_kw(kw::PLACING) {
        form_arg(p, true);
        if p.at_kw(kw::FROM) {
            form_arg(p, true);
            if p.at_kw(kw::FOR) {
                form_arg(p, true);
            }
        } else {
            p.expect_kw(kw::FROM);
        }
    } else {
        comma_args(p);
    }
}

/// At `(`: `SUBQUERY_EXPR { '(' SELECT_STMT ')' }` when a query starts inside or a
/// parenthesised query continues with a set operation or a query clause (`((SELECT 1) UNION
/// (SELECT 2))`); else `PAREN_EXPR { '(' Expr ')' }` or `ROW_EXPR { '(' Expr (',' Expr)* ')' }`.
/// One nesting level. (Small frames on the subquery path: R-M5-64's measurement.)
pub(crate) fn paren(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let kind = if nth_starts_query(p, 1) {
        p.nest(|p| {
            p.bump(); // (
            super::select::select_stmt_node(p);
            expect_r_paren(p);
            K::SUBQUERY_EXPR
        })
    } else {
        p.nest(paren_inside)
    };
    m.complete(p, kind.unwrap_or(K::PAREN_EXPR))
}

/// What a `(` that starts no query holds; answers the node's kind.
fn paren_inside(p: &mut Parser<'_>) -> K {
    p.bump(); // (
    let first = if p.at(K::L_PAREN) && nth_starts_query(p, 1) {
        match paren_query_operand(p) {
            Ok(first) => first,
            Err(kind) => return kind,
        }
    } else {
        crate::expr::expr(p)
    };
    if first.is_none() {
        missing_expr(p);
    }
    if p.at(K::COMMA) {
        while p.eat(K::COMMA) {
            expr_or_missing(p);
        }
        expect_r_paren(p);
        K::ROW_EXPR
    } else {
        expect_r_paren(p);
        K::PAREN_EXPR
    }
}

/// `((SELECT …) …)`: a parenthesised query that a set operation or a query clause continues
/// (`((SELECT 1) UNION (SELECT 2))`: `Err(SUBQUERY_EXPR)`, the whole group read), else the first
/// operand of the parenthesised expression (`((SELECT 1) + 1)`).
fn paren_query_operand(p: &mut Parser<'_>) -> Result<Option<CompletedMarker>, K> {
    let s = p.start();
    let inner = p
        .nest(|p| {
            p.bump(); // (
            let c = super::select::select_stmt_node_clauses(p);
            expect_r_paren(p);
            c
        })
        .unwrap_or_default();
    if super::select::query_continues(p) {
        let q = s.complete(p, K::PAREN_QUERY);
        super::select::continue_query(p, q, inner);
        expect_r_paren(p);
        return Err(K::SUBQUERY_EXPR);
    }
    let lhs = s.complete(p, K::SUBQUERY_EXPR);
    Ok(crate::expr::expr_bp_from(p, lhs, 0))
}

/// The operand of `LIKE ANY (…)` (and `ILIKE`, `NOT LIKE`, `ALL`, `SOME`): one parenthesised
/// expression or a subquery, never a row.
pub(crate) fn like_quantified_operand(p: &mut Parser<'_>) {
    let k = paren(p).kind();
    if k == K::ROW_EXPR {
        p.error(E::UnexpectedToken);
    }
}

/// The number of tokens of a well-formed `OPERATOR ( (name '.')* op )` at the token `n` ahead
/// (a bounded look ahead of eight name parts), or `None`.
pub(crate) fn operator_name_len(p: &Parser<'_>, n: usize) -> Option<usize> {
    if p.nth_kw(n) != Some(kw::OPERATOR) || p.nth(n + 1) != K::L_PAREN {
        return None;
    }
    let mut i = n + 2;
    let mut parts = 0;
    while nth_is_name(p, i) && p.nth(i + 1) == K::DOT && parts < 8 {
        i += 2;
        parts += 1;
    }
    let op_ok = p.nth(i) == K::OP && !matches!(p.nth_text(i), "::" | ":" | ":=" | "=>");
    (op_ok && p.nth(i + 1) == K::R_PAREN).then_some(i + 2 - n)
}

/// `OPERATOR_NAME { 'OPERATOR' '(' (QUALIFIED_NAME '.')? 'op' ')' }` where
/// [`operator_name_len`] said one is.
pub(crate) fn operator_name(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // OPERATOR
    p.bump(); // (
    if nth_is_name(p, 0) {
        let q = p.start();
        names::name_node(p, K::NAME_REF, Pos::ColId);
        while p.at(K::DOT) && nth_is_name(p, 1) {
            p.bump();
            names::name_node(p, K::NAME_REF, Pos::ColId);
        }
        q.complete(p, K::QUALIFIED_NAME);
        p.bump(); // .
    }
    p.bump(); // the operator
    p.bump(); // )
    m.complete(p, K::OPERATOR_NAME);
}
